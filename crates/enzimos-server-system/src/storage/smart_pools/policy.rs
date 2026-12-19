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
                recipe: Recipe::Stripe,
                scope: DiskScope::Auto,
                media: MediaFilter::SsdOnly,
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

    /// True when this policy can host qualified VFS-admitted SMB editing
    /// (currently strictly 2-leg Safe).
    pub fn supports_smb_editing(&self, active_legs: usize) -> bool {
        matches!(self.recipe, Recipe::Copies { n: 2 })
            && self.cache.is_none()
            && active_legs == 2
    }

    /// Healthy survivability = min arbitrary participating disk losses that can
    /// destroy data, minus 1.
    pub fn healthy_survivability(&self) -> u8 {
        match self.recipe {
            Recipe::Single | Recipe::Stripe => 0,
            Recipe::Copies { n: 2 } | Recipe::Parity { p: 1 } | Recipe::MirrorTail => 1,
            Recipe::Copies { n: 3 } => 2,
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

    if policy.cache.is_some() {
        push(
            "stage-d-unavailable",
            "SSD cache is not yet available (Stage D)".into(),
        );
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
            if *p != 1 {
                push(
                    "unsupported-parity",
                    format!("Only single distributed parity (p = 1) is supported (got p = {p})"),
                );
            }
        }
        Recipe::FastMirror { .. } => {
            push(
                "stage-c-unavailable",
                "Fast mirror (Ultrafast) is not yet available (Stage C)".into(),
            );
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
    let parity_slots: usize = layout.parity_sets.iter().map(|s| s.members.len()).sum();
    let retained_folders = layout
        .folders
        .iter()
        .filter(|f| f.retained_until.is_some())
        .count();
    layout.members.len()
        + layout.retired.len()
        + layout.areas.len()
        + layout.parity_sets.len()
        + area_legs
        + parity_slots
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
        assert!(validate_policy(&parity, &active, &retired, ValidationMode::CreateOrModify).is_ok());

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
                recipe: Recipe::Parity { p: 2 },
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
    fn smb_editing_gate_is_strictly_two_leg_safe() {
        let safe = LayoutPolicy::from_template(PresetTemplate::Safe);
        assert!(safe.supports_smb_editing(2));
        assert!(!safe.supports_smb_editing(3));
        let parity = LayoutPolicy {
            recipe: Recipe::Parity { p: 1 },
            scope: DiskScope::Auto,
            media: MediaFilter::Any,
            cache: None,
        };
        assert!(!parity.supports_smb_editing(3));
        assert!(!LayoutPolicy::from_template(PresetTemplate::SuperSafe).supports_smb_editing(3));
    }

    #[test]
    fn record_unit_boundaries_511_512_513() {
        let mut layout = Layout {
            writers_active: None,
            name: "p".into(),
            members: vec![],
            retired: vec![],
            areas: vec![],
            parity_sets: vec![],
            folders: vec![],
        };
        // Fill with retained folders to hit exact 511, 512, 513 units
        let make_folder = |i: usize| super::super::Folder {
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
