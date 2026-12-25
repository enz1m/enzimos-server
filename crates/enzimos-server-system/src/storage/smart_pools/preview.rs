//! Pure, side-effect-free planner preview API.
//!
//! Takes an immutable revisioned PoolSnapshot, HostBudget, and cached DiskPerf
//! measurements. Never calls btrfs filesystem sync, device probes, mounts, or
//! writes any cache/journal state.

use super::ledger::HostBudget;
use super::policy::{
    DiskScope, LayoutPolicy, PolicyRefusal, Recipe, ValidationMode, validate_policy,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub use super::parity_capacity::MAX_PARITY_MEMBER_BYTES;

pub const DECIMAL_TB: u64 = 1_000_000_000_000;
/// Sanity ceiling per FastMirror side (64 TiB); actual size is bounded by real disk extents.
pub const MAX_FAST_MIRROR_SIDE_BYTES: u64 = 64 << 40;
/// Data offset reserved on each leg of a multi-disk `md` RAID0 FastMirror side (4 MiB = 1 LVM extent).
pub const FAST_MIRROR_RAID0_DATA_OFFSET_BYTES: u64 = 4 << 20;

fn gcd_u64(mut a: u64, mut b: u64) -> u64 {
    while b != 0 {
        let t = a % b;
        a = b;
        b = t;
    }
    a.max(1)
}

fn lcm_u64(a: u64, b: u64) -> u64 {
    if a == 0 || b == 0 {
        return 1;
    }
    (a / gcd_u64(a, b)).saturating_mul(b)
}

/// Maximum total data bytes a FastMirror side can export from its member disks' allocatable bytes.
///
/// Multi-disk sides use equal-leg `md` RAID0 with a 4 MiB data offset per leg, so unequal disks
/// are bounded by the smallest member on that side.
pub fn fast_mirror_side_max_bytes(allocatable: &[u64]) -> u64 {
    let n = allocatable.len() as u64;
    if n == 0 {
        return 0;
    }
    let align = super::placement::EXTENT;
    let min_disk = allocatable.iter().copied().min().unwrap_or(0);
    if n == 1 {
        (min_disk / align) * align
    } else {
        let per_leg_data =
            (min_disk.saturating_sub(FAST_MIRROR_RAID0_DATA_OFFSET_BYTES) / align) * align;
        per_leg_data.saturating_mul(n)
    }
}

/// Compute the automatic full-capacity `side_bytes` for a FastMirror home from the allocatable
/// bytes on each SSD and HDD member, aligned so both sides divide into exact LVM extents.
pub fn fast_mirror_auto_side_bytes(ssd_alloc: &[u64], hdd_alloc: &[u64]) -> u64 {
    let ssd_n = ssd_alloc.len() as u64;
    let hdd_n = hdd_alloc.len() as u64;
    if ssd_n == 0 || hdd_n == 0 {
        return 0;
    }
    let raw = fast_mirror_side_max_bytes(ssd_alloc)
        .min(fast_mirror_side_max_bytes(hdd_alloc))
        .min(MAX_FAST_MIRROR_SIDE_BYTES);
    let unit = lcm_u64(ssd_n, hdd_n).saturating_mul(super::placement::EXTENT);
    let aligned = (raw / unit) * unit;
    if aligned >= (1 << 30) && (1u64 << 30).is_multiple_of(unit) {
        (aligned / (1 << 30)) * (1 << 30)
    } else {
        aligned
    }
}

/// Compute exact aligned `(side_bytes, ssd_lv_bytes, hdd_lv_bytes)` so that both sides export
/// identical sector counts even when one side is a raw LV and the other is an `md` RAID0.
pub fn fast_mirror_leg_bytes(
    side_bytes: u64,
    ssd_count: usize,
    hdd_count: usize,
) -> Option<(u64, u64, u64)> {
    let ssd_n = ssd_count as u64;
    let hdd_n = hdd_count as u64;
    if ssd_n == 0 || hdd_n == 0 {
        return None;
    }
    let unit = lcm_u64(ssd_n, hdd_n).saturating_mul(super::placement::EXTENT);
    let aligned_side = (side_bytes / unit) * unit;
    if !((256 << 20)..=MAX_FAST_MIRROR_SIDE_BYTES).contains(&aligned_side) {
        return None;
    }
    let ssd_leg_data = aligned_side / ssd_n;
    let hdd_leg_data = aligned_side / hdd_n;
    let ssd_lv = if ssd_n > 1 {
        ssd_leg_data.saturating_add(FAST_MIRROR_RAID0_DATA_OFFSET_BYTES)
    } else {
        ssd_leg_data
    };
    let hdd_lv = if hdd_n > 1 {
        hdd_leg_data.saturating_add(FAST_MIRROR_RAID0_DATA_OFFSET_BYTES)
    } else {
        hdd_leg_data
    };
    Some((aligned_side, ssd_lv, hdd_lv))
}

/// Maximum initial size for an Unsafe single-disk folder (16 TiB = 16,384 GiB).
pub const MAX_UNSAFE_BYTES: u64 = 16u64 << 40;

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum MediaKind {
    Hdd,
    Ssd,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DiskPerf {
    pub seq_read_mb_s: u64,
    pub seq_write_mb_s: u64,
    pub media: MediaKind,
    pub measured_at: i64,
    pub method: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DiskSnapshot {
    pub member_guid: String,
    pub model: String,
    pub serial: String,
    pub size_bytes: u64,
    pub allocatable_bytes: u64,
    pub reserved_bytes: u64,
    pub media: MediaKind,
    pub perf: Option<DiskPerf>,
    #[serde(default)]
    pub free_extents: Option<u64>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct FolderSnapshot {
    pub id: String,
    pub name: String,
    pub home_id: String,
    pub policy: LayoutPolicy,
    pub participating_members: Vec<String>,
    pub shared_with_siblings: bool,
    pub used_bytes: Option<u64>,
    pub snapshot_history_bytes: Option<u64>,
    pub smb_editing_active: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PoolSnapshot {
    pub pool_id: String,
    pub generation: u64,
    pub captured_at: i64,
    pub healthy: bool,
    pub active_members: Vec<DiskSnapshot>,
    pub retired_members: BTreeSet<String>,
    /// The disks of each parity storage that uses no others. New folders on the same disks can share it.
    pub parity_storages: Vec<BTreeSet<String>>,
    pub folders: Vec<FolderSnapshot>,
    pub physical_units_used: usize,
    pub physical_units_cap: usize,
    #[serde(default)]
    pub has_pending_allocations: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "op", rename_all = "camelCase")]
pub enum PreviewOp {
    CreateFolder,
    ChangeFolder { folder_id: String },
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DiskAllocation {
    pub member_guid: String,
    pub model: String,
    pub modeled_bytes_per_tb: u64,
    pub incremental_lv_bytes: u64,
    pub allocatable_bytes: u64,
    pub fits_one_tb: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SpeedEstimate {
    pub calibrated: bool,
    pub label: String,
    pub single_stream_read_mb_s: Option<u64>,
    pub concurrent_read_mb_s: Option<u64>,
    pub sustained_write_mb_s: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sample_age_seconds: Option<u64>,
    #[serde(default)]
    pub buffered_read_estimate: bool,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum ChangeMode {
    Online,
    ShortPause,
    Offline,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct FreeExtentWitness {
    pub member_guid: String,
    pub model: String,
    pub free_extents: Option<u64>,
    pub extent_bytes: u64,
    pub free_bytes: u64,
    pub verified: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ChangePreview {
    pub mode: ChangeMode,
    pub bytes_to_move: Option<u64>,
    pub estimated_seconds: Option<u64>,
    pub protection_during_change: String,
    #[serde(default)]
    pub smb_editing_supported: bool,
    pub smb_editing_becomes_readonly: bool,
    pub retained_days: u32,
    pub vg_extents_released_immediately: bool,
    pub release_note: String,
    #[serde(default)]
    pub before_per_disk_bytes: Vec<DiskAllocation>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct LayoutPreview {
    pub valid: bool,
    pub freshness_at: i64,
    pub generation: u64,
    pub refusals: Vec<PolicyRefusal>,
    pub warnings: Vec<String>,
    pub participating_members: Vec<String>,
    pub allocation_per_tb: Vec<DiskAllocation>,
    pub usable_bytes: u64,
    pub automatic_member_bytes: Option<u64>,
    pub capacity_approximate: bool,
    #[serde(default)]
    pub free_extent_witness: Vec<FreeExtentWitness>,
    pub failures_tolerated: u8,
    pub failure_summary: String,
    pub speed_estimate: SpeedEstimate,
    pub host_budget: HostBudget,
    pub change: Option<ChangePreview>,
}

/// Exact n-copy usable capacity across arbitrary asymmetric disk sizes via water-filling.
fn copies_usable_bytes(capacities: &[u64], n: usize) -> u64 {
    if n == 0 || capacities.len() < n {
        return 0;
    }
    let mut caps: Vec<u64> = capacities.to_vec();
    caps.sort_unstable_by(|a, b| b.cmp(a));
    let mut rem_n = n as u64;
    let mut slice = caps.as_slice();
    while !slice.is_empty() && rem_n > 1 {
        let sum: u128 = slice.iter().map(|&c| u128::from(c)).sum();
        let avg = (sum / u128::from(rem_n)) as u64;
        if slice[0] > avg {
            slice = &slice[1..];
            rem_n -= 1;
        } else {
            return avg;
        }
    }
    slice.iter().copied().fold(0u64, u64::saturating_add)
}

/// Pure, deterministic preview function — zero I/O, zero mutations.
pub fn preview(
    snapshot: &PoolSnapshot,
    host: &HostBudget,
    op: &PreviewOp,
    policy: &LayoutPolicy,
    requested_bytes: u64,
) -> LayoutPreview {
    let active_ids: BTreeSet<String> = snapshot
        .active_members
        .iter()
        .map(|d| d.member_guid.clone())
        .collect();
    let by_id: BTreeMap<&str, &DiskSnapshot> = snapshot
        .active_members
        .iter()
        .map(|d| (d.member_guid.as_str(), d))
        .collect();

    let mut refusals = match validate_policy(
        policy,
        &active_ids,
        &snapshot.retired_members,
        ValidationMode::CreateOrModify,
    ) {
        Ok(()) => Vec::new(),
        Err(errs) => errs,
    };
    let mut warnings = Vec::new();

    // Resolve participating disks (no silent subsetting for Exact scope).
    let (chosen, fm_ssd_ids, fm_hdd_ids): (Vec<&DiskSnapshot>, BTreeSet<String>, BTreeSet<String>) =
        match (&policy.recipe, &policy.scope) {
            (Recipe::FastMirror { .. }, DiskScope::Auto) => {
                let mut ssds: Vec<&DiskSnapshot> = snapshot
                    .active_members
                    .iter()
                    .filter(|d| d.media == MediaKind::Ssd)
                    .collect();
                let mut hdds: Vec<&DiskSnapshot> = snapshot
                    .active_members
                    .iter()
                    .filter(|d| d.media == MediaKind::Hdd)
                    .collect();
                ssds.sort_by(|a, b| {
                    b.allocatable_bytes
                        .cmp(&a.allocatable_bytes)
                        .then_with(|| a.member_guid.cmp(&b.member_guid))
                });
                hdds.sort_by(|a, b| {
                    b.allocatable_bytes
                        .cmp(&a.allocatable_bytes)
                        .then_with(|| a.member_guid.cmp(&b.member_guid))
                });
                if ssds.is_empty() || hdds.is_empty() {
                    refusals.push(PolicyRefusal {
                        code: "super-fast-requires-mixed-media".into(),
                        message: "Super fast (Fast mirror) requires at least 1 SSD and 1 HDD. On an all-SSD pool, choose Safe for 2 SSD copies or Fast for unprotected SSD striping.".into(),
                    });
                    (Vec::new(), BTreeSet::new(), BTreeSet::new())
                } else {
                    let s_ids: BTreeSet<String> =
                        ssds.iter().map(|d| d.member_guid.clone()).collect();
                    let h_ids: BTreeSet<String> =
                        hdds.iter().map(|d| d.member_guid.clone()).collect();
                    let mut all = ssds;
                    all.extend(hdds);
                    (all, s_ids, h_ids)
                }
            }
            (Recipe::FastMirror { ssd_side, hdd_side }, DiskScope::Exact { members }) => {
                warnings.push(format!(
                    "Pinned to {} disk(s) — adding more disks to the pool later will not expand this folder.",
                    members.len()
                ));
                for id in ssd_side {
                    if let Some(d) = by_id.get(id.as_str())
                        && d.media != MediaKind::Ssd
                    {
                        refusals.push(PolicyRefusal {
                            code: "wrong-media-for-role".into(),
                            message: format!("Disk {} is not an SSD and cannot be assigned to the Fast mirror SSD side", d.model),
                        });
                    }
                }
                for id in hdd_side {
                    if let Some(d) = by_id.get(id.as_str())
                        && d.media != MediaKind::Hdd
                    {
                        refusals.push(PolicyRefusal {
                            code: "wrong-media-for-role".into(),
                            message: format!("Disk {} is not an HDD and cannot be assigned to the Fast mirror HDD side", d.model),
                        });
                    }
                }
                let list: Vec<&DiskSnapshot> = members
                    .iter()
                    .filter_map(|id| by_id.get(id.as_str()).copied())
                    .collect();
                (list, ssd_side.clone(), hdd_side.clone())
            }
            (_, DiskScope::Auto) => {
                let mut eligible: Vec<&DiskSnapshot> = snapshot
                    .active_members
                    .iter()
                    .filter(|d| match policy.media {
                        super::policy::MediaFilter::Any => true,
                        super::policy::MediaFilter::HddOnly => d.media == MediaKind::Hdd,
                        super::policy::MediaFilter::SsdOnly => d.media == MediaKind::Ssd,
                    })
                    .collect();
                eligible.sort_by(|a, b| {
                    b.allocatable_bytes
                        .cmp(&a.allocatable_bytes)
                        .then_with(|| a.member_guid.cmp(&b.member_guid))
                });
                // When a wide set has consumed the smaller disks, use the
                // next independent group. Never shrink an explicit selection.
                if matches!(op, PreviewOp::CreateFolder) {
                    let step = match policy.recipe {
                        Recipe::Copies { .. } => super::placement::STEP * super::placement::EXTENT,
                        Recipe::Parity { .. } => 1 << 30,
                        _ => 0,
                    };
                    let usable = eligible
                        .iter()
                        .take_while(|d| d.allocatable_bytes >= step)
                        .count();
                    if usable >= policy.min_legs() {
                        eligible.truncate(usable);
                    }
                }
                eligible.truncate(policy.max_legs());
                (eligible, BTreeSet::new(), BTreeSet::new())
            }
            (_, DiskScope::Exact { members }) => {
                warnings.push(format!(
                    "Pinned to {} disk(s) — adding more disks to the pool later will not expand this folder.",
                    members.len()
                ));
                let list: Vec<&DiskSnapshot> = members
                    .iter()
                    .filter_map(|id| by_id.get(id.as_str()).copied())
                    .collect();
                (list, BTreeSet::new(), BTreeSet::new())
            }
        };

    if chosen.len() < policy.min_legs()
        && !refusals
            .iter()
            .any(|r| r.code == "insufficient-disks" || r.code == "super-fast-requires-mixed-media")
    {
        refusals.push(PolicyRefusal {
            code: "insufficient-disks".into(),
            message: format!(
                "This layout needs at least {} eligible disks ({} matched)",
                policy.min_legs(),
                chosen.len()
            ),
        });
    }

    // Check host-wide slice cap for parity, FastMirror, and width-derived SSD cache.
    let mut extra_slices: usize = 0;
    let parity = matches!(policy.recipe, Recipe::Parity { .. });
    let shares_storage = parity
        && chosen.len() > host.slices_available
        && snapshot
            .parity_storages
            .contains(&chosen.iter().map(|d| d.member_guid.clone()).collect());
    if parity && !shares_storage {
        extra_slices = extra_slices.saturating_add(chosen.len());
    }
    if matches!(policy.recipe, Recipe::FastMirror { .. }) {
        extra_slices = extra_slices.saturating_add(2);
    }
    if let Some(cache) = &policy.cache {
        let chosen_ids: BTreeSet<&str> = chosen.iter().map(|d| d.member_guid.as_str()).collect();
        for id in &cache.members {
            if chosen_ids.contains(id.as_str())
                && !refusals.iter().any(|r| r.code == "overlapping-disk-roles")
            {
                refusals.push(PolicyRefusal {
                    code: "overlapping-disk-roles".into(),
                    message: "A disk cannot serve as both Data and Cache in the same folder".into(),
                });
            }
            if let Some(d) = by_id.get(id.as_str())
                && d.media != MediaKind::Ssd
            {
                refusals.push(PolicyRefusal {
                    code: "wrong-media-for-role".into(),
                    message: format!(
                        "Disk {} is not an SSD and cannot be assigned the Cache role",
                        d.model
                    ),
                });
            }
        }
        if host.active_caches_used >= host.active_caches_max {
            refusals.push(PolicyRefusal {
                code: "active-cache-cap".into(),
                message: format!(
                    "This server supports at most {} active SSD cache attachments ({} already in use)",
                    host.active_caches_max, host.active_caches_used
                ),
            });
        }
        extra_slices = extra_slices.saturating_add(cache.integrity_mappings());
        let cache_ram_with_margin = super::ledger::RAM_PER_ACTIVE_CACHE_PEAK_MIB
            .saturating_mul(115)
            .div_ceil(100);
        let needed = host.estimated_ram_mib.saturating_add(cache_ram_with_margin);
        if needed > host.ram_budget_mib {
            refusals.push(PolicyRefusal {
                code: "host-ram-budget-exceeded".into(),
                message: super::ledger::too_little_memory(needed, host.ram_budget_mib),
            });
        }
        warnings.push(
            "Cache acceleration depends on workload hotness (SMQ may bypass writes and destage competes with foreground I/O); cache size is not a guaranteed burst length.".into(),
        );
    }
    if extra_slices > host.slices_available {
        refusals.push(PolicyRefusal {
            code: super::ledger::FULL.into(),
            message: super::ledger::no_place(
                if parity {
                    super::ledger::NO_PARITY
                } else {
                    "This server can't create this folder."
                },
                extra_slices,
                host,
            )
            .1,
        });
    }
    if (matches!(policy.scope, DiskScope::Exact { .. })
        || matches!(policy.recipe, Recipe::FastMirror { .. }))
        && host.dedicated_homes_used >= host.dedicated_homes_max
    {
        refusals.push(PolicyRefusal {
            code: "dedicated-home-cap".into(),
            message: format!(
                "This server supports up to {} dedicated folder layouts ({} already in use)",
                host.dedicated_homes_max, host.dedicated_homes_used
            ),
        });
    }

    // M-B3 Design Blocker 1: validate requested initial allocation size against recipe ceiling
    // AND against participating disks' allocatable bytes (after recovery reserve).
    if matches!(op, PreviewOp::CreateFolder) && requested_bytes > 0 {
        match policy.recipe {
            Recipe::Parity { .. } => {
                if !((256 << 20)..=MAX_PARITY_MEMBER_BYTES).contains(&requested_bytes) {
                    refusals.push(PolicyRefusal {
                        code: "parity-member-size".into(),
                        message: "Initial size per disk must be between 1 GiB and 16,384 GiB for distributed parity.".into(),
                    });
                } else if chosen.iter().any(|d| d.allocatable_bytes < requested_bytes) {
                    refusals.push(PolicyRefusal {
                        code: "insufficient-space".into(),
                        message: "Selected per-disk size exceeds available space on one or more chosen disks (after recovery reserve).".into(),
                    });
                }
            }
            Recipe::Single => {
                if !((256 << 20)..=MAX_UNSAFE_BYTES).contains(&requested_bytes) {
                    refusals.push(PolicyRefusal {
                        code: "unsafe-size".into(),
                        message: "Initial folder size must be between 1 GiB and 16,384 GiB.".into(),
                    });
                } else if let Some(d) = chosen.first()
                    && d.allocatable_bytes < requested_bytes
                {
                    refusals.push(PolicyRefusal {
                        code: "insufficient-space".into(),
                        message: "Selected size exceeds available space on the chosen disk (after recovery reserve).".into(),
                    });
                }
            }
            _ => {}
        }
    }

    if policy.requires_unprotected_confirmation() {
        warnings.push(
            "Unprotected layout: losing any participating disk can lose every file in this folder."
                .into(),
        );
    }

    // Per-1-TB (decimal 10^12 B) modeled allocation & usable capacity
    let k = chosen.len() as u64;
    let automatic_member_bytes = match policy.recipe {
        Recipe::Parity { .. } if shares_storage => Some(0),
        Recipe::Parity { .. } => Some(super::parity_capacity::equal_member_bytes(
            chosen.iter().map(|d| d.allocatable_bytes),
        )),
        Recipe::FastMirror { .. } => {
            let ssd_alloc: Vec<u64> = chosen
                .iter()
                .filter(|d| fm_ssd_ids.contains(&d.member_guid))
                .map(|d| d.allocatable_bytes)
                .collect();
            let hdd_alloc: Vec<u64> = chosen
                .iter()
                .filter(|d| fm_hdd_ids.contains(&d.member_guid))
                .map(|d| d.allocatable_bytes)
                .collect();
            let auto = fast_mirror_auto_side_bytes(&ssd_alloc, &hdd_alloc);
            (auto >= (256 << 20)).then_some(auto)
        }
        _ => None,
    };
    let (per_tb_each, usable_bytes) = if chosen.is_empty() {
        (0, 0)
    } else {
        match policy.recipe {
            Recipe::Single => (DECIMAL_TB, chosen[0].allocatable_bytes),
            Recipe::Stripe => {
                let min_leg = chosen
                    .iter()
                    .map(|d| d.allocatable_bytes)
                    .min()
                    .unwrap_or(0);
                (DECIMAL_TB / k.max(1), min_leg.saturating_mul(k))
            }
            Recipe::Copies { n } => {
                let n_usize = usize::from(n.max(1));
                let caps: Vec<u64> = chosen.iter().map(|d| d.allocatable_bytes).collect();
                let usable = copies_usable_bytes(&caps, n_usize);
                let share = DECIMAL_TB.saturating_mul(u64::from(n.max(1))) / k.max(1);
                (share, usable)
            }
            Recipe::Parity { p } => {
                let p64 = u64::from(p.max(1));
                let data_disks = k.saturating_sub(p64).max(1);
                // Account for dm-integrity journal + tag/superblock + md metadata overhead (~4% + journal).
                let journal_overhead = u64::from(host.default_journal_mib) << 20;
                let min_leg = chosen
                    .iter()
                    .map(|d| {
                        let capped = d.allocatable_bytes.min(if requested_bytes == 0 {
                            automatic_member_bytes.unwrap_or(0)
                        } else {
                            requested_bytes.min(MAX_PARITY_MEMBER_BYTES)
                        });
                        let after_j =
                            capped.saturating_sub(journal_overhead.saturating_add(4 << 20));
                        after_j.saturating_mul(96) / 100
                    })
                    .min()
                    .unwrap_or(0);
                let share = DECIMAL_TB / data_disks;
                (share, min_leg.saturating_mul(data_disks))
            }
            Recipe::FastMirror { .. } => {
                let journal_overhead = u64::from(host.default_journal_mib) << 20;
                let ssd_alloc: Vec<u64> = chosen
                    .iter()
                    .filter(|d| fm_ssd_ids.contains(&d.member_guid))
                    .map(|d| d.allocatable_bytes)
                    .collect();
                let hdd_alloc: Vec<u64> = chosen
                    .iter()
                    .filter(|d| fm_hdd_ids.contains(&d.member_guid))
                    .map(|d| d.allocatable_bytes)
                    .collect();
                let max_side = fast_mirror_side_max_bytes(&ssd_alloc)
                    .min(fast_mirror_side_max_bytes(&hdd_alloc))
                    .min(MAX_FAST_MIRROR_SIDE_BYTES);
                let effective_side = if requested_bytes == 0 {
                    automatic_member_bytes.unwrap_or(max_side)
                } else {
                    requested_bytes.min(max_side)
                };
                let after_j =
                    effective_side.saturating_sub(journal_overhead.saturating_add(4 << 20));
                let usable = after_j.saturating_mul(96) / 100;
                (DECIMAL_TB, usable)
            }
            _ => (0, 0),
        }
    };

    let allocation_per_tb: Vec<DiskAllocation> = chosen
        .iter()
        .map(|d| {
            let per_tb_disk = match policy.recipe {
                Recipe::FastMirror { .. } => {
                    if fm_ssd_ids.contains(&d.member_guid) {
                        DECIMAL_TB / (fm_ssd_ids.len() as u64).max(1)
                    } else {
                        DECIMAL_TB / (fm_hdd_ids.len() as u64).max(1)
                    }
                }
                _ => per_tb_each,
            };
            let inc = if requested_bytes == 0 {
                0
            } else {
                match policy.recipe {
                    Recipe::Parity { .. } => requested_bytes,
                    Recipe::Copies { n } => requested_bytes
                        .saturating_mul(u64::from(n.max(1)))
                        .div_ceil(k.max(1)),
                    Recipe::FastMirror { .. } => {
                        if fm_ssd_ids.contains(&d.member_guid) {
                            requested_bytes.div_ceil((fm_ssd_ids.len() as u64).max(1))
                        } else {
                            requested_bytes.div_ceil((fm_hdd_ids.len() as u64).max(1))
                        }
                    }
                    _ => requested_bytes.div_ceil(k.max(1)),
                }
            };
            DiskAllocation {
                member_guid: d.member_guid.clone(),
                model: d.model.clone(),
                modeled_bytes_per_tb: per_tb_disk,
                incremental_lv_bytes: inc,
                allocatable_bytes: d.allocatable_bytes,
                fits_one_tb: d.allocatable_bytes >= per_tb_disk,
            }
        })
        .collect();

    let extent_bytes: u64 = 4 << 20;
    let free_extent_witness: Vec<FreeExtentWitness> = chosen
        .iter()
        .map(|d| FreeExtentWitness {
            member_guid: d.member_guid.clone(),
            model: d.model.clone(),
            free_extents: d.free_extents,
            extent_bytes,
            free_bytes: d
                .free_extents
                .map(|e| e.saturating_mul(extent_bytes))
                .unwrap_or(d.allocatable_bytes),
            verified: d.free_extents.is_some() && !snapshot.has_pending_allocations,
        })
        .collect();
    let all_witnessed = !chosen.is_empty() && free_extent_witness.iter().all(|w| w.verified);
    let capacity_approximate = !all_witnessed || snapshot.has_pending_allocations;
    if snapshot.has_pending_allocations {
        warnings.push(
            "An allocation is currently in flight on this pool; free capacity is approximate until it finishes."
                .into(),
        );
        if requested_bytes > 0 {
            refusals.push(PolicyRefusal {
                code: "pending-allocation".into(),
                message: "Cannot confirm exact capacity fit while another allocation is in flight on this pool".into(),
            });
        }
    }

    if requested_bytes > 0
        && (requested_bytes > usable_bytes
            || allocation_per_tb
                .iter()
                .any(|a| a.incremental_lv_bytes > a.allocatable_bytes))
    {
        refusals.push(PolicyRefusal {
            code: "insufficient-capacity".into(),
            message: format!(
                "Requested {} B exceeds available usable capacity ({} B) on the selected disks",
                requested_bytes, usable_bytes
            ),
        });
    }

    // Calibrated speed estimates using preview time for sample age (unknown until all disks have cached DiskPerf)
    let speed_estimate = estimate_speeds(policy, &chosen, crate::storage::now());

    // Optional change preview for an existing folder (None when unchanged!)
    let change = match op {
        PreviewOp::CreateFolder => None,
        PreviewOp::ChangeFolder { folder_id } => {
            match snapshot.folders.iter().find(|f| f.id == *folder_id) {
                Some(f) => {
                    let cur_set: std::collections::BTreeSet<&str> =
                        f.participating_members.iter().map(String::as_str).collect();
                    let tgt_set: std::collections::BTreeSet<&str> =
                        chosen.iter().map(|d| d.member_guid.as_str()).collect();
                    if f.policy.recipe == policy.recipe && cur_set == tgt_set {
                        None
                    } else {
                        Some(preview_change(
                            f,
                            policy,
                            &chosen,
                            &snapshot.active_members,
                            &speed_estimate,
                        ))
                    }
                }
                None => {
                    refusals.push(PolicyRefusal {
                        code: "unknown-folder".into(),
                        message: format!("Unknown folder '{folder_id}'"),
                    });
                    None
                }
            }
        }
    };

    // Survivability summary: NEVER claim protection on a rejected/invalid plan (Design #2).
    let valid = refusals.is_empty();
    let (failures_tolerated, failure_summary) = if !valid {
        (0, refusals[0].message.clone())
    } else {
        let tol = policy.healthy_survivability();
        let sum = match policy.recipe {
            Recipe::Single => {
                "0 disk failures tolerated — if this disk fails, you lose this folder.".into()
            }
            Recipe::Stripe => {
                "0 disk failures tolerated — any failed disk can lose the whole folder.".into()
            }
            Recipe::Copies { n: 2 } => {
                "1 disk failure tolerated (2 copies across participating disks).".into()
            }
            Recipe::Copies { n: 3 } => {
                "2 disk failures tolerated (3 copies across participating disks).".into()
            }
            Recipe::Parity { p: 2 } => format!(
                "2 disk failures tolerated per group (2 disks' worth of distributed parity across {k} disks)."
            ),
            Recipe::Parity { p: 1 } => format!(
                "1 disk failure tolerated per group (1 disk's worth of distributed parity across {k} disks)."
            ),
            Recipe::FastMirror { .. } => {
                "1 disk failure tolerated (the SSD side or the HDD side). If one SSD and one HDD fail at the same time, this folder is lost.".into()
            }
            _ => "Unsupported layout.".into(),
        };
        let sum = match &policy.cache {
            Some(c) if c.mode == super::policy::CacheMode::WriteThrough => format!(
                "{sum} Write-through SSD cache: if a cache SSD fails, zero data is lost (reads fall back to disk speed)."
            ),
            Some(_) => format!(
                "{sum} Write-back SSD cache: one of the two SSDs can fail. If both fail, files in this folder can be lost, including older ones. Keep a backup."
            ),
            None => sum,
        };
        (tol, sum)
    };

    LayoutPreview {
        valid,
        freshness_at: snapshot.captured_at,
        generation: snapshot.generation,
        refusals,
        warnings,
        participating_members: chosen.iter().map(|d| d.member_guid.clone()).collect(),
        allocation_per_tb,
        usable_bytes,
        automatic_member_bytes,
        capacity_approximate,
        free_extent_witness,
        failures_tolerated,
        failure_summary,
        speed_estimate,
        host_budget: host.clone(),
        change,
    }
}

fn estimate_speeds(policy: &LayoutPolicy, chosen: &[&DiskSnapshot], now: i64) -> SpeedEstimate {
    let label = "Buffered sequential read estimate (writes inferred; repeated reads can reflect page cache)"
        .to_owned();
    if chosen.is_empty() || !chosen.iter().all(|d| d.perf.is_some()) {
        return SpeedEstimate {
            calibrated: false,
            label: "Estimated speed unknown until disks are calibrated".into(),
            single_stream_read_mb_s: None,
            concurrent_read_mb_s: None,
            sustained_write_mb_s: None,
            sample_age_seconds: None,
            buffered_read_estimate: true,
        };
    }
    let oldest_measured = chosen
        .iter()
        .filter_map(|d| d.perf.as_ref().map(|p| p.measured_at))
        .min()
        .unwrap_or(now);
    let sample_age_seconds = Some(now.saturating_sub(oldest_measured).max(0) as u64);
    let min_read = chosen
        .iter()
        .filter_map(|d| d.perf.as_ref().map(|p| p.seq_read_mb_s))
        .min()
        .unwrap_or(0);
    let min_write = chosen
        .iter()
        .filter_map(|d| d.perf.as_ref().map(|p| p.seq_write_mb_s))
        .min()
        .unwrap_or(0);
    let k = chosen.len() as u64;
    let (single_r, conc_r, write) = match policy.recipe {
        Recipe::Single => (min_read, min_read, min_write),
        Recipe::Stripe => (min_read * k, min_read * k, min_write * k),
        Recipe::Copies { n } => (min_read, min_read * k.min(u64::from(n)), min_write),
        Recipe::Parity { p } => {
            let data = k.saturating_sub(u64::from(p)).max(1);
            // Conservative cap on journaled dm-integrity write throughput.
            (
                min_read * data,
                min_read * data,
                (min_write * data).min(200 * data),
            )
        }
        Recipe::FastMirror { .. } => {
            let ssd_reads: Vec<u64> = chosen
                .iter()
                .filter(|d| d.media == MediaKind::Ssd)
                .filter_map(|d| d.perf.as_ref().map(|p| p.seq_read_mb_s))
                .collect();
            let ssd_r = ssd_reads.iter().copied().min().unwrap_or(min_read)
                * (ssd_reads.len() as u64).max(1);
            // Synchronous dual commit (no write-behind): writes are bounded by the slower side + integrity overhead.
            (ssd_r, ssd_r, min_write.min(200))
        }
        _ => (0, 0, 0),
    };
    SpeedEstimate {
        calibrated: true,
        label,
        single_stream_read_mb_s: Some(single_r),
        concurrent_read_mb_s: Some(conc_r),
        sustained_write_mb_s: Some(write),
        sample_age_seconds,
        buffered_read_estimate: true,
    }
}

/// Detect SSD vs HDD from Linux sysfs (`rotational == 0` -> SSD) without guessing from model strings.
pub fn detect_media_kind(dev_path: &str) -> MediaKind {
    let resolved = std::fs::canonicalize(dev_path).ok();
    let Some(name) = resolved
        .as_deref()
        .and_then(|p| p.file_name())
        .and_then(|n| n.to_str())
    else {
        return MediaKind::Hdd;
    };
    let base = if name.starts_with("nvme") {
        name.split('p').next().unwrap_or(name)
    } else {
        name.trim_end_matches(|c: char| c.is_ascii_digit())
    };
    let rot_path = format!("/sys/block/{base}/queue/rotational");
    match std::fs::read_to_string(&rot_path) {
        Ok(s) if s.trim() == "0" => MediaKind::Ssd,
        _ => MediaKind::Hdd,
    }
}

/// Safe, bounded, read-only sequential read calibration for disk speed preview (Row 12 / Blocker 6).
/// Reads a full 16 MiB sequentially from `dev_path` with zero writes, bounded by `timeout`.
/// Rejects early EOF / short reads, I/O errors, and stalled devices explicitly.
pub fn calibrate_disk_perf_with_timeout(
    dev_path: &str,
    media: MediaKind,
    now: i64,
    timeout: std::time::Duration,
) -> super::Result<DiskPerf> {
    use std::io::Read;
    let guard = super::linux::try_reserve_probe(dev_path)?;
    let path = dev_path.to_owned();
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    let spawn_res = std::thread::Builder::new()
        .name("sp-cal-read".into())
        .spawn(move || {
            // `_guard` is owned solely by this worker and dropped once I/O finishes.
            let _guard = guard;
            let res = (|| -> super::Result<DiskPerf> {
                let mut f = std::fs::File::open(&path).map_err(|e| {
                    super::unavailable(format!("disk calibration failed to open {path}: {e}"))
                })?;
                let target_bytes: usize = 16 << 20;
                let mut buf = vec![0u8; 1 << 20];
                let mut read_total: usize = 0;
                let start = std::time::Instant::now();
                while read_total < target_bytes {
                    let n = f.read(&mut buf).map_err(|e| {
                        super::unavailable(format!("disk calibration read error on {path}: {e}"))
                    })?;
                    if n == 0 {
                        return Err(super::unavailable(format!(
                            "disk calibration short read on {path}: got {read_total} bytes, required {target_bytes}"
                        )));
                    }
                    read_total += n;
                }
                let elapsed_ms = start.elapsed().as_millis().max(1) as u64;
                let read_mb_s = ((read_total as u64) * 1000 / (elapsed_ms * 1_000_000)).max(1);
                let write_mb_s = match media {
                    MediaKind::Hdd => (read_mb_s * 85 / 100).max(1),
                    MediaKind::Ssd => (read_mb_s * 75 / 100).max(1),
                };
                Ok(DiskPerf {
                    seq_read_mb_s: read_mb_s,
                    seq_write_mb_s: write_mb_s,
                    media,
                    measured_at: now,
                    method: "buffered-seq-read-16m-inferred-write".into(),
                })
            })();
            let _ = tx.send(res);
        });
    if let Err(e) = spawn_res {
        return Err(super::unavailable(format!(
            "failed to spawn disk calibration worker for {dev_path}: {e}"
        )));
    }
    match rx.recv_timeout(timeout) {
        Ok(res) => res,
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => Err(super::unavailable(format!(
            "calibration unavailable: disk read timed out after {} ms on {dev_path}",
            timeout.as_millis()
        ))),
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => Err(super::unavailable(format!(
            "disk calibration worker terminated unexpectedly on {dev_path}"
        ))),
    }
}

/// Safe, bounded, read-only sequential read calibration for disk speed preview (Row 12).
pub fn calibrate_disk_perf(dev_path: &str, media: MediaKind, now: i64) -> super::Result<DiskPerf> {
    calibrate_disk_perf_with_timeout(dev_path, media, now, std::time::Duration::from_secs(5))
}

fn preview_change(
    folder: &FolderSnapshot,
    target: &LayoutPolicy,
    chosen: &[&DiskSnapshot],
    all_members: &[DiskSnapshot],
    speed: &SpeedEstimate,
) -> ChangePreview {
    let cross_stack = matches!(
        folder.policy.recipe,
        Recipe::Parity { .. } | Recipe::FastMirror { .. }
    ) != matches!(
        target.recipe,
        Recipe::Parity { .. } | Recipe::FastMirror { .. }
    ) || matches!(
        target.recipe,
        Recipe::Parity { .. } | Recipe::FastMirror { .. }
    );

    let mode = if cross_stack {
        ChangeMode::Offline
    } else if !folder.shared_with_siblings {
        ChangeMode::Online
    } else {
        ChangeMode::ShortPause
    };

    let bytes_to_move = folder
        .used_bytes
        .map(|u| u.saturating_add(folder.snapshot_history_bytes.unwrap_or(0)));
    let estimated_seconds = bytes_to_move.and_then(|b| {
        let rate = speed.sustained_write_mb_s.filter(|&r| r > 0)?;
        Some((b / 1_000_000).div_ceil(rate))
    });

    let smb_editing_supported = target.supports_smb_editing(chosen.len());
    let smb_editing_becomes_readonly = folder.smb_editing_active && !smb_editing_supported;

    let current_set: BTreeSet<&str> = folder
        .participating_members
        .iter()
        .map(String::as_str)
        .collect();
    let target_set: BTreeSet<&str> = chosen.iter().map(|d| d.member_guid.as_str()).collect();
    let removing_disks = current_set.iter().any(|m| !target_set.contains(m));

    let (vg_extents_released_immediately, release_note) = match mode {
        ChangeMode::Online if removing_disks => (
            false,
            "Space on removed disks returns after post-move cleanup completes (and retries automatically if deferred).".into(),
        ),
        ChangeMode::Online => (
            false,
            "No disks are being removed; existing allocations stay in place.".into(),
        ),
        ChangeMode::ShortPause | ChangeMode::Offline => (
            false,
            if folder.shared_with_siblings {
                "Old copy is kept for 14 days and other folders share the old space; removed disks are not freed immediately.".into()
            } else {
                "Old copy is kept for 14 days before its space is returned to the pool.".into()
            },
        ),
    };

    let plural = |n: u8| {
        if n == 1 {
            "1 disk failure".to_owned()
        } else {
            format!("{n} disk failures")
        }
    };
    let cur_tol = folder.policy.healthy_survivability();
    let tgt_tol = target.healthy_survivability();
    let during_tol = cur_tol.min(tgt_tol);
    let protection_during_change = match mode {
        ChangeMode::Online => format!(
            "Current: {}. During move: {} while files rebalance. After verification: {}.",
            plural(cur_tol),
            plural(during_tol),
            plural(tgt_tol)
        ),
        ChangeMode::ShortPause => format!(
            "Current: {}. After verification: {}.",
            plural(cur_tol),
            plural(tgt_tol)
        ),
        ChangeMode::Offline => {
            "Original copy stays intact for 14 days while files transfer.".into()
        }
    };

    let before_k = folder.participating_members.len().max(1) as u64;
    let before_per_tb = match folder.policy.recipe {
        Recipe::Single | Recipe::Stripe => DECIMAL_TB / before_k,
        Recipe::Copies { n } => DECIMAL_TB.saturating_mul(u64::from(n.max(1))) / before_k,
        Recipe::Parity { p } => {
            let data_disks = before_k.saturating_sub(u64::from(p.max(1))).max(1);
            DECIMAL_TB / data_disks
        }
        Recipe::FastMirror { .. } => DECIMAL_TB.saturating_mul(2) / before_k,
        Recipe::MirrorTail => 0,
    };
    let before_per_disk_bytes: Vec<DiskAllocation> = folder
        .participating_members
        .iter()
        .filter_map(|guid| all_members.iter().find(|d| d.member_guid == *guid))
        .map(|d| DiskAllocation {
            member_guid: d.member_guid.clone(),
            model: d.model.clone(),
            modeled_bytes_per_tb: before_per_tb,
            incremental_lv_bytes: 0,
            allocatable_bytes: d.allocatable_bytes,
            fits_one_tb: d.allocatable_bytes >= before_per_tb,
        })
        .collect();

    ChangePreview {
        mode,
        bytes_to_move,
        estimated_seconds,
        protection_during_change,
        smb_editing_supported,
        smb_editing_becomes_readonly,
        retained_days: if mode == ChangeMode::Online { 0 } else { 14 },
        vg_extents_released_immediately,
        release_note,
        before_per_disk_bytes,
    }
}

/// Outcome of planning automatic growth when a new disk is added to a Smart Pool.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "outcome", rename_all = "camelCase")]
pub enum AutoGrowPlan {
    BlockedSteerToReplace {
        reason: String,
    },
    KeepAsSpare,
    ExpandParity {
        home_id: String,
        tier_index: u32,
        kind: super::records::TierKind,
        members: Vec<String>,
        member_bytes: u64,
        usable_gain_bytes: u64,
    },
    UnmatchedTail {
        unmatched_bytes: u64,
        reason: String,
    },
    /// This server has no disk places left for parity storage.
    Full {
        usable_gain_bytes: u64,
    },
    NoEligibleHome,
}

/// Pure, deterministic planner that gives unused space to a single-parity home.
/// Only for somebody who asked for it: the first disks of a home stay as chosen.
///
/// Safety rules:
/// - Hard-blocked while ANY disk is degraded/missing/failing or a replace/recovery is pending.
/// - Respects explicit `keep_as_spare`.
/// - Skips RAID6 (`p >= 2`), non-Ready sets, and sets with an attached SSD cache.
/// - Deterministic priority when several homes could take the new disk: smallest total protected
///   capacity first, tie-broken by `home_id` ascending.
pub fn plan_autogrow_for_new_disk(
    layout: &super::records::Layout,
    member_allocatable: &BTreeMap<String, (MediaKind, u64)>,
    host: &HostBudget,
    pool_degraded_or_recovering: bool,
    keep_as_spare: bool,
) -> AutoGrowPlan {
    if pool_degraded_or_recovering
        || layout.parity_sets.iter().any(|ps| {
            ps.state != super::records::ParitySetState::Ready
                || ps
                    .extra_tiers
                    .iter()
                    .any(|t| t.state != super::records::ParitySetState::Ready)
        })
    {
        return AutoGrowPlan::BlockedSteerToReplace {
            reason: "A disk in this pool is degraded, missing, or pending recovery; use Replace instead of auto-growing folders.".into(),
        };
    }
    if keep_as_spare {
        return AutoGrowPlan::KeepAsSpare;
    }

    let mut candidates: Vec<&super::records::ParitySet> = layout
        .parity_sets
        .iter()
        .filter(|ps| {
            ps.supports_spanning()
                && ps.ready.is_none()
                && ps.state == super::records::ParitySetState::Ready
                && !layout
                    .cache_attachments
                    .iter()
                    .any(|c| c.home_id == ps.home_id)
        })
        .collect();
    if candidates.is_empty() {
        return AutoGrowPlan::NoEligibleHome;
    }
    candidates.sort_by_key(|ps| {
        let tier0 = ps
            .member_bytes
            .saturating_mul(ps.members.len().saturating_sub(1) as u64);
        let extra: u64 = ps
            .extra_tiers
            .iter()
            .map(|t| {
                let mult = match t.kind {
                    super::records::TierKind::Raid1Mirror => 1u64,
                    super::records::TierKind::Raid5Ppl => t.members.len().saturating_sub(1) as u64,
                };
                t.member_bytes.saturating_mul(mult)
            })
            .fold(0u64, u64::saturating_add);
        (tier0.saturating_add(extra), ps.home_id.clone())
    });

    let mut full = None;
    let min_tier_member: u64 = 256 << 20;

    for ps in candidates {
        let mut eligible: Vec<(String, u64)> = member_allocatable
            .iter()
            .filter(|(_, (media, bytes))| {
                *bytes >= min_tier_member
                    && match ps.policy.media {
                        super::policy::MediaFilter::Any => true,
                        super::policy::MediaFilter::HddOnly => *media == MediaKind::Hdd,
                        super::policy::MediaFilter::SsdOnly => *media == MediaKind::Ssd,
                    }
            })
            .map(|(g, (_, b))| (g.clone(), *b))
            .collect();
        // Prefer the disks with the most free space (tie-break deterministically by GUID).
        eligible.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));

        if eligible.len() < 2 {
            let unmatched = eligible.first().map(|(_, b)| *b).unwrap_or(0);
            if unmatched > 0 {
                return AutoGrowPlan::UnmatchedTail {
                    unmatched_bytes: unmatched,
                    reason: "Only one disk has matching free space; add another disk to form a protected group.".into(),
                };
            }
            continue;
        }

        // The width from 2 to 6 disks that adds the most space.
        let best = |max_width: usize| {
            let mut best: Option<(super::records::TierKind, Vec<String>, u64, u64)> = None;
            for w in 2..=max_width.min(6) {
                let slice = &eligible[..w];
                let mbytes =
                    super::parity_capacity::equal_member_bytes(slice.iter().map(|(_, b)| *b));
                if mbytes < min_tier_member {
                    continue;
                }
                let kind = if w == 2 {
                    super::records::TierKind::Raid1Mirror
                } else {
                    super::records::TierKind::Raid5Ppl
                };
                let usable = mbytes.saturating_mul((w - 1) as u64);
                let better = best
                    .as_ref()
                    .is_none_or(|(_, _, _, best_usable)| usable > *best_usable);
                if better {
                    let mut guids: Vec<String> = slice.iter().map(|(g, _)| g.clone()).collect();
                    guids.sort();
                    best = Some((kind, guids, mbytes, usable));
                }
            }
            best
        };
        if host.slices_available < 2 {
            full = full.max(best(eligible.len()).map(|(_, _, _, usable)| usable));
            continue;
        }
        let best = best(eligible.len().min(host.slices_available));
        if let Some((kind, members, member_bytes, usable_gain_bytes)) = best {
            return AutoGrowPlan::ExpandParity {
                home_id: ps.home_id.clone(),
                tier_index: ps.next_tier_index(),
                kind,
                members,
                member_bytes,
                usable_gain_bytes,
            };
        }
    }

    full.map_or(AutoGrowPlan::NoEligibleHome, |usable_gain_bytes| {
        AutoGrowPlan::Full { usable_gain_bytes }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::smart_pools::ledger::AdmissionLedger;
    use crate::storage::smart_pools::policy::{MediaFilter, PresetTemplate};

    fn g(n: u8) -> String {
        format!("00000000-0000-0000-0000-{n:012}")
    }

    fn snap() -> PoolSnapshot {
        PoolSnapshot {
            pool_id: "pool1".into(),
            generation: 5,
            captured_at: 1_797_700_000,
            healthy: true,
            active_members: (1..=4)
                .map(|i| DiskSnapshot {
                    member_guid: g(i),
                    model: format!("HDD-{i}"),
                    serial: format!("S{i}"),
                    size_bytes: 4 * DECIMAL_TB,
                    allocatable_bytes: 3 * DECIMAL_TB,
                    reserved_bytes: 0,
                    media: MediaKind::Hdd,
                    perf: Some(DiskPerf {
                        seq_read_mb_s: 180,
                        seq_write_mb_s: 160,
                        media: MediaKind::Hdd,
                        measured_at: 1_797_700_000,
                        method: "enrollment-direct-256m".into(),
                    }),
                    free_extents: Some(750_000),
                })
                .collect(),
            parity_storages: Vec::new(),
            retired_members: BTreeSet::new(),
            folders: vec![FolderSnapshot {
                id: "f1".into(),
                name: "media".into(),
                home_id: "h1".into(),
                policy: LayoutPolicy::from_template(PresetTemplate::Safe),
                participating_members: vec![g(1), g(2)],
                shared_with_siblings: false,
                used_bytes: Some(500_000_000_000),
                snapshot_history_bytes: Some(0),
                smb_editing_active: true,
            }],
            physical_units_used: 12,
            physical_units_cap: 512,
            has_pending_allocations: false,
        }
    }

    #[test]
    fn a_folder_shares_parity_storage_on_the_same_disks_when_there_is_no_room_for_more() {
        let mut host = AdmissionLedger::default().budget();
        host.slices_available = 3;
        let mut policy = LayoutPolicy::from_template(PresetTemplate::Safe);
        policy.recipe = Recipe::Parity { p: 1 };
        let mut s = snap();
        let refused = preview(&s, &host, &PreviewOp::CreateFolder, &policy, 0);
        assert_eq!(refused.refusals[0].code, "smart-parity-full");
        s.parity_storages = vec![(1..=4).map(g).collect()];
        let shared = preview(&s, &host, &PreviewOp::CreateFolder, &policy, 0);
        assert!(shared.valid);
        assert_eq!(shared.automatic_member_bytes, Some(0));
    }

    #[test]
    fn automatic_parity_uses_the_common_depth_then_safe_uses_the_pair() {
        let host = AdmissionLedger::default().budget();
        let mut s = snap();
        for d in &mut s.active_members[2..] {
            d.size_bytes = 8 * DECIMAL_TB;
            d.allocatable_bytes += 4 * DECIMAL_TB;
        }
        let mut policy = LayoutPolicy::from_template(PresetTemplate::Safe);
        policy.recipe = Recipe::Parity { p: 1 };
        let wide = preview(&s, &host, &PreviewOp::CreateFolder, &policy, 0);
        let member = wide.automatic_member_bytes.unwrap();
        assert_eq!(member, ((3 * DECIMAL_TB) >> 30) << 30);
        assert!(wide.valid && member > (1 << 40));
        let overhead = (u64::from(host.default_journal_mib) + 4) << 20;
        assert_eq!(wide.usable_bytes, (member - overhead) * 96 / 100 * 3);
        for disk in &mut s.active_members {
            disk.allocatable_bytes -= member;
        }
        let mut three = s.clone();
        three.active_members[1].allocatable_bytes = DECIMAL_TB;
        assert_eq!(
            preview(&three, &host, &PreviewOp::CreateFolder, &policy, 0).participating_members,
            vec![g(3), g(4), g(2)]
        );
        policy.recipe = Recipe::Copies { n: 2 };
        let pair = preview(&s, &host, &PreviewOp::CreateFolder, &policy, 0);
        assert!(pair.valid);
        assert_eq!(pair.participating_members, vec![g(3), g(4)]);
        policy.scope = DiskScope::Exact {
            members: (1..=4).map(g).collect(),
        };
        assert_eq!(
            preview(&s, &host, &PreviewOp::CreateFolder, &policy, 0)
                .participating_members
                .len(),
            4
        );
    }

    #[test]
    fn preview_computes_decimal_1tb_parity_shares_and_preserves_smb_editing() {
        let s = snap();
        let host = AdmissionLedger {
            default_journal_mib: 8,
            ..Default::default()
        }
        .budget();
        let parity3 = LayoutPolicy {
            recipe: Recipe::Parity { p: 1 },
            scope: DiskScope::Exact {
                members: BTreeSet::from([g(1), g(2), g(3)]),
            },
            media: MediaFilter::Any,
            cache: None,
        };
        let out = preview(&s, &host, &PreviewOp::CreateFolder, &parity3, 0);
        assert!(out.valid);
        assert_eq!(out.allocation_per_tb.len(), 3);
        // 3-disk RAID5: per decimal 1 TB of payload, each disk holds 0.5 TB (500 GB)
        assert_eq!(
            out.allocation_per_tb[0].modeled_bytes_per_tb,
            500_000_000_000
        );
        assert_eq!(out.failures_tolerated, 1);
        assert!(
            out.failure_summary
                .contains("1 disk's worth of distributed parity")
        );

        // Adding a third leg preserves editing after the layout change.
        let safe3 = LayoutPolicy {
            recipe: Recipe::Copies { n: 2 },
            scope: DiskScope::Exact {
                members: BTreeSet::from([g(1), g(2), g(3)]),
            },
            media: MediaFilter::Any,
            cache: None,
        };
        let ch = preview(
            &s,
            &host,
            &PreviewOp::ChangeFolder {
                folder_id: "f1".into(),
            },
            &safe3,
            0,
        );
        assert!(ch.valid);
        let cp = ch.change.unwrap();
        assert_eq!(cp.mode, ChangeMode::Online);
        assert!(cp.smb_editing_supported);
        assert!(!cp.smb_editing_becomes_readonly);
        // Adding a disk does not remove any leg LV, so vg_extents_released_immediately is false.
        assert!(!cp.vg_extents_released_immediately);

        // Unknown folder_id is refused with valid = false
        let bad = preview(
            &s,
            &host,
            &PreviewOp::ChangeFolder {
                folder_id: "does-not-exist".into(),
            },
            &safe3,
            0,
        );
        assert!(!bad.valid);
        assert!(bad.refusals.iter().any(|r| r.code == "unknown-folder"));

        // Asymmetric 3-copy water-filling: [10, 10, 1] with n=3 yields 1 TB, not 7 TB
        assert_eq!(copies_usable_bytes(&[10, 10, 1], 3), 1);
        assert_eq!(copies_usable_bytes(&[10, 4, 4], 2), 8);
        assert_eq!(copies_usable_bytes(&[10, 10, 10], 2), 15);

        // Oversized requested_bytes is refused
        let over = preview(
            &s,
            &host,
            &PreviewOp::CreateFolder,
            &parity3,
            10 * DECIMAL_TB,
        );
        assert!(!over.valid);
        assert!(
            over.refusals
                .iter()
                .any(|r| r.code == "insufficient-capacity")
        );
    }

    #[test]
    fn mb2_blocker6_calibration_rejects_short_reads_missing_paths_and_timeouts() {
        let dir = tempfile::tempdir().unwrap();
        // 1. Short read (< 16 MiB) must fail explicitly, never succeed with partial bytes.
        let short = dir.path().join("short.bin");
        std::fs::write(&short, vec![0xABu8; 4096]).unwrap();
        let err = calibrate_disk_perf_with_timeout(
            short.to_str().unwrap(),
            MediaKind::Hdd,
            1_700_000_000,
            std::time::Duration::from_secs(2),
        )
        .unwrap_err();
        assert!(
            err.to_string().contains("short read"),
            "expected short read error, got: {err}"
        );

        // 2. Nonexistent / unreadable path must fail explicitly.
        let missing = dir.path().join("does-not-exist.bin");
        assert!(
            calibrate_disk_perf_with_timeout(
                missing.to_str().unwrap(),
                MediaKind::Hdd,
                1_700_000_000,
                std::time::Duration::from_secs(2),
            )
            .is_err()
        );

        // 3. Stalled device (FIFO with no writer, opened O_RDWR on another handle or blocking read)
        // must time out cleanly instead of hanging.
        let fifo = dir.path().join("stalled.fifo");
        let status = std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .unwrap();
        assert!(status.success());
        let err = calibrate_disk_perf_with_timeout(
            fifo.to_str().unwrap(),
            MediaKind::Hdd,
            1_700_000_000,
            std::time::Duration::from_millis(80),
        )
        .unwrap_err();
        assert!(
            err.to_string().contains("timed out"),
            "expected timeout error, got: {err}"
        );

        // 4. Full 16 MiB read succeeds and distinguishes buffered read from inferred write.
        let full = dir.path().join("full16m.bin");
        std::fs::write(&full, vec![0x5Au8; 16 << 20]).unwrap();
        let perf = calibrate_disk_perf_with_timeout(
            full.to_str().unwrap(),
            MediaKind::Ssd,
            1_700_000_000,
            std::time::Duration::from_secs(5),
        )
        .unwrap();
        assert!(perf.seq_read_mb_s >= 1);
        assert_eq!(perf.media, MediaKind::Ssd);
        assert_eq!(perf.method, "buffered-seq-read-16m-inferred-write");
    }

    #[test]
    fn mb2_blocker2_free_extent_witness_invalidates_on_revision_change_and_pending_job() {
        let pool = "blocker2-witness-test-pool";
        let mut ext = BTreeMap::new();
        ext.insert("g1".into(), 1000u64);
        super::super::store::cache_free_extents(pool, "dig-1", 1, 100, ext.clone());

        // Matching (digest, generation) returns the cached witness.
        assert_eq!(
            super::super::store::get_cached_free_extents(pool, "dig-1", 1).get("g1"),
            Some(&1000)
        );
        // Stale generation or digest returns empty — old free space is NEVER certified as current.
        assert!(super::super::store::get_cached_free_extents(pool, "dig-2", 2).is_empty());
        assert!(super::super::store::get_cached_free_extents(pool, "dig-1", 2).is_empty());

        // Marking a pending job immediately invalidates cached extents.
        super::super::store::set_cached_pool_pending_job(pool, true);
        assert!(super::super::store::get_cached_free_extents(pool, "dig-1", 1).is_empty());

        // Settling clears has_pending_job so witness is not stuck pending forever.
        super::super::store::set_cached_pool_pending_job(pool, false);
        super::super::store::cache_free_extents(pool, "dig-2", 2, 200, ext);
        assert_eq!(
            super::super::store::get_cached_free_extents(pool, "dig-2", 2).get("g1"),
            Some(&1000)
        );
    }

    #[test]
    fn mb2_recheck_blocker6_command_timeout_kills_stalled_subprocess_and_invalid_preview_zeroes_tolerance()
     {
        // Final Blocker 1: timeout detaches child; sole owner kills via Child handle and releases
        // ProbeGuard on exit, allowing a subsequent retry on the EXACT SAME key!
        let key = "test-retry-after-timeout-key";
        let err = super::super::linux::command_timeout_detached(
            key,
            "sleep",
            &["5"],
            std::time::Duration::from_millis(60),
        )
        .unwrap_err();
        assert!(
            err.to_string().contains("calibration unavailable"),
            "expected calibration unavailable error, got: {err}"
        );
        // Wait briefly for the detached worker to kill & reap `sleep 5` and drop ProbeGuard.
        let mut retried = None;
        for _ in 0..40 {
            if let Ok(out) = super::super::linux::command_timeout_detached(
                key,
                "echo",
                &["ok"],
                std::time::Duration::from_secs(1),
            ) {
                retried = Some(out);
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
        assert_eq!(retried.as_deref().map(str::trim), Some("ok"));

        // Concurrent atomic reservation rejects overlapping probe on the same key.
        let _g = super::super::linux::try_reserve_probe("test-concurrent-key").unwrap();
        let err2 = super::super::linux::command_timeout_detached(
            "test-concurrent-key",
            "true",
            &[],
            std::time::Duration::from_secs(1),
        )
        .unwrap_err();
        assert!(err2.to_string().contains("calibration unavailable"));
        drop(_g);

        // Code #1: preset_for_policy maps Copies(3) -> SuperSafe and Copies(2) -> Safe so
        // normal commit and Mutating recovery always agree on the target preset.
        assert_eq!(
            super::super::live_change::preset_for_policy(
                &LayoutPolicy {
                    recipe: Recipe::Copies { n: 3 },
                    scope: DiskScope::Auto,
                    media: MediaFilter::Any,
                    cache: None,
                },
                enzimos_server_protocol::SmartPreset::Safe,
            ),
            enzimos_server_protocol::SmartPreset::SuperSafe
        );
        assert_eq!(
            super::super::live_change::preset_for_policy(
                &LayoutPolicy {
                    recipe: Recipe::Copies { n: 2 },
                    scope: DiskScope::Auto,
                    media: MediaFilter::Any,
                    cache: None,
                },
                enzimos_server_protocol::SmartPreset::SuperSafe,
            ),
            enzimos_server_protocol::SmartPreset::Safe
        );

        // Design #2: invalid 2-disk 3-copy preview MUST report failures_tolerated == 0.
        let mut s = snap();
        s.folders.clear();
        let host = super::super::ledger::AdmissionLedger::default().budget();
        let invalid3 = LayoutPolicy {
            recipe: Recipe::Copies { n: 3 },
            scope: DiskScope::Exact {
                members: BTreeSet::from([g(1), g(2)]),
            },
            media: MediaFilter::Any,
            cache: None,
        };
        let res = preview(&s, &host, &PreviewOp::CreateFolder, &invalid3, 0);
        assert!(!res.valid);
        assert_eq!(res.failures_tolerated, 0);
        assert!(!res.failure_summary.contains("2 disk failures tolerated"));
    }

    #[test]
    fn fast_mirror_uncap_and_unequal_multi_ssd_asymmetric_sizing() {
        // Unequal SSDs (1 TiB + 2 TiB) must be bounded by min_allocatable * len, never sum.
        let one_tib = 1u64 << 40;
        let two_tib = 2u64 << 40;
        let four_tib = 4u64 << 40;
        let ssd_max = fast_mirror_side_max_bytes(&[one_tib, two_tib]);
        let expected_ssd_max = (one_tib - FAST_MIRROR_RAID0_DATA_OFFSET_BYTES) * 2;
        assert_eq!(ssd_max, expected_ssd_max);
        assert!(ssd_max > one_tib, "must exceed old 1 TiB cap");

        // Auto side bytes for 2 unequal SSDs (1 TiB + 2 TiB) paired with 3 HDDs (4 TiB each).
        let auto =
            fast_mirror_auto_side_bytes(&[one_tib, two_tib], &[four_tib, four_tib, four_tib]);
        assert!(auto > one_tib, "auto side bytes must exceed 1 TiB");
        assert!(auto <= expected_ssd_max);
        let (aligned, ssd_lv, hdd_lv) = fast_mirror_leg_bytes(auto, 2, 3).unwrap();
        assert_eq!(aligned, auto);
        assert_eq!((ssd_lv - FAST_MIRROR_RAID0_DATA_OFFSET_BYTES) * 2, aligned);
        assert_eq!((hdd_lv - FAST_MIRROR_RAID0_DATA_OFFSET_BYTES) * 3, aligned);

        // Asymmetric (1 SSD, 2 HDD) must export identical backing size on both sides.
        let asym_auto = fast_mirror_auto_side_bytes(&[two_tib], &[two_tib, two_tib]);
        assert_eq!(asym_auto, two_tib);
        let (aligned_a, ssd_lv_a, hdd_lv_a) = fast_mirror_leg_bytes(asym_auto, 1, 2).unwrap();
        assert_eq!(ssd_lv_a, aligned_a);
        assert_eq!(
            (hdd_lv_a - FAST_MIRROR_RAID0_DATA_OFFSET_BYTES) * 2,
            aligned_a
        );
    }

    #[test]
    fn autogrow_planner_handles_mixed_disks_degraded_block_spare_and_priority() {
        use super::super::policy::{DiskScope, LayoutPolicy, MediaFilter, Recipe};
        use super::super::records::{Layout, ParityMember, ParitySet, ParitySetState, TierKind};

        let mk_pm = |n: u8| ParityMember {
            absent: Default::default(),
            member_guid: g(n),
            lv_uuid: format!("lv-{n}"),
            dm_uuid: format!("dm-{n}"),
            provided_data_sectors: 1 << 20,
            sector_size: 4096,
            tag_size: 4,
            journal_size: 8 << 20,
            verified: true,
        };
        let mk_ps = |home_id: &str, member_bytes: u64, scope: DiskScope, p: u8| ParitySet {
            home_id: home_id.into(),
            md_uuid: format!("md-{home_id}"),
            fs_uuid: format!("00000000-0000-0000-0000-{home_id:0>12}"),
            data_offset_sectors: 4096,
            chunk_bytes: 128 << 10,
            member_bytes,
            state: ParitySetState::Ready,
            policy: LayoutPolicy {
                recipe: Recipe::Parity { p },
                scope,
                media: MediaFilter::Any,
                cache: None,
            },
            members: vec![mk_pm(1), mk_pm(2), mk_pm(3), mk_pm(4)],
            extra_tiers: vec![],
            ready: None,
            marks: None,
        };
        let layout = Layout {
            local: Default::default(),
            writers_active: None,
            active_writer_homes: BTreeMap::new(),
            name: "p".into(),
            members: vec![],
            retired: vec![],
            areas: vec![],
            parity_sets: vec![
                mk_ps("home_b", 4u64 << 40, DiskScope::Auto, 1),
                mk_ps("home_a", 2u64 << 40, DiskScope::Auto, 1),
                mk_ps("home_r6", 1u64 << 40, DiskScope::Auto, 2),
                mk_ps(
                    "home_exact",
                    2u64 << 40,
                    DiskScope::Exact {
                        members: BTreeSet::from([g(1), g(2), g(3), g(4)]),
                    },
                    1,
                ),
            ],
            fast_mirrors: vec![],
            cache_attachments: vec![],
            folders: vec![],
        };
        let host = super::super::ledger::AdmissionLedger::default().budget();
        let mut free = BTreeMap::new();
        // 4 small disks full, 2 large 12 TiB disks with 7 TiB free each -> 2-disk Raid1Mirror!
        free.insert(g(1), (MediaKind::Hdd, 0));
        free.insert(g(2), (MediaKind::Hdd, 0));
        free.insert(g(3), (MediaKind::Hdd, 0));
        free.insert(g(4), (MediaKind::Hdd, 0));
        free.insert(g(5), (MediaKind::Hdd, 7u64 << 40));
        free.insert(g(6), (MediaKind::Hdd, 7u64 << 40));

        // 1. Degraded / recovering pool is HARD-BLOCKED and steers to Replace.
        assert!(matches!(
            plan_autogrow_for_new_disk(&layout, &free, &host, true, false),
            AutoGrowPlan::BlockedSteerToReplace { .. }
        ));

        // 2. Explicit Keep as spare never touches any home.
        assert_eq!(
            plan_autogrow_for_new_disk(&layout, &free, &host, false, true),
            AutoGrowPlan::KeepAsSpare
        );

        // 3. Deterministic priority selects smallest Auto p=1 home (home_a) and forms Raid1Mirror on g(5)+g(6).
        match plan_autogrow_for_new_disk(&layout, &free, &host, false, false) {
            AutoGrowPlan::ExpandParity {
                home_id,
                tier_index,
                kind,
                members,
                member_bytes,
                ..
            } => {
                assert_eq!(home_id, "home_a");
                assert_eq!(tier_index, 1);
                assert_eq!(kind, TierKind::Raid1Mirror);
                assert_eq!(members, vec![g(5), g(6)]);
                assert_eq!(member_bytes, 7u64 << 40);
            }
            other => panic!("unexpected autogrow plan: {other:?}"),
        }

        let mut full = host.clone();
        full.slices_available = 1;
        assert_eq!(
            plan_autogrow_for_new_disk(&layout, &free, &full, false, false),
            AutoGrowPlan::Full {
                usable_gain_bytes: 7u64 << 40
            }
        );

        // 4. Only 1 disk with free space (e.g. 4,4,8,8 + single 12 TB) -> UnmatchedTail.
        free.insert(g(5), (MediaKind::Hdd, 0));
        assert!(matches!(
            plan_autogrow_for_new_disk(&layout, &free, &host, false, false),
            AutoGrowPlan::UnmatchedTail { .. }
        ));
    }
}
