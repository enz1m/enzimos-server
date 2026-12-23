//! Composable layout policy and single normative validation table.
//!
//! Used identically by pure preview, execution, record loading, and recovery.
//! Fresh-install v4 records only; distributed parity only (no dedicated parity
//! disk and no md RAID4).

use super::{Layout, Result, require};
use crate::operation::valid_id;
use enzimos_server_protocol::SmartPreset;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// Physical record unit cap (plan §4.1): counts members + areas + parity sets +
/// leg/slot bindings + retained folders.
pub const MAX_PHYSICAL_UNITS: usize = 512;

/// Reserve at least this many physical units for in-flight moves/replacements.
pub const RESERVED_RECOVERY_UNITS: usize = 16;

/// Reserve 1 MiB inside the 8 MiB record body for recovery/retirement metadata.
pub const MAX_PROJECTED_RECORD_BYTES: usize = super::records::MAX_BODY - (1 << 20);

/// Default dm-cache block size (256 KiB = 512 sectors), locked by Dell M-C0 C05.
pub const DEFAULT_CACHE_BLOCK_BYTES: u32 = 256 * 1024;
/// Minimum/maximum qualified dm-cache block sizes (must be multiples of 32 KiB).
pub const MIN_CACHE_BLOCK_BYTES: u32 = 64 * 1024;
pub const MAX_CACHE_BLOCK_BYTES: u32 = 512 * 1024;
/// Hard per-cache block-count ceiling (524,288 blocks = 128 GiB at 256 KiB blocks).
pub const MAX_CACHE_BLOCKS_PER_ATTACHMENT: u64 = 524_288;
/// Per-host concurrency cap on active dm-cache attachments alongside Stage A/B.
pub const MAX_ACTIVE_CACHES_PER_HOST: usize = 4;
/// WriteBack SSD cache is enabled by default behind the 2-SSD mirrored requirement after
/// passing M-C1b targeted QEMU qualification and review. Gate code and the
/// `ENZIMOS_SMART_WRITEBACK_QUALIFIED=0` kill switch are preserved so it can be disabled again.
pub const WRITEBACK_CACHE_ENABLED_DEFAULT: bool = true;

/// Returns whether WriteBack SSD caching is enabled on this host.
/// Set `ENZIMOS_SMART_WRITEBACK_QUALIFIED=0` (or flip `WRITEBACK_CACHE_ENABLED_DEFAULT`)
/// to switch WriteBack off again while preserving the 2-SSD mirrored requirement.
pub fn writeback_cache_enabled() -> bool {
    if let Ok(v) = std::env::var("ENZIMOS_SMART_WRITEBACK_QUALIFIED") {
        return v == "1";
    }
    WRITEBACK_CACHE_ENABLED_DEFAULT
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "camelCase")]
pub enum PresetTemplate {
    Unsafe,
    Safe,
    SuperSafe,
    Fast,
    SuperFast,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "camelCase")]
pub enum MediaFilter {
    Any,
    HddOnly,
    SsdOnly,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "camelCase")]
pub enum CacheMode {
    WriteThrough,
    WriteBack,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CachePolicy {
    pub members: BTreeSet<String>,
    pub mode: CacheMode,
    /// Optional explicit cache data size in bytes (aligned down to block_size_bytes).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size_bytes: Option<u64>,
    /// Optional dm-cache block size in bytes (default 256 KiB = 512 sectors).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub block_size_bytes: Option<u32>,
}

impl CachePolicy {
    pub fn effective_block_size_bytes(&self) -> u32 {
        self.block_size_bytes.unwrap_or(DEFAULT_CACHE_BLOCK_BYTES)
    }

    /// Number of cache blocks for a given usable cache data size in bytes.
    pub fn cache_blocks_for(&self, data_bytes: u64) -> u64 {
        let bs = u64::from(self.effective_block_size_bytes().max(1));
        data_bytes / bs
    }

    /// Required dm-cache metadata v2 device size in bytes:
    /// align_4MiB(max(16 MiB, 4 MiB + 16 B * cache_blocks)).
    pub fn metadata_bytes_for(cache_blocks: u64) -> u64 {
        let raw = (4u64 << 20)
            .saturating_add(cache_blocks.saturating_mul(16))
            .max(16u64 << 20);
        let align = 4u64 << 20;
        raw.div_ceil(align).saturating_mul(align)
    }

    /// Width-derived dm-integrity mapping count (Revision 3 Blocker #2):
    /// 0 for 1-SSD WriteThrough, 2 for 2-SSD mirrored WriteThrough or WriteBack.
    pub fn integrity_mappings(&self) -> usize {
        if self.members.len() >= 2 { 2 } else { 0 }
    }

    /// Estimated SMQ policy RAM in MiB (~25 bytes per cache block, rounded up).
    pub fn smq_ram_mib(cache_blocks: u64) -> u64 {
        cache_blocks.saturating_mul(25).div_ceil(1 << 20)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(tag = "mode", rename_all = "camelCase", deny_unknown_fields)]
pub enum DiskScope {
    /// Planner picks eligible members (default).
    Auto,
    /// Exact pinned member records_guids. All listed members must participate.
    Exact { members: BTreeSet<String> },
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum Recipe {
    /// Unsafe: 1-leg btrfs (single data, dup metadata).
    Single,
    /// Required stripe: btrfs raid0 over >=2 legs. Unprotected.
    Stripe,
    /// Replicated btrfs: n = 2 (raid1, >=2 legs) or n = 3 (raid1c3, >=3 legs).
    Copies { n: u8 },
    /// Distributed parity: md RAID5+PPL over journaled dm-integrity, p = 1, 3..=6 equal-sized slices.
    /// Distributed only — no dedicated parity disk and no md RAID4.
    Parity { p: u8 },
    /// Stage C Ultrafast: 2 independent sides (SSD side + HDD side).
    FastMirror {
        ssd_side: BTreeSet<String>,
        hdd_side: BTreeSet<String>,
    },
    /// Mirror tail: withheld until B-05 passes every arm and Stage B mirror tail is enabled.
    MirrorTail,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LayoutPolicy {
    pub recipe: Recipe,
    pub scope: DiskScope,
    pub media: MediaFilter,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache: Option<CachePolicy>,
}

impl LayoutPolicy {
    pub fn from_template(template: PresetTemplate) -> Self {
        match template {
            PresetTemplate::Unsafe => Self {
                recipe: Recipe::Single,
                scope: DiskScope::Auto,
                media: MediaFilter::Any,
                cache: None,
            },
            PresetTemplate::Safe => Self {
                recipe: Recipe::Copies { n: 2 },
                scope: DiskScope::Auto,
                media: MediaFilter::Any,
                cache: None,
            },
            PresetTemplate::SuperSafe => Self {
                recipe: Recipe::Copies { n: 3 },
                scope: DiskScope::Auto,
                media: MediaFilter::Any,
                cache: None,
            },
            PresetTemplate::Fast => Self {
                recipe: Recipe::Stripe,
                scope: DiskScope::Auto,
                media: MediaFilter::Any,
                cache: None,
            },
            PresetTemplate::SuperFast => Self {
                recipe: Recipe::FastMirror {
                    ssd_side: BTreeSet::new(),
                    hdd_side: BTreeSet::new(),
                },
                scope: DiskScope::Auto,
                media: MediaFilter::Any,
                cache: None,
            },
        }
    }

    pub fn from_stage_a_preset(preset: SmartPreset) -> Self {
        match preset {
            SmartPreset::Safe => Self::from_template(PresetTemplate::Safe),
            SmartPreset::SuperSafe => Self::from_template(PresetTemplate::SuperSafe),
            SmartPreset::Fast => Self::from_template(PresetTemplate::Fast),
        }
    }

    pub fn from_stage_a_area(preset: SmartPreset, legs: usize) -> Self {
        if preset == SmartPreset::Fast && legs == 1 {
            Self::from_template(PresetTemplate::Unsafe)
        } else {
            Self::from_stage_a_preset(preset)
        }
    }

    pub fn min_legs(&self) -> usize {
        match self.recipe {
            Recipe::Single => 1,
            Recipe::Stripe | Recipe::Copies { n: 2 } | Recipe::MirrorTail => 2,
            Recipe::Copies { n: 3 } | Recipe::Parity { p: 1 } => 3,
            Recipe::FastMirror { .. } => 2,
            Recipe::Copies { n } => usize::from(n.max(1)),
            Recipe::Parity { p } => usize::from(p).saturating_add(2),
        }
    }

    pub fn max_legs(&self) -> usize {
        match self.recipe {
            Recipe::Single => 1,
            Recipe::MirrorTail => 2,
            Recipe::Parity { .. } => 6,
            _ => 32,
        }
    }

    /// True when this policy can host qualified VFS-admitted SMB editing.
    pub fn supports_smb_editing(&self, active_legs: usize) -> bool {
        match self.recipe {
            Recipe::Copies { n: 2 } | Recipe::Stripe => {
                self.cache.is_none() && (2..=32).contains(&active_legs)
            }
            Recipe::Copies { n: 3 } => self.cache.is_none() && (3..=32).contains(&active_legs),
            Recipe::Single => active_legs == 1,
            Recipe::Parity { p: 1 } => active_legs >= 3,
            Recipe::Parity { p: 2 } => active_legs >= 4,
            Recipe::FastMirror { .. } | Recipe::MirrorTail => {
                self.cache.is_none() && active_legs >= 2
            }
            _ => false,
        }
    }

    /// Healthy survivability = min arbitrary participating disk losses that can
    /// destroy data, minus 1.
    pub fn healthy_survivability(&self) -> u8 {
        match self.recipe {
            Recipe::Single | Recipe::Stripe => 0,
            Recipe::Copies { n: 2 } | Recipe::Parity { p: 1 } | Recipe::MirrorTail => 1,
            Recipe::Copies { n: 3 } | Recipe::Parity { p: 2 } => 2,
            Recipe::FastMirror { .. } => 1,
            _ => 0,
        }
    }

    pub fn requires_unprotected_confirmation(&self) -> bool {
        matches!(self.recipe, Recipe::Single | Recipe::Stripe)
    }
}

/// Validation mode distinguishes create/modify (strict: no retired/unknown/duplicate IDs)
/// from load/recovery (preserves degraded legs referencing retired identities).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ValidationMode {
    CreateOrModify,
    LoadOrRecovery,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PolicyRefusal {
    pub code: String,
    pub message: String,
}

/// Validate a raw member list before set normalization (catches duplicates before BTreeSet).
pub fn validate_raw_members(raw: &[String]) -> Result<BTreeSet<String>> {
    let mut set = BTreeSet::new();
    for id in raw {
        require(
            super::records::guid(id) && set.insert(id.clone()),
            "duplicate or invalid member identity",
        )?;
    }
    Ok(set)
}

/// Single normative validation table shared by preview, execution, record load, and recovery.
pub fn validate_policy(
    policy: &LayoutPolicy,
    active_members: &BTreeSet<String>,
    retired_members: &BTreeSet<String>,
    mode: ValidationMode,
) -> std::result::Result<(), Vec<PolicyRefusal>> {
    let mut refusals = Vec::new();
    let mut push = |code: &'static str, message: String| {
        refusals.push(PolicyRefusal {
            code: code.to_owned(),
            message,
        });
    };

    if let Some(cache) = &policy.cache {
        if !matches!(policy.recipe, Recipe::Parity { .. } | Recipe::Single) {
            push(
                "cache-requires-single-origin",
                "SSD cache applies only to Parity or single-disk folders. For 2-copy folders with an SSD, use Fast mirror (Super fast).".into(),
            );
        }
        match cache.mode {
            CacheMode::WriteThrough => {
                if cache.members.is_empty() {
                    push(
                        "insufficient-cache-disks",
                        "Write-through SSD cache requires 1 or 2 SSDs".into(),
                    );
                } else if cache.members.len() > 2 {
                    push(
                        "too-many-cache-disks",
                        format!(
                            "Write-through SSD cache supports at most 2 SSDs ({} selected)",
                            cache.members.len()
                        ),
                    );
                }
            }
            CacheMode::WriteBack => {
                if mode == ValidationMode::CreateOrModify && !writeback_cache_enabled() {
                    push(
                        "writeback-gated",
                        "Write-back SSD cache is disabled until bare-metal power-loss qualification passes. Choose Write-through instead.".into(),
                    );
                }
                if cache.members.len() < 2 {
                    push(
                        "writeback-requires-mirrored-ssd",
                        "Write-back cache requires 2 independent SSDs (mirrored) so a single SSD failure cannot lose unsaved writes.".into(),
                    );
                } else if cache.members.len() > 2 {
                    push(
                        "too-many-cache-disks",
                        format!(
                            "Write-back SSD cache requires strictly 2 SSDs ({} selected)",
                            cache.members.len()
                        ),
                    );
                }
            }
        }
        for id in &cache.members {
            if !super::records::guid(id) {
                push(
                    "invalid-member-id",
                    format!("Invalid cache disk identity {id}"),
                );
                continue;
            }
            let known_active = active_members.contains(id);
            let known_retired = retired_members.contains(id);
            match mode {
                ValidationMode::CreateOrModify => {
                    if !known_active {
                        let why = if known_retired {
                            format!("Cache disk {id} is retired and cannot be selected")
                        } else {
                            format!("Cache disk {id} is not a current pool member")
                        };
                        push("invalid-member-selection", why);
                    }
                }
                ValidationMode::LoadOrRecovery => {
                    if !known_active && !known_retired {
                        push(
                            "unknown-member",
                            format!("Cache disk {id} is unknown to this pool"),
                        );
                    }
                }
            }
        }
        if let DiskScope::Exact { members } = &policy.scope
            && !cache.members.is_disjoint(members)
        {
            push(
                "overlapping-disk-roles",
                "A disk cannot serve as both Data and Cache in the same folder".into(),
            );
        }
        if let Some(bs) = cache.block_size_bytes
            && (!(MIN_CACHE_BLOCK_BYTES..=MAX_CACHE_BLOCK_BYTES).contains(&bs)
                || bs % (32 * 1024) != 0)
        {
            push(
                "invalid-cache-block-size",
                format!(
                    "Cache block size must be a 32 KiB multiple between 64 KiB and 512 KiB (got {bs} B)"
                ),
            );
        }
        if let Some(sz) = cache.size_bytes {
            let bs = u64::from(cache.effective_block_size_bytes().max(1));
            let blocks = sz / bs;
            if blocks == 0 || blocks > MAX_CACHE_BLOCKS_PER_ATTACHMENT {
                push(
                    "invalid-cache-size",
                    format!(
                        "Cache size yields {blocks} blocks (allowed: 1..={MAX_CACHE_BLOCKS_PER_ATTACHMENT} blocks)"
                    ),
                );
            }
        }
    }

    match &policy.recipe {
        Recipe::Single => {}
        Recipe::Stripe => {}
        Recipe::Copies { n } => {
            if *n != 2 && *n != 3 {
                push(
                    "unsupported-copies",
                    format!("Copies must be 2 or 3 (got {n})"),
                );
            }
        }
        Recipe::Parity { p } => {
            if !matches!(*p, 1 | 2) {
                push(
                    "unsupported-parity",
                    format!("Parity must be 1 or 2 (got p = {p})"),
                );
            }
        }
        Recipe::FastMirror { ssd_side, hdd_side } => {
            if !ssd_side.is_disjoint(hdd_side) {
                push(
                    "overlapping-disk-roles",
                    "Fast mirror SSD side and HDD side must use distinct disks".into(),
                );
            }
            if let DiskScope::Exact { members } = &policy.scope {
                if ssd_side.is_empty() {
                    push(
                        "insufficient-ssd-members",
                        "Fast mirror requires at least 1 SSD on the SSD side".into(),
                    );
                }
                if hdd_side.is_empty() {
                    push(
                        "insufficient-hdd-members",
                        "Fast mirror requires at least 1 HDD on the HDD side".into(),
                    );
                }
                let union: BTreeSet<String> = ssd_side.union(hdd_side).cloned().collect();
                if &union != members {
                    push(
                        "fast-mirror-member-mismatch",
                        "Fast mirror SSD side and HDD side must together match the exact selected disks".into(),
                    );
                }
            }
        }
        Recipe::MirrorTail => {
            push(
                "mirror-tail-withheld",
                "Parity mirror tail is withheld until Stage B qualification enables it".into(),
            );
        }
    }

    match &policy.scope {
        DiskScope::Auto => {
            if mode == ValidationMode::CreateOrModify && active_members.len() < policy.min_legs() {
                push(
                    "insufficient-disks",
                    format!(
                        "This layout needs at least {} disks ({} available)",
                        policy.min_legs(),
                        active_members.len()
                    ),
                );
            }
        }
        DiskScope::Exact { members } => {
            if members.is_empty() {
                push("empty-disk-selection", "Select at least one disk".into());
            }
            for id in members {
                if !super::records::guid(id) {
                    push("invalid-member-id", format!("Invalid disk identity {id}"));
                    continue;
                }
                let known_active = active_members.contains(id);
                let known_retired = retired_members.contains(id);
                match mode {
                    ValidationMode::CreateOrModify => {
                        if !known_active {
                            let why = if known_retired {
                                format!("Disk {id} is retired and cannot be selected")
                            } else {
                                format!("Disk {id} is not a current pool member")
                            };
                            push("invalid-member-selection", why);
                        }
                    }
                    ValidationMode::LoadOrRecovery => {
                        if !known_active && !known_retired {
                            push(
                                "unknown-member",
                                format!("Pinned disk {id} is unknown to this pool"),
                            );
                        }
                    }
                }
            }
            if members.len() < policy.min_legs() {
                push(
                    "insufficient-disks",
                    format!(
                        "This layout needs at least {} disks ({} selected)",
                        policy.min_legs(),
                        members.len()
                    ),
                );
            }
            if members.len() > policy.max_legs() {
                push(
                    "too-many-disks",
                    format!(
                        "This layout supports at most {} disks ({} selected)",
                        policy.max_legs(),
                        members.len()
                    ),
                );
            }
        }
    }

    if refusals.is_empty() {
        Ok(())
    } else {
        Err(refusals)
    }
}

/// Exact physical record unit count (plan §4.1):
/// members + retired + areas + parity_sets + leg/slot bindings + retained folders.
pub fn physical_units(layout: &Layout) -> usize {
    let area_legs: usize = layout.areas.iter().map(|a| a.legs.len()).sum();
    let parity_slots: usize = layout
        .parity_sets
        .iter()
        .map(|s| s.total_slice_count() + s.extra_tiers.len())
        .sum();
    let fm_legs: usize = layout
        .fast_mirrors
        .iter()
        .map(|f| f.ssd_side.len() + f.hdd_side.len())
        .sum();
    let cache_legs: usize = layout
        .cache_attachments
        .iter()
        .map(|c| c.cache_members.len())
        .sum();
    let retained_folders = layout
        .folders
        .iter()
        .filter(|f| f.retained_until.is_some())
        .count();
    layout.members.len()
        + layout.retired.len()
        + layout.areas.len()
        + layout.parity_sets.len()
        + layout.fast_mirrors.len()
        + layout.cache_attachments.len()
        + area_legs
        + parity_slots
        + fm_legs
        + cache_legs
        + retained_folders
}

/// Enforce both the 512 physical-unit cap (with optional recovery reserve) and
/// the canonical serialized byte budget on a projected layout.
pub fn check_record_budget(layout: &Layout, reserve_recovery: bool) -> Result<()> {
    let limit = if reserve_recovery {
        MAX_PHYSICAL_UNITS - RESERVED_RECOVERY_UNITS
    } else {
        MAX_PHYSICAL_UNITS
    };
    let units = physical_units(layout);
    require(
        units <= limit,
        &format!("layout physical record units ({units}) exceed cap ({limit})"),
    )?;
    let bytes = super::records::encode(layout)?.len();
    require(
        bytes <= MAX_PROJECTED_RECORD_BYTES,
        &format!(
            "layout serialized size ({bytes} B) exceeds projected cap ({MAX_PROJECTED_RECORD_BYTES} B)"
        ),
    )?;
    Ok(())
}

pub fn valid_home_id(id: &str) -> bool {
    valid_id(id) || super::records::guid(id)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn g(n: u8) -> String {
        format!("00000000-0000-0000-0000-{n:012}")
    }

    #[test]
    fn normative_validation_table_enforces_closed_set_and_load_vs_create() {
        let active = BTreeSet::from([g(1), g(2), g(3), g(4)]);
        let retired = BTreeSet::from([g(9)]);

        // Valid Safe, SuperSafe, Parity p=1
        assert!(
            validate_policy(
                &LayoutPolicy::from_template(PresetTemplate::Safe),
                &active,
                &retired,
                ValidationMode::CreateOrModify
            )
            .is_ok()
        );
        let parity = LayoutPolicy {
            recipe: Recipe::Parity { p: 1 },
            scope: DiskScope::Exact {
                members: BTreeSet::from([g(1), g(2), g(3)]),
            },
            media: MediaFilter::Any,
            cache: None,
        };
        assert!(
            validate_policy(&parity, &active, &retired, ValidationMode::CreateOrModify).is_ok()
        );

        // Reject invalid tuples: copies=1, copies=4, parity=2, parity on 2 disks, parity on 7 disks
        for bad in [
            LayoutPolicy {
                recipe: Recipe::Copies { n: 1 },
                scope: DiskScope::Auto,
                media: MediaFilter::Any,
                cache: None,
            },
            LayoutPolicy {
                recipe: Recipe::Copies { n: 4 },
                scope: DiskScope::Auto,
                media: MediaFilter::Any,
                cache: None,
            },
            LayoutPolicy {
                recipe: Recipe::Parity { p: 3 },
                scope: DiskScope::Auto,
                media: MediaFilter::Any,
                cache: None,
            },
            LayoutPolicy {
                recipe: Recipe::Parity { p: 1 },
                scope: DiskScope::Exact {
                    members: BTreeSet::from([g(1), g(2)]),
                },
                media: MediaFilter::Any,
                cache: None,
            },
            LayoutPolicy {
                recipe: Recipe::MirrorTail,
                scope: DiskScope::Auto,
                media: MediaFilter::Any,
                cache: None,
            },
            LayoutPolicy {
                recipe: Recipe::Copies { n: 2 },
                scope: DiskScope::Auto,
                media: MediaFilter::Any,
                cache: Some(CachePolicy {
                    members: BTreeSet::from([g(4)]),
                    mode: CacheMode::WriteThrough,
                    size_bytes: None,
                    block_size_bytes: None,
                }),
            },
            LayoutPolicy {
                recipe: Recipe::Parity { p: 1 },
                scope: DiskScope::Exact {
                    members: BTreeSet::from([g(1), g(2), g(3)]),
                },
                media: MediaFilter::Any,
                cache: Some(CachePolicy {
                    members: BTreeSet::from([g(4)]),
                    mode: CacheMode::WriteBack,
                    size_bytes: None,
                    block_size_bytes: None,
                }),
            },
        ] {
            assert!(
                validate_policy(&bad, &active, &retired, ValidationMode::CreateOrModify).is_err(),
                "expected refusal for {bad:?}"
            );
        }

        // Retired member rejected on CreateOrModify, preserved on LoadOrRecovery
        let degraded = LayoutPolicy {
            recipe: Recipe::Copies { n: 2 },
            scope: DiskScope::Exact {
                members: BTreeSet::from([g(1), g(9)]),
            },
            media: MediaFilter::Any,
            cache: None,
        };
        assert!(
            validate_policy(&degraded, &active, &retired, ValidationMode::CreateOrModify).is_err()
        );
        assert!(
            validate_policy(&degraded, &active, &retired, ValidationMode::LoadOrRecovery).is_ok()
        );

        // Duplicate raw member rejected before normalization
        assert!(validate_raw_members(&[g(1), g(1)]).is_err());
        assert_eq!(validate_raw_members(&[g(1), g(2)]).unwrap().len(), 2);
    }

    #[test]
    fn smb_editing_gate_part_a_safe_supersafe_and_bare_unsafe() {
        let safe = LayoutPolicy::from_template(PresetTemplate::Safe);
        assert!(safe.supports_smb_editing(2));
        assert!(safe.supports_smb_editing(3));
        assert!(safe.supports_smb_editing(32));
        assert!(!safe.supports_smb_editing(33));

        let super_safe = LayoutPolicy::from_template(PresetTemplate::SuperSafe);
        assert!(super_safe.supports_smb_editing(3));
        assert!(!super_safe.supports_smb_editing(2));

        let unsafe_single = LayoutPolicy::from_template(PresetTemplate::Unsafe);
        assert!(unsafe_single.supports_smb_editing(1));
        assert!(!unsafe_single.supports_smb_editing(2));

        let parity = LayoutPolicy {
            recipe: Recipe::Parity { p: 1 },
            scope: DiskScope::Auto,
            media: MediaFilter::Any,
            cache: None,
        };
        assert!(parity.supports_smb_editing(3));
        assert!(!parity.supports_smb_editing(2));
        let dual = LayoutPolicy {
            recipe: Recipe::Parity { p: 2 },
            ..parity
        };
        assert_eq!(dual.min_legs(), 4);
        assert_eq!(dual.healthy_survivability(), 2);
        assert!(!dual.supports_smb_editing(3));
        assert!(dual.supports_smb_editing(4));

        let fast_mirror = LayoutPolicy {
            recipe: Recipe::MirrorTail,
            scope: DiskScope::Auto,
            media: MediaFilter::Any,
            cache: None,
        };
        assert!(fast_mirror.supports_smb_editing(2));

        let striped = LayoutPolicy::from_template(PresetTemplate::Fast);
        assert!(striped.supports_smb_editing(2));
    }

    #[test]
    fn record_unit_boundaries_511_512_513() {
        let mut layout = Layout {
            local: Default::default(),
            writers_active: None,
            active_writer_homes: Default::default(),
            name: "p".into(),
            members: vec![],
            retired: vec![],
            areas: vec![],
            parity_sets: vec![],
            fast_mirrors: vec![],
            cache_attachments: vec![],
            folders: vec![],
        };
        // Fill with retained folders to hit exact 511, 512, 513 units
        let make_folder = |i: usize| super::super::Folder {
            previous_versions: None,
            snapshots: vec![],
            retained_from: None,
            id: format!("{i:032x}"),
            name: format!("f{i}"),
            area: g(1),
            subvolume_id: 257 + i as u64,
            subvolume_uuid: g(2),
            grants: vec![],
            retained_until: Some(1_800_000_000),
        };
        for i in 0..511 {
            layout.folders.push(make_folder(i));
        }
        assert_eq!(physical_units(&layout), 511);
        assert!(check_record_budget(&layout, false).is_ok());
        assert!(check_record_budget(&layout, true).is_err());

        layout.folders.push(make_folder(511));
        assert_eq!(physical_units(&layout), 512);
        assert!(check_record_budget(&layout, false).is_ok());

        layout.folders.push(make_folder(512));
        assert_eq!(physical_units(&layout), 513);
        assert!(check_record_budget(&layout, false).is_err());
    }
}
