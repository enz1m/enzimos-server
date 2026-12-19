//! Stage C (FastMirror) and Stage D (dm-cache SSD tier) runtime contracts,
//! strict dmsetup status tokenizer, Path A–D teardown authorization guard,
//! and crash-recoverable boot reconciliation (M-C1).
//!
//! Follows Revision 3 of SMART-POOLS-MC-DESIGN.md and SMART-POOLS-MC-DESIGN-RECHECK2.md:
//! - Strict dmsetup status tokenization including `0 <len> cache Fail`
//! - Never `dmsetup resume` before `dmsetup remove` after CleanHandoff
//! - Separate authorization for Path A (preserving stop), Path B (CleanHandoff),
//!   Path C (journaled WriteThrough bypass), and Path D (replacement while Attached)
//! - WriteBack gated off by default until bare-metal AC power-loss qualification passes.

use super::policy::{CacheMode, CachePolicy, DEFAULT_CACHE_BLOCK_BYTES, writeback_cache_enabled};
use super::{Result, invalid, require, unavailable};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::path::Path;

/// Default dm-cache migration threshold in 512 B sectors (1 MiB, locked from M-C0 C05).
pub const DEFAULT_MIGRATION_THRESHOLD_SECTORS: u64 = 2048;

/// Durable ownership state persisted in canonical decided pool records + `@storage-intents`
/// (outside the SSD pair) before admitting any writable use or filesystem replay.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "state", rename_all = "camelCase", deny_unknown_fields)]
pub enum CacheOwnership {
    Attached {
        attachment_generation: u64,
        mode: CacheMode,
        /// True ONLY if this attachment has been exclusively WriteThrough since fresh
        /// creation or since a committed CleanHandoff of any prior WriteBack attachment.
        exclusively_writethrough: bool,
    },
    Draining {
        attachment_generation: u64,
        mode: CacheMode,
    },
    CleanHandoff {
        attachment_generation: u64,
        origin_uuid: String,
    },
    Bypassed {
        attachment_generation: u64,
        origin_uuid: String,
    },
}

/// Durable identity binding for a Stage D dm-cache attachment (Revision 3 §3).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CacheAttachmentRecord {
    pub home_id: String,
    pub origin_uuid: String,
    pub origin_sectors: u64,
    pub cache_members: BTreeSet<String>,
    /// Present for 2-SSD mirrored caches (both 2-SSD WriteThrough and 2-SSD WriteBack).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_array_uuid: Option<String>,
    pub meta_offset_sectors: u64,
    pub meta_sectors: u64,
    pub data_offset_sectors: u64,
    pub data_sectors: u64,
    pub block_size_sectors: u32,
    pub metadata_version: u8,
    pub mode: CacheMode,
    pub attachment_generation: u64,
    pub ownership: CacheOwnership,
    /// True only once Finish is durable on all required pool members (Recheck2 Question a).
    #[serde(default)]
    pub finish_durable: bool,
}

/// Deterministic LV name for a FastMirror set leg on each SSD/HDD member VG.
pub fn fast_mirror_lv_name(home_id: &str) -> String {
    let short = &home_id[..home_id.len().min(12)];
    format!("fm{short}")
}

/// Deterministic LV name for a Stage D dm-cache leg on each cache SSD VG.
pub fn cache_lv_name(home_id: &str) -> String {
    let short = &home_id[..home_id.len().min(12)];
    format!("ca{short}")
}

/// Deterministic private mount path for a FastMirror set home.
pub fn fast_mirror_mount_path(pool: &str, home_id: &str) -> String {
    format!("/run/enzimos-server/pools/{pool}/fm-{home_id}")
}

/// Deterministic md device path for a FastMirror RAID1 array.
pub fn fast_mirror_md_path(pool: &str, home_id: &str) -> String {
    let p8 = &pool[..pool.len().min(8)];
    let h8 = &home_id[..home_id.len().min(8)];
    format!("/dev/md/ezfm-{p8}-{h8}")
}

/// Deterministic dm-integrity mapper name for a FastMirror side ("ssd" or "hdd").
pub fn fast_mirror_integrity_name(pool: &str, home_id: &str, side: &str) -> String {
    let p8 = &pool[..pool.len().min(8)];
    let h8 = &home_id[..home_id.len().min(8)];
    format!("ezfm-{p8}-{h8}-{side}")
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum FastMirrorCreatePhase {
    Allocating,
    Formatting,
    Verifying,
    Assembling,
    Committing,
}

/// Durable intent job persisted to `pools/{pool}/fast-mirror-create-job` BEFORE any LV
/// allocation so crash recovery cleans up unused job objects before Decide or rolls forward after Decide.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FastMirrorCreateJob {
    pub pool: String,
    pub home_id: String,
    pub folder_id: String,
    pub folder_name: String,
    pub ssd_side: Vec<String>,
    pub hdd_side: Vec<String>,
    pub side_bytes: u64,
    pub journal_mib: u32,
    pub lv_tag: String,
    pub phase: FastMirrorCreatePhase,
    #[serde(default)]
    pub md_uuid: Option<String>,
    #[serde(default)]
    pub fs_uuid: Option<String>,
    #[serde(default)]
    pub exported_sectors: Option<u64>,
    #[serde(default)]
    pub subvolume_id: Option<u64>,
    #[serde(default)]
    pub subvolume_uuid: Option<String>,
    #[serde(default)]
    pub decided: bool,
}

/// Durable identity binding for a Stage C FastMirror set (Revision 3 §2).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FastMirrorRecord {
    pub home_id: String,
    pub ssd_side: BTreeSet<String>,
    pub hdd_side: BTreeSet<String>,
    pub md_uuid: String,
    pub fs_uuid: String,
    pub exported_sectors: u64,
    pub degraded_writer_epoch: bool,
}

/// Parsed dm-cache `dmsetup status` line (strictly tokenized, Recheck2 §4c & Follow-up #2).
#[derive(Clone, Debug, PartialEq, Eq)]
#[allow(clippy::large_enum_variant)]
pub enum DmCacheStatus {
    /// Short 4-token `0 <len> cache Fail` emitted by Linux dm-cache in CM_FAIL mode.
    Fail { start: u64, length: u64 },
    /// Healthy or degraded full status line with all variable-length sections strictly walked.
    Active {
        start: u64,
        length: u64,
        meta_block_size: u64,
        meta_used: u64,
        meta_total: u64,
        data_block_size: u64,
        cache_used: u64,
        cache_total: u64,
        read_hits: u64,
        read_misses: u64,
        write_hits: u64,
        write_misses: u64,
        demotions: u64,
        promotions: u64,
        nr_dirty: u64,
        features: Vec<String>,
        core_args: Vec<String>,
        policy: String,
        policy_args: Vec<String>,
        mode: String,
        needs_check: bool,
    },
}

fn parse_ratio(tok: &str) -> Result<(u64, u64)> {
    let (a, b) = tok
        .split_once('/')
        .ok_or_else(|| invalid(format!("malformed dm-cache ratio token '{tok}'")))?;
    let used = a
        .parse::<u64>()
        .map_err(|_| invalid(format!("malformed dm-cache ratio numerator '{a}'")))?;
    let total = b
        .parse::<u64>()
        .map_err(|_| invalid(format!("malformed dm-cache ratio denominator '{b}'")))?;
    Ok((used, total))
}

fn parse_u64(tok: Option<&str>, field: &str) -> Result<u64> {
    let s = tok.ok_or_else(|| invalid(format!("truncated dm-cache status at {field}")))?;
    s.parse::<u64>()
        .map_err(|_| invalid(format!("invalid dm-cache {field} '{s}'")))
}

/// Strictly tokenize a Linux `dmsetup status` line for a `dm-cache` target.
///
/// Rejects truncated, malformed, or trailing-garbage lines and explicitly recognizes
/// the 4-token `0 <len> cache Fail` line emitted in `CM_FAIL` mode.
pub fn parse_dm_cache_status(line: &str) -> Result<DmCacheStatus> {
    let tokens: Vec<&str> = line.split_whitespace().collect();
    if tokens.len() < 4 {
        return Err(invalid(format!("truncated dm-cache status line: '{line}'")));
    }
    let start = parse_u64(tokens.first().copied(), "start")?;
    let length = parse_u64(tokens.get(1).copied(), "length")?;
    if tokens[2] != "cache" {
        return Err(invalid(format!(
            "unexpected device-mapper target '{}' (expected 'cache')",
            tokens[2]
        )));
    }
    if tokens.len() == 4 && tokens[3].eq_ignore_ascii_case("fail") {
        return Ok(DmCacheStatus::Fail { start, length });
    }
    let mut i = 3usize;
    let next = |idx: &mut usize| -> Option<&str> {
        let v = tokens.get(*idx).copied();
        if v.is_some() {
            *idx += 1;
        }
        v
    };
    let meta_block_size = parse_u64(next(&mut i), "meta_block_size")?;
    let (meta_used, meta_total) = parse_ratio(
        next(&mut i).ok_or_else(|| invalid("truncated dm-cache status at meta_blocks"))?,
    )?;
    let data_block_size = parse_u64(next(&mut i), "data_block_size")?;
    let (cache_used, cache_total) = parse_ratio(
        next(&mut i).ok_or_else(|| invalid("truncated dm-cache status at cache_blocks"))?,
    )?;
    let read_hits = parse_u64(next(&mut i), "read_hits")?;
    let read_misses = parse_u64(next(&mut i), "read_misses")?;
    let write_hits = parse_u64(next(&mut i), "write_hits")?;
    let write_misses = parse_u64(next(&mut i), "write_misses")?;
    let demotions = parse_u64(next(&mut i), "demotions")?;
    let promotions = parse_u64(next(&mut i), "promotions")?;
    let nr_dirty = parse_u64(next(&mut i), "nr_dirty")?;

    let nr_features = parse_u64(next(&mut i), "nr_features")? as usize;
    let feat_end = i
        .checked_add(nr_features)
        .filter(|&end| end <= tokens.len())
        .ok_or_else(|| invalid("truncated dm-cache status inside feature args"))?;
    let features: Vec<String> = tokens[i..feat_end]
        .iter()
        .map(|s| (*s).to_owned())
        .collect();
    i = feat_end;

    let nr_core = parse_u64(next(&mut i), "nr_core_args")? as usize;
    let core_end = i
        .checked_add(nr_core)
        .filter(|&end| end <= tokens.len())
        .ok_or_else(|| invalid("truncated dm-cache status inside core args"))?;
    let core_args: Vec<String> = tokens[i..core_end]
        .iter()
        .map(|s| (*s).to_owned())
        .collect();
    i = core_end;

    let policy = next(&mut i)
        .ok_or_else(|| invalid("truncated dm-cache status at policy name"))?
        .to_owned();
    let nr_pol = parse_u64(next(&mut i), "nr_policy_args")? as usize;
    let pol_end = i
        .checked_add(nr_pol)
        .filter(|&end| end <= tokens.len())
        .ok_or_else(|| invalid("truncated dm-cache status inside policy args"))?;
    let policy_args: Vec<String> = tokens[i..pol_end]
        .iter()
        .map(|s| (*s).to_owned())
        .collect();
    i = pol_end;

    let mode = next(&mut i)
        .ok_or_else(|| invalid("truncated dm-cache status at mode"))?
        .to_owned();
    let check_tok = next(&mut i)
        .ok_or_else(|| invalid("truncated dm-cache status at needs_check flag"))?;
    let needs_check = match check_tok {
        "-" => false,
        "needs_check" => true,
        other => {
            return Err(invalid(format!(
                "unexpected dm-cache check flag '{other}' (expected '-' or 'needs_check')"
            )));
        }
    };
    if i != tokens.len() {
        return Err(invalid(format!(
            "unexpected trailing tokens in dm-cache status: {:?}",
            &tokens[i..]
        )));
    }

    Ok(DmCacheStatus::Active {
        start,
        length,
        meta_block_size,
        meta_used,
        meta_total,
        data_block_size,
        cache_used,
        cache_total,
        read_hits,
        read_misses,
        write_hits,
        write_misses,
        demotions,
        promotions,
        nr_dirty,
        features,
        core_args,
        policy,
        policy_args,
        mode,
        needs_check,
    })
}

impl DmCacheStatus {
    /// Verify the status satisfies Step 3 of the 4-step CleanHandoff barrier:
    /// healthy `rw`, no `Fail`, no `needs_check`, `cleaner` policy active, `metadata2` +
    /// expected cache mode feature present, and `nr_dirty == 0`.
    pub fn verify_clean_handoff_barrier(&self, expected_mode: CacheMode) -> Result<()> {
        match self {
            DmCacheStatus::Fail { .. } => Err(unavailable(
                "dm-cache target is in Fail mode; refusing CleanHandoff and preserving stack",
            )),
            DmCacheStatus::Active {
                nr_dirty,
                features,
                policy,
                mode,
                needs_check,
                ..
            } => {
                require(mode == "rw", &format!("dm-cache mode is '{mode}' (expected 'rw')"))?;
                require(!*needs_check, "dm-cache metadata flagged needs_check; refusing CleanHandoff")?;
                require(
                    policy == "cleaner",
                    &format!("dm-cache policy is '{policy}' (expected 'cleaner' during handoff)"),
                )?;
                require(
                    features.iter().any(|f| f == "metadata2"),
                    "dm-cache missing required metadata2 feature",
                )?;
                let want_feat = match expected_mode {
                    CacheMode::WriteThrough => "writethrough",
                    CacheMode::WriteBack => "writeback",
                };
                require(
                    features.iter().any(|f| f == want_feat),
                    &format!("dm-cache feature mode mismatch (expected '{want_feat}')"),
                )?;
                require(
                    *nr_dirty == 0,
                    &format!("dm-cache still has {nr_dirty} dirty blocks; refusing CleanHandoff"),
                )?;
                Ok(())
            }
        }
    }

    /// Verify an active (non-drain) dm-cache target matches its expected mode (`writethrough`
    /// or `writeback`) and healthy `rw` state before opening writers.
    pub fn verify_active_mode(&self, expected_mode: CacheMode) -> Result<()> {
        match self {
            DmCacheStatus::Fail { .. } => Err(unavailable("dm-cache target is in Fail mode")),
            DmCacheStatus::Active {
                features,
                mode,
                needs_check,
                ..
            } => {
                require(mode == "rw", &format!("dm-cache mode is '{mode}' (expected 'rw')"))?;
                require(!*needs_check, "dm-cache metadata flagged needs_check")?;
                let want_feat = match expected_mode {
                    CacheMode::WriteThrough => "writethrough",
                    CacheMode::WriteBack => "writeback",
                };
                require(
                    features.iter().any(|f| f == want_feat),
                    &format!("dm-cache active mode mismatch (expected '{want_feat}')"),
                )?;
                Ok(())
            }
        }
    }
}

/// Four distinct teardown / stop authorization paths (Revision 3 §3, Recheck2 §1).
/// Permission to stop NEVER grants permission to reclaim media LVs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TeardownPath {
    /// Path A: Exclusive quiesce + clean unmount + stop while retaining `Attached` ownership.
    PreservingStop {
        exclusive_unmounted: bool,
        zero_holders: bool,
    },
    /// Path B: Committed 4-step WriteBack CleanHandoff (removes suspended target directly — NEVER resumes!).
    CommittedWriteBackHandoff {
        handoff_generation: u64,
        target_suspended_or_removed: bool,
        zero_holders: bool,
    },
    /// Path C: Journaled WriteThrough bypass after failed WT SSD (no cleaner required).
    JournaledWriteThroughBypass {
        target_removed: bool,
        zero_holders: bool,
        generation_invalidated: bool,
        origin_verified: bool,
    },
    /// Path D: Member replacement while cache remains `Attached`.
    ReplacementWhileAttached {
        degraded_owner_journaled: bool,
        new_member_zero_proven: bool,
        member_not_in_live_array: bool,
    },
}

/// Result of `authorize_cache_teardown`: explicitly separates stopping the live kernel
/// stack from abandoning ownership and from reclaiming media LVs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TeardownAuthorization {
    pub allow_kernel_stop: bool,
    pub resume_before_remove_forbidden: bool,
    pub media_reclaim_permitted: bool,
}

/// Central authorization validator for all Stage D dm-cache stop/teardown paths (Revision 3 §3).
pub fn authorize_cache_teardown(
    record: &CacheAttachmentRecord,
    path: &TeardownPath,
) -> Result<TeardownAuthorization> {
    match path {
        TeardownPath::PreservingStop {
            exclusive_unmounted,
            zero_holders,
        } => {
            require(
                matches!(
                    record.ownership,
                    CacheOwnership::Attached { .. } | CacheOwnership::Draining { .. }
                ),
                "Path A preserving stop applies only to Attached or Draining cache ownership",
            )?;
            require(*exclusive_unmounted, "Path A preserving stop requires exclusive clean unmount")?;
            require(*zero_holders, "Path A preserving stop requires zero upper holders")?;
            Ok(TeardownAuthorization {
                allow_kernel_stop: true,
                resume_before_remove_forbidden: false,
                media_reclaim_permitted: false,
            })
        }
        TeardownPath::CommittedWriteBackHandoff {
            handoff_generation,
            target_suspended_or_removed,
            zero_holders,
        } => {
            match &record.ownership {
                CacheOwnership::CleanHandoff {
                    attachment_generation,
                    ..
                } => {
                    require(
                        *attachment_generation == record.attachment_generation
                            && *handoff_generation == record.attachment_generation,
                        "Path B CleanHandoff generation mismatch",
                    )?;
                }
                other => {
                    return Err(unavailable(format!(
                        "Path B teardown requires committed CleanHandoff (current ownership: {other:?})"
                    )));
                }
            }
            require(
                *target_suspended_or_removed,
                "Path B requires target suspended or already removed — NEVER resume before remove",
            )?;
            require(*zero_holders, "Path B teardown requires zero upper holders")?;
            Ok(TeardownAuthorization {
                allow_kernel_stop: true,
                resume_before_remove_forbidden: true,
                // Reclaim is ALWAYS a separate journaled job after target absence & zero-alias proof.
                media_reclaim_permitted: false,
            })
        }
        TeardownPath::JournaledWriteThroughBypass {
            target_removed,
            zero_holders,
            generation_invalidated,
            origin_verified,
        } => {
            let wt_only = match &record.ownership {
                CacheOwnership::Attached {
                    attachment_generation,
                    mode: CacheMode::WriteThrough,
                    exclusively_writethrough: true,
                } => *attachment_generation == record.attachment_generation,
                CacheOwnership::Bypassed {
                    attachment_generation,
                    ..
                } => *attachment_generation == record.attachment_generation,
                _ => false,
            };
            require(
                wt_only && record.mode == CacheMode::WriteThrough,
                "Path C WriteThrough bypass requires durable proof of exclusively writethrough history",
            )?;
            require(
                *target_removed && *zero_holders,
                "Path C bypass requires old dm-cache target removed with zero holders/residual I/O",
            )?;
            require(
                *generation_invalidated,
                "Path C bypass requires attachment generation invalidated in durable records",
            )?;
            require(
                *origin_verified,
                "Path C bypass requires normal origin health verification before mounting bare origin",
            )?;
            Ok(TeardownAuthorization {
                allow_kernel_stop: true,
                resume_before_remove_forbidden: true,
                media_reclaim_permitted: false,
            })
        }
        TeardownPath::ReplacementWhileAttached {
            degraded_owner_journaled,
            new_member_zero_proven,
            member_not_in_live_array,
        } => {
            require(
                matches!(record.ownership, CacheOwnership::Attached { .. }),
                "Path D replacement applies only while cache ownership is Attached",
            )?;
            require(
                *degraded_owner_journaled,
                "Path D replacement requires degraded owner journaled before mutation",
            )?;
            require(
                *new_member_zero_proven,
                "Path D replacement requires full O_DIRECT zero-proof of replacement member",
            )?;
            require(
                *member_not_in_live_array,
                "Path D refuses to remove/reclaim a member still joined to a live md array",
            )?;
            Ok(TeardownAuthorization {
                allow_kernel_stop: false,
                resume_before_remove_forbidden: false,
                media_reclaim_permitted: false,
            })
        }
    }
}

/// Boot / restart reconciliation action for a home with a persisted `CacheAttachmentRecord`.
/// Implements Recheck2 Questions (a), (b), and (c) strictly.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CacheBootAction {
    /// Normal reconstruction through the intact dm-cache stack (P-12 check first if mirrored).
    ReconstructThroughCache,
    /// Roll forward exclusively to origin after CleanHandoff / Bypass.
    /// If `remove_surviving_suspended_target` is true, remove it directly WITHOUT calling `dmsetup resume`!
    RollForwardOrigin {
        remove_surviving_suspended_target: bool,
    },
    /// Fence ALL normal `rw` and `ro` access and preserve originals (e.g., both SSDs missing
    /// while WriteBack Attached/Draining, or Finish not durable before writable use, or conflict).
    FenceAndPreserve { reason: String },
    /// Eligible for Path C WriteThrough bypass once target removal + origin check succeed.
    EligibleForWriteThroughBypass,
}

/// Determine the exact boot/restart recovery action for a cached home AFTER record
/// reconciliation (head, decisions, slots, enrolment, fences) and BEFORE any fs replay.
pub fn reconcile_cache_on_boot(
    record: &CacheAttachmentRecord,
    cache_ssds_present: usize,
    live_kernel_target_present: bool,
    record_conflict_unresolved: bool,
) -> CacheBootAction {
    if record_conflict_unresolved {
        return CacheBootAction::FenceAndPreserve {
            reason: "unresolved record conflict blocks filesystem replay on originals".into(),
        };
    }
    match &record.ownership {
        CacheOwnership::CleanHandoff { .. } | CacheOwnership::Bypassed { .. } => {
            CacheBootAction::RollForwardOrigin {
                remove_surviving_suspended_target: live_kernel_target_present,
            }
        }
        CacheOwnership::Attached {
            mode: CacheMode::WriteThrough,
            exclusively_writethrough: true,
            ..
        } if record.mode == CacheMode::WriteThrough => {
            if !record.finish_durable {
                return CacheBootAction::FenceAndPreserve {
                    reason: "cache attachment Finish not durable on all required members".into(),
                };
            }
            if cache_ssds_present == 0 {
                CacheBootAction::EligibleForWriteThroughBypass
            } else {
                CacheBootAction::ReconstructThroughCache
            }
        }
        CacheOwnership::Attached { .. } | CacheOwnership::Draining { .. } => {
            if !record.finish_durable {
                return CacheBootAction::FenceAndPreserve {
                    reason: "cache attachment Finish not durable on all required members".into(),
                };
            }
            if cache_ssds_present == 0 {
                return CacheBootAction::FenceAndPreserve {
                    reason: "cache-dependent WriteBack home with both SSDs missing — unknown dirty state; bare origin access fenced".into(),
                };
            }
            CacheBootAction::ReconstructThroughCache
        }
    }
}

/// Build the exact `dmsetup create` / `dmsetup reload` table line for a Stage D dm-cache target.
#[allow(clippy::too_many_arguments)]
pub fn build_dm_cache_table(
    origin_sectors: u64,
    meta_dev: &str,
    data_dev: &str,
    origin_dev: &str,
    block_size_bytes: u32,
    mode: CacheMode,
    policy: &str,
    recovery_reconstruct: bool,
) -> Result<String> {
    require(origin_sectors > 0, "dm-cache origin_sectors must be non-zero")?;
    if mode == CacheMode::WriteBack
        && !writeback_cache_enabled()
        && policy != "cleaner"
        && !recovery_reconstruct
    {
        return Err(invalid(
            "WriteBack dm-cache creation is gated off until bare-metal AC power-loss qualification passes",
        ));
    }
    require(
        block_size_bytes.is_multiple_of(512),
        "dm-cache block size must be a multiple of 512 bytes",
    )?;
    let bs_sectors = block_size_bytes / 512;
    require(
        (128..=1024).contains(&bs_sectors) && bs_sectors.is_multiple_of(64),
        "dm-cache block size must be a 32 KiB multiple between 64 KiB and 512 KiB",
    )?;
    require(
        policy == "smq" || policy == "cleaner",
        &format!("unsupported dm-cache policy '{policy}'"),
    )?;
    let mode_feat = match mode {
        CacheMode::WriteThrough => "writethrough",
        CacheMode::WriteBack => "writeback",
    };
    Ok(format!(
        "0 {origin_sectors} cache {meta_dev} {data_dev} {origin_dev} {bs_sectors} 2 metadata2 {mode_feat} {policy} 0"
    ))
}

/// Build `mdadm --create` arguments for a Stage C FastMirror set (creation only — `--assume-clean`
/// is permitted ONLY after equal exported data ranges and full O_DIRECT zero-proof on both sides).
pub fn build_fast_mirror_create_args(
    md_dev: &str,
    ssd_integrity_dev: &str,
    hdd_integrity_dev: &str,
    ssd_exported_sectors: u64,
    hdd_exported_sectors: u64,
    zero_proven: bool,
) -> Result<Vec<String>> {
    require(zero_proven, "FastMirror creation requires full O_DIRECT zero-proof on both sides")?;
    require(
        ssd_exported_sectors > 0 && ssd_exported_sectors == hdd_exported_sectors,
        &format!(
            "FastMirror sides must have equal exported data ranges (ssd={ssd_exported_sectors}, hdd={hdd_exported_sectors})"
        ),
    )?;
    Ok(vec![
        "--create".into(),
        md_dev.into(),
        "--run".into(),
        "--metadata=1.2".into(),
        "--level=1".into(),
        "--raid-devices=2".into(),
        "--bitmap=internal".into(),
        "--assume-clean".into(),
        ssd_integrity_dev.into(),
        "--write-mostly".into(),
        hdd_integrity_dev.into(),
    ])
}

/// Build `mdadm --manage --add` arguments for a Stage C FastMirror replacement rebuild.
/// NEVER uses `--assume-clean` (Revision 3 §2).
pub fn build_fast_mirror_replace_args(
    md_dev: &str,
    replacement_integrity_dev: &str,
    is_hdd_side: bool,
    zero_proven: bool,
) -> Result<Vec<String>> {
    require(
        zero_proven,
        "FastMirror replacement requires full O_DIRECT zero-proof before adding to array",
    )?;
    let mut args = vec!["--manage".into(), md_dev.into(), "--add".into()];
    if is_hdd_side {
        args.push("--write-mostly".into());
    }
    args.push(replacement_integrity_dev.into());
    Ok(args)
}

/// Check that a device-mapper node has zero upper holders in `/sys/block/<dm>/holders`.
pub fn verify_zero_holders(dm_sys_name: &str) -> Result<()> {
    let holders_dir = Path::new("/sys/block").join(dm_sys_name).join("holders");
    let mut entries = std::fs::read_dir(&holders_dir).map_err(unavailable)?;
    if entries.next().is_some() {
        return Err(unavailable(format!(
            "device '{dm_sys_name}' still has active upper holders; refusing teardown"
        )));
    }
    Ok(())
}

/// Default block size helper re-exported for callers.
pub fn default_cache_block_size_bytes(policy: &CachePolicy) -> u32 {
    policy.block_size_bytes.unwrap_or(DEFAULT_CACHE_BLOCK_BYTES)
}

/// Read back the entire opened dm-integrity device via O_DIRECT in 4 MiB aligned chunks
/// and verify every byte is zero (never trusting `integritysetup format` exit code alone).
fn verify_zero_readback_o_direct(dev: &str) -> Result<u64> {
    use std::fs::OpenOptions;
    use std::io::Read;
    use std::os::unix::fs::OpenOptionsExt;

    let sectors: u64 = super::linux::command("blockdev", &["--getsz", dev])?
        .trim()
        .parse()
        .map_err(|_| invalid(format!("unreadable sector count on {dev}")))?;
    require(sectors > 0, &format!("zero-sized integrity device {dev}"))?;
    let total_bytes = sectors.saturating_mul(512);
    let mut f = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECT)
        .open(dev)
        .map_err(unavailable)?;
    // 4 KiB-aligned 1 MiB buffer via Vec<u64> over-allocation or page-aligned slice.
    let chunk_len = 1024 * 1024usize;
    let mut backing = vec![0u8; chunk_len + 4096];
    let align_off = {
        let ptr = backing.as_ptr() as usize;
        (4096 - (ptr % 4096)) % 4096
    };
    let buf = &mut backing[align_off..align_off + chunk_len];
    let mut pos: u64 = 0;
    while pos < total_bytes {
        let want = ((total_bytes - pos) as usize).min(chunk_len);
        let n = f.read(&mut buf[..want]).map_err(unavailable)?;
        require(n > 0, &format!("unexpected EOF during O_DIRECT zero-proof on {dev}"))?;
        require(
            buf[..n].iter().all(|&b| b == 0),
            &format!("non-zero byte detected during O_DIRECT zero-proof on {dev} at offset {pos}"),
        )?;
        pos = pos.saturating_add(n as u64);
    }
    Ok(sectors)
}

fn fast_mirror_side_md_path(pool: &str, home_id: &str, side: &str) -> String {
    let p8 = &pool[..pool.len().min(8)];
    let h8 = &home_id[..home_id.len().min(8)];
    format!("/dev/md/ezfm-{p8}-{h8}-{side}0")
}

/// Output of `provision_fast_mirror_home` needed to commit canonical `FastMirrorRecord` + `Folder`.
pub struct ProvisionedFastMirror {
    pub record: FastMirrorRecord,
    pub subvolume_id: u64,
    pub subvolume_uuid: String,
    pub mount_dir: String,
}

/// Provision a Stage C FastMirror home on real Linux devices:
/// 1. Allocate job-tagged linear LVs on each SSD and HDD member via `linux::mutate_pv`.
/// 2. Optionally stripe multi-disk sides via `md` RAID0 (preserving one-VG-per-disk).
/// 3. Format & open journaled `dm-integrity` on both sides, flush, and O_DIRECT zero-prove.
/// 4. Verify equal exported sector ranges, create `md` RAID1 (`--bitmap=internal`,
///    `--write-mostly` on HDD side, `write_behind == 0`).
/// 5. `mkfs.btrfs -d single -m dup`, mount privately, create folder subvolume, and sync.
pub fn provision_fast_mirror_home(
    pool: &str,
    job: &FastMirrorCreateJob,
    members: &[super::Member],
) -> Result<ProvisionedFastMirror> {
    require(
        !job.ssd_side.is_empty() && !job.hdd_side.is_empty(),
        "FastMirror requires non-empty SSD and HDD sides",
    )?;
    let lv_name = fast_mirror_lv_name(&job.home_id);
    let ssd_leg_bytes = job.side_bytes.div_ceil(job.ssd_side.len() as u64);
    let hdd_leg_bytes = job.side_bytes.div_ceil(job.hdd_side.len() as u64);
    let align = super::placement::EXTENT;
    let ssd_leg_bytes = ssd_leg_bytes.div_ceil(align) * align;
    let hdd_leg_bytes = hdd_leg_bytes.div_ceil(align) * align;

    let mut ssd_lvs = Vec::with_capacity(job.ssd_side.len());
    for g in &job.ssd_side {
        let m = members
            .iter()
            .find(|m| &m.records_guid == g)
            .ok_or_else(|| invalid(format!("unknown FastMirror SSD member {g}")))?;
        let vg_name = super::provision::vg(pool, m);
        let size_arg = format!("{ssd_leg_bytes}B");
        super::linux::mutate_pv(
            m,
            "lvcreate",
            &[
                "-y",
                "-W",
                "y",
                "-Z",
                "y",
                "--addtag",
                "enz_lv",
                "--addtag",
                &job.lv_tag,
                "-n",
                &lv_name,
                "-L",
                &size_arg,
                &vg_name,
            ],
        )?;
        ssd_lvs.push(format!("/dev/{vg_name}/{lv_name}"));
    }

    let mut hdd_lvs = Vec::with_capacity(job.hdd_side.len());
    for g in &job.hdd_side {
        let m = members
            .iter()
            .find(|m| &m.records_guid == g)
            .ok_or_else(|| invalid(format!("unknown FastMirror HDD member {g}")))?;
        let vg_name = super::provision::vg(pool, m);
        let size_arg = format!("{hdd_leg_bytes}B");
        super::linux::mutate_pv(
            m,
            "lvcreate",
            &[
                "-y",
                "-W",
                "y",
                "-Z",
                "y",
                "--addtag",
                "enz_lv",
                "--addtag",
                &job.lv_tag,
                "-n",
                &lv_name,
                "-L",
                &size_arg,
                &vg_name,
            ],
        )?;
        hdd_lvs.push(format!("/dev/{vg_name}/{lv_name}"));
    }

    // Build backing block device per side (single LV or md RAID0 over >=2 LVs)
    let ssd_backing = if ssd_lvs.len() == 1 {
        ssd_lvs[0].clone()
    } else {
        let r0 = fast_mirror_side_md_path(pool, &job.home_id, "s");
        let n_str = ssd_lvs.len().to_string();
        let mut args = vec![
            "--create".into(),
            r0.clone(),
            "--run".into(),
            "--metadata=1.2".into(),
            "--level=0".into(),
            format!("--raid-devices={n_str}"),
            "--chunk=128".into(),
        ];
        args.extend(ssd_lvs.iter().cloned());
        let refs: Vec<&str> = args.iter().map(String::as_str).collect();
        super::linux::command("mdadm", &refs)?;
        r0
    };
    let hdd_backing = if hdd_lvs.len() == 1 {
        hdd_lvs[0].clone()
    } else {
        let r0 = fast_mirror_side_md_path(pool, &job.home_id, "h");
        let n_str = hdd_lvs.len().to_string();
        let mut args = vec![
            "--create".into(),
            r0.clone(),
            "--run".into(),
            "--metadata=1.2".into(),
            "--level=0".into(),
            format!("--raid-devices={n_str}"),
            "--chunk=128".into(),
        ];
        args.extend(hdd_lvs.iter().cloned());
        let refs: Vec<&str> = args.iter().map(String::as_str).collect();
        super::linux::command("mdadm", &refs)?;
        r0
    };

    // Format & open journaled dm-integrity on both sides + O_DIRECT full zero-proof
    let j_bytes = (u64::from(job.journal_mib) << 20).to_string();
    let ssd_int = fast_mirror_integrity_name(pool, &job.home_id, "ssd");
    let hdd_int = fast_mirror_integrity_name(pool, &job.home_id, "hdd");
    for (backing, name) in [(&ssd_backing, &ssd_int), (&hdd_backing, &hdd_int)] {
        super::linux::command(
            "integritysetup",
            &[
                "format",
                "--batch-mode",
                "--integrity",
                "crc32c",
                "--sector-size",
                "4096",
                "--journal-size",
                &j_bytes,
                backing,
            ],
        )?;
        super::linux::command("blockdev", &["--flushbufs", backing])?;
        super::linux::command(
            "integritysetup",
            &["open", "--buffer-sectors", "128", backing, name],
        )?;
    }

    let ssd_map = format!("/dev/mapper/{ssd_int}");
    let hdd_map = format!("/dev/mapper/{hdd_int}");
    let ssd_sectors = verify_zero_readback_o_direct(&ssd_map)?;
    let hdd_sectors = verify_zero_readback_o_direct(&hdd_map)?;

    // Create md RAID1 with --write-mostly on HDD side, --bitmap=internal, write_behind=0
    let md_path = fast_mirror_md_path(pool, &job.home_id);
    let md_args = build_fast_mirror_create_args(
        &md_path,
        &ssd_map,
        &hdd_map,
        ssd_sectors,
        hdd_sectors,
        true,
    )?;
    let md_refs: Vec<&str> = md_args.iter().map(String::as_str).collect();
    super::linux::command("mdadm", &md_refs)?;

    // Verify runtime write_behind == 0 and capture md UUID
    let real_md = std::fs::canonicalize(&md_path).map_err(unavailable)?;
    let md_kname = real_md
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| unavailable("unreadable FastMirror md device name"))?;
    let wb = std::fs::read_to_string(format!("/sys/block/{md_kname}/md/bitmap/backlog"))
        .map_err(unavailable)?;
    require(
        wb.trim() == "0",
        &format!("FastMirror write_behind backlog must be 0 (got '{}')", wb.trim()),
    )?;
    let detail = super::linux::command("mdadm", &["--detail", "--export", &md_path])?;
    let md_uuid = detail
        .lines()
        .find_map(|l| l.strip_prefix("MD_UUID="))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| unavailable("missing MD_UUID on FastMirror array"))?
        .to_owned();

    // Create btrfs (-d single -m dup), mount privately, create folder subvolume
    super::linux::command("mkfs.btrfs", &["-q", "-d", "single", "-m", "dup", &md_path])?;
    let fs_uuid = super::linux::command("blkid", &["-s", "UUID", "-o", "value", &md_path])?
        .trim()
        .to_owned();
    require(
        super::records::guid(&fs_uuid),
        &format!("invalid FastMirror btrfs UUID '{fs_uuid}'"),
    )?;
    let mount_dir = fast_mirror_mount_path(pool, &job.home_id);
    std::fs::create_dir_all(&mount_dir).map_err(unavailable)?;
    super::linux::command(
        "mount",
        &["-t", "btrfs", "-o", "nodev,nosuid,noexec", &md_path, &mount_dir],
    )?;
    let subvol_path = format!("{mount_dir}/f{}", job.folder_id);
    super::linux::command("btrfs", &["subvolume", "create", &subvol_path])?;
    super::linux::command("btrfs", &["filesystem", "sync", &mount_dir])?;
    let (subvolume_id, subvolume_uuid) = super::folders::identity(&subvol_path)?
        .ok_or_else(|| invalid("unreadable FastMirror folder subvolume"))?;

    Ok(ProvisionedFastMirror {
        record: FastMirrorRecord {
            home_id: job.home_id.clone(),
            ssd_side: job.ssd_side.iter().cloned().collect(),
            hdd_side: job.hdd_side.iter().cloned().collect(),
            md_uuid,
            fs_uuid,
            exported_sectors: ssd_sectors,
            degraded_writer_epoch: false,
        },
        subvolume_id,
        subvolume_uuid,
        mount_dir,
    })
}

/// Runtime health & degradation status for a FastMirror home surfaced in `inventory()`.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct FastMirrorRuntimeStatus {
    pub home_id: String,
    pub fs_uuid: String,
    pub md_uuid: String,
    pub mounted: bool,
    pub writable: bool,
    pub degraded: bool,
    pub failures_tolerated: u8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub missing_side: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_action: Option<String>,
}

/// Probe the live runtime health of a FastMirror home (mount, md degraded state, missing side).
pub fn probe_fast_mirror_status(
    pool: &str,
    fm: &FastMirrorRecord,
    members: &[super::Member],
) -> FastMirrorRuntimeStatus {
    let mount_dir = fast_mirror_mount_path(pool, &fm.home_id);
    let mounted_rw = super::linux::mounted_rw_timeout(
        &mount_dir,
        &fm.fs_uuid,
        std::time::Duration::from_secs(2),
    )
    .unwrap_or(false);
    let mounted_any = mounted_rw || super::linux::mounted(&mount_dir, &fm.fs_uuid, 2).unwrap_or(false);
    let lv_name = fast_mirror_lv_name(&fm.home_id);
    let side_present = |guids: &BTreeSet<String>| {
        guids.iter().all(|g| {
            members.iter().find(|m| &m.records_guid == g).is_some_and(|m| {
                Path::new(&format!("/dev/{}/{lv_name}", super::provision::vg(pool, m)))
                    .try_exists()
                    .unwrap_or(false)
            })
        })
    };
    let ssd_ok = side_present(&fm.ssd_side);
    let hdd_ok = side_present(&fm.hdd_side);
    let md_path = fast_mirror_md_path(pool, &fm.home_id);
    let md_degraded = std::fs::canonicalize(&md_path)
        .ok()
        .and_then(|p| p.file_name().map(|s| s.to_string_lossy().into_owned()))
        .and_then(|k| std::fs::read_to_string(format!("/sys/block/{k}/md/degraded")).ok())
        .map(|s| s.trim() != "0")
        .unwrap_or(!ssd_ok || !hdd_ok);
    let degraded = md_degraded || !ssd_ok || !hdd_ok;
    let missing_side = if !ssd_ok && hdd_ok {
        Some("ssd".into())
    } else if ssd_ok && !hdd_ok {
        Some("hdd".into())
    } else if !ssd_ok && !hdd_ok {
        Some("both".into())
    } else if md_degraded {
        Some("unknown".into())
    } else {
        None
    };
    let failures_tolerated = if mounted_any && !degraded { 1 } else { 0 };
    let (warning, next_action) = if !mounted_any {
        (
            Some("Fast mirror is offline (0 failures tolerated). Reconnect a surviving disk or inspect before mounting.".into()),
            Some("inspect".into()),
        )
    } else if degraded {
        let side_label = match missing_side.as_deref() {
            Some("ssd") => "SSD",
            Some("hdd") => "HDD",
            _ => "missing",
        };
        (
            Some(format!(
                "Fast mirror is degraded (0 failures tolerated): the {side_label} side is missing. Files remain readable and writable, but losing the remaining side will lose this folder. Replace the {side_label} side."
            )),
            Some("replace-side".into()),
        )
    } else {
        (None, None)
    };
    FastMirrorRuntimeStatus {
        home_id: fm.home_id.clone(),
        fs_uuid: fm.fs_uuid.clone(),
        md_uuid: fm.md_uuid.clone(),
        mounted: mounted_any,
        writable: mounted_rw,
        degraded,
        failures_tolerated,
        missing_side,
        warning,
        next_action,
    }
}

/// Durable intent job persisted to `pools/{pool}/fast-mirror-replace-job` BEFORE allocating
/// replacement LVs for a degraded FastMirror side.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FastMirrorReplaceJob {
    pub pool: String,
    pub home_id: String,
    /// "ssd" or "hdd"
    pub side: String,
    pub replacement_members: Vec<String>,
    pub side_bytes: u64,
    pub journal_mib: u32,
    pub lv_tag: String,
    #[serde(default)]
    pub decided: bool,
}

/// Assemble and mount a committed Stage C FastMirror home during pool activation/boot.
/// Supports both full-width (healthy) AND single-side (degraded, readable & writable)
/// assembly so a single SSD or HDD failure preserves folder availability across restarts.
/// Returns `Ok(true)` if assembled degraded, `Ok(false)` if healthy.
pub fn assemble_fast_mirror_home(
    pool: &str,
    fm: &FastMirrorRecord,
    members: &[super::Member],
) -> Result<bool> {
    let mount_dir = fast_mirror_mount_path(pool, &fm.home_id);
    if super::linux::mounted_rw_timeout(
        &mount_dir,
        &fm.fs_uuid,
        std::time::Duration::from_secs(3),
    )
    .unwrap_or(false)
    {
        let st = probe_fast_mirror_status(pool, fm, members);
        return Ok(st.degraded);
    }
    let lv_name = fast_mirror_lv_name(&fm.home_id);
    let try_side = |side_guids: &BTreeSet<String>, side_tag: &str| -> Option<String> {
        let mut lvs = Vec::new();
        for g in side_guids {
            if let Some(m) = members.iter().find(|m| &m.records_guid == g) {
                let path = format!("/dev/{}/{lv_name}", super::provision::vg(pool, m));
                if Path::new(&path).try_exists().unwrap_or(false) {
                    lvs.push(path);
                }
            }
        }
        if lvs.len() != side_guids.len() || lvs.is_empty() {
            return None;
        }
        if lvs.len() == 1 {
            Some(lvs.remove(0))
        } else {
            let r0 = fast_mirror_side_md_path(pool, &fm.home_id, side_tag);
            if !Path::new(&r0).try_exists().unwrap_or(false) {
                let mut args = vec!["--assemble".into(), "--run".into(), r0.clone()];
                args.extend(lvs);
                let refs: Vec<&str> = args.iter().map(String::as_str).collect();
                super::linux::command("mdadm", &refs).ok()?;
            }
            Some(r0)
        }
    };
    let ssd_backing = try_side(&fm.ssd_side, "s");
    let hdd_backing = try_side(&fm.hdd_side, "h");
    require(
        ssd_backing.is_some() || hdd_backing.is_some(),
        "both FastMirror sides are missing; keeping offline",
    )?;
    let mut assembled_maps = Vec::new();
    let ssd_int = fast_mirror_integrity_name(pool, &fm.home_id, "ssd");
    let hdd_int = fast_mirror_integrity_name(pool, &fm.home_id, "hdd");
    for (backing_opt, name) in [(&ssd_backing, &ssd_int), (&hdd_backing, &hdd_int)] {
        if let Some(backing) = backing_opt {
            let map = format!("/dev/mapper/{name}");
            if !Path::new(&map).try_exists().unwrap_or(false) {
                super::linux::command(
                    "integritysetup",
                    &["open", "--buffer-sectors", "128", backing, name],
                )?;
            }
            assembled_maps.push(map);
        }
    }
    let degraded = assembled_maps.len() < 2;
    let md_path = fast_mirror_md_path(pool, &fm.home_id);
    if !Path::new(&md_path).try_exists().unwrap_or(false) {
        let mut args = vec![
            "--assemble".into(),
            "--run".into(),
            format!("--uuid={}", fm.md_uuid),
            md_path.clone(),
        ];
        args.extend(assembled_maps.iter().cloned());
        let refs: Vec<&str> = args.iter().map(String::as_str).collect();
        super::linux::command("mdadm", &refs)?;
    }
    let real_md = std::fs::canonicalize(&md_path).map_err(unavailable)?;
    let md_kname = real_md
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| unavailable("unreadable FastMirror md device name"))?;
    let wb = std::fs::read_to_string(format!("/sys/block/{md_kname}/md/bitmap/backlog"))
        .map_err(unavailable)?;
    require(
        wb.trim() == "0",
        &format!("FastMirror write_behind backlog must be 0 on boot (got '{}')", wb.trim()),
    )?;
    std::fs::create_dir_all(&mount_dir).map_err(unavailable)?;
    super::linux::command(
        "mount",
        &["-t", "btrfs", "-o", "nodev,nosuid,noexec", &md_path, &mount_dir],
    )?;
    Ok(degraded)
}

/// Replace a missing/failed SSD or HDD side of a degraded FastMirror home:
/// 1. Allocate `enz_lv` + job-tagged LV(s) on `replacement_members` via `mutate_pv`.
/// 2. Optional `md` RAID0 if multi-disk; `integritysetup format` + flush + `open` + O_DIRECT zero-proof.
/// 3. Add as a NEW member via `build_fast_mirror_replace_args` (NEVER `--assume-clean`,
///    with `--write-mostly` when replacing the HDD side).
/// 4. Wait for full `md` rebuild (`degraded == 0` && `sync_action == "idle"`), verify
///    `write_behind == 0`, and `btrfs filesystem sync`.
pub fn replace_fast_mirror_side(
    pool: &str,
    fm: &FastMirrorRecord,
    job: &FastMirrorReplaceJob,
    members: &[super::Member],
) -> Result<()> {
    require(
        job.side == "ssd" || job.side == "hdd",
        "FastMirror replacement side must be 'ssd' or 'hdd'",
    )?;
    require(
        !job.replacement_members.is_empty(),
        "FastMirror replacement requires at least 1 replacement disk",
    )?;
    let md_path = fast_mirror_md_path(pool, &fm.home_id);
    require(
        Path::new(&md_path).try_exists().unwrap_or(false),
        "FastMirror md array must be assembled degraded before side replacement",
    )?;
    let lv_name = fast_mirror_lv_name(&fm.home_id);
    let align = super::placement::EXTENT;
    let leg_bytes = job
        .side_bytes
        .div_ceil(job.replacement_members.len() as u64)
        .div_ceil(align)
        * align;
    let mut new_lvs = Vec::with_capacity(job.replacement_members.len());
    for g in &job.replacement_members {
        let m = members
            .iter()
            .find(|m| &m.records_guid == g)
            .ok_or_else(|| invalid(format!("unknown FastMirror replacement member {g}")))?;
        let vg_name = super::provision::vg(pool, m);
        let size_arg = format!("{leg_bytes}B");
        super::linux::mutate_pv(
            m,
            "lvcreate",
            &[
                "-y",
                "-W",
                "y",
                "-Z",
                "y",
                "--addtag",
                "enz_lv",
                "--addtag",
                &job.lv_tag,
                "-n",
                &lv_name,
                "-L",
                &size_arg,
                &vg_name,
            ],
        )?;
        new_lvs.push(format!("/dev/{vg_name}/{lv_name}"));
    }

    let side_tag = if job.side == "ssd" { "s" } else { "h" };
    let backing = if new_lvs.len() == 1 {
        new_lvs[0].clone()
    } else {
        let r0 = fast_mirror_side_md_path(pool, &fm.home_id, side_tag);
        let _ = super::linux::command("mdadm", &["--stop", &r0]);
        let n_str = new_lvs.len().to_string();
        let mut args = vec![
            "--create".into(),
            r0.clone(),
            "--run".into(),
            "--metadata=1.2".into(),
            "--level=0".into(),
            format!("--raid-devices={n_str}"),
            "--chunk=128".into(),
        ];
        args.extend(new_lvs.iter().cloned());
        let refs: Vec<&str> = args.iter().map(String::as_str).collect();
        super::linux::command("mdadm", &refs)?;
        r0
    };

    let int_name = fast_mirror_integrity_name(pool, &fm.home_id, &job.side);
    let _ = super::linux::command("integritysetup", &["close", &int_name]);
    let j_bytes = (u64::from(job.journal_mib) << 20).to_string();
    super::linux::command(
        "integritysetup",
        &[
            "format",
            "--batch-mode",
            "--integrity",
            "crc32c",
            "--sector-size",
            "4096",
            "--journal-size",
            &j_bytes,
            &backing,
        ],
    )?;
    super::linux::command("blockdev", &["--flushbufs", &backing])?;
    super::linux::command(
        "integritysetup",
        &["open", "--buffer-sectors", "128", &backing, &int_name],
    )?;
    let map = format!("/dev/mapper/{int_name}");
    let _sectors = verify_zero_readback_o_direct(&map)?;

    // Add as NEW member (NEVER --assume-clean!) and wait for full rebuild
    let add_args = build_fast_mirror_replace_args(&md_path, &map, job.side == "hdd", true)?;
    let add_refs: Vec<&str> = add_args.iter().map(String::as_str).collect();
    super::linux::command("mdadm", &add_refs)?;

    let real_md = std::fs::canonicalize(&md_path).map_err(unavailable)?;
    let md_kname = real_md
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| unavailable("unreadable FastMirror md device name"))?;
    let mut rebuilt = false;
    for _ in 0..600 {
        let deg = std::fs::read_to_string(format!("/sys/block/{md_kname}/md/degraded"))
            .unwrap_or_default();
        let sa = std::fs::read_to_string(format!("/sys/block/{md_kname}/md/sync_action"))
            .unwrap_or_default();
        if deg.trim() == "0" && sa.trim() == "idle" {
            rebuilt = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(250));
    }
    require(rebuilt, "FastMirror side replacement rebuild did not complete cleanly")?;
    let wb = std::fs::read_to_string(format!("/sys/block/{md_kname}/md/bitmap/backlog"))
        .map_err(unavailable)?;
    require(
        wb.trim() == "0",
        &format!("FastMirror write_behind backlog must be 0 after rebuild (got '{}')", wb.trim()),
    )?;
    let mount_dir = fast_mirror_mount_path(pool, &fm.home_id);
    if super::linux::mounted(&mount_dir, &fm.fs_uuid, 2).unwrap_or(false) {
        super::linux::command("btrfs", &["filesystem", "sync", &mount_dir])?;
    }
    Ok(())
}

/// Guard-backed teardown of an aborted (pre-Decide) FastMirrorReplaceJob.
pub fn teardown_aborted_fast_mirror_replace(
    pool: &str,
    job: &FastMirrorReplaceJob,
    committed_layout: &super::Layout,
) -> Result<()> {
    require(
        !job.decided,
        "refusing to tear down an already-decided FastMirrorReplaceJob",
    )?;
    let int_name = fast_mirror_integrity_name(pool, &job.home_id, &job.side);
    let _ = super::linux::command("integritysetup", &["close", &int_name]);
    let side_tag = if job.side == "ssd" { "s" } else { "h" };
    let r0 = fast_mirror_side_md_path(pool, &job.home_id, side_tag);
    let _ = super::linux::command("mdadm", &["--stop", &r0]);
    let lv_name = fast_mirror_lv_name(&job.home_id);
    let allowed: BTreeSet<String> = job.replacement_members.iter().cloned().collect();
    let mut discovered = Vec::new();
    for m in &committed_layout.members {
        if !allowed.contains(&m.records_guid) {
            continue;
        }
        let vg_name = super::provision::vg(pool, m);
        if let Ok(out) = super::linux::command(
            "lvs",
            &[
                "--noheadings",
                "--separator",
                "|",
                "-o",
                "vg_name,lv_name,lv_uuid,lv_tags",
                &format!("{vg_name}/{lv_name}"),
            ],
        ) {
            for line in out.lines() {
                let parts: Vec<&str> = line.trim().split('|').collect();
                if parts.len() >= 4 {
                    discovered.push(super::guard::DiscoveredLv {
                        vg_name: parts[0].trim().to_owned(),
                        lv_name: parts[1].trim().to_owned(),
                        lv_uuid: parts[2].trim().to_owned(),
                        lv_tags: parts[3]
                            .split(',')
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(str::to_owned)
                            .collect(),
                    });
                }
            }
        }
    }
    let plan = super::guard::validate_lv_removal_batch(
        pool,
        &committed_layout.members,
        &allowed,
        &lv_name,
        Some(&job.lv_tag),
        &std::collections::BTreeMap::new(),
        &discovered,
        Some(committed_layout),
        None,
    )?;
    for item in plan {
        let m = committed_layout
            .members
            .iter()
            .find(|m| m.records_guid == item.disk_guid)
            .ok_or_else(|| invalid("missing member for guarded FastMirror replacement LV removal"))?;
        let target = format!("{}/{}", item.vg_name, item.lv_name);
        super::linux::mutate_pv(m, "lvremove", &["-y", &target])?;
    }
    Ok(())
}

/// Guard-backed teardown of an aborted (pre-Decide) FastMirrorCreateJob:
/// unmounts, stops md RAID1, closes integrity mappings, stops side RAID0s, and removes
/// ONLY job-tagged LVs validated through `guard::validate_lv_removal_batch` + `mutate_pv`.
pub fn teardown_aborted_fast_mirror(
    pool: &str,
    job: &FastMirrorCreateJob,
    committed_layout: &super::Layout,
) -> Result<()> {
    require(
        !job.decided,
        "refusing to tear down an already-decided FastMirrorCreateJob",
    )?;
    let mount_dir = fast_mirror_mount_path(pool, &job.home_id);
    let _ = super::linux::command("umount", &[&mount_dir]);
    let md_path = fast_mirror_md_path(pool, &job.home_id);
    let _ = super::linux::command("mdadm", &["--stop", &md_path]);
    for side in ["ssd", "hdd"] {
        let name = fast_mirror_integrity_name(pool, &job.home_id, side);
        let _ = super::linux::command("integritysetup", &["close", &name]);
    }
    for side_tag in ["s", "h"] {
        let r0 = fast_mirror_side_md_path(pool, &job.home_id, side_tag);
        let _ = super::linux::command("mdadm", &["--stop", &r0]);
    }
    let lv_name = fast_mirror_lv_name(&job.home_id);
    let allowed: BTreeSet<String> = job
        .ssd_side
        .iter()
        .chain(job.hdd_side.iter())
        .cloned()
        .collect();
    let mut discovered = Vec::new();
    for m in &committed_layout.members {
        if !allowed.contains(&m.records_guid) {
            continue;
        }
        let vg_name = super::provision::vg(pool, m);
        if let Ok(out) = super::linux::command(
            "lvs",
            &[
                "--noheadings",
                "--separator",
                "|",
                "-o",
                "vg_name,lv_name,lv_uuid,lv_tags",
                &format!("{vg_name}/{lv_name}"),
            ],
        ) {
            for line in out.lines() {
                let parts: Vec<&str> = line.trim().split('|').collect();
                if parts.len() >= 4 {
                    discovered.push(super::guard::DiscoveredLv {
                        vg_name: parts[0].trim().to_owned(),
                        lv_name: parts[1].trim().to_owned(),
                        lv_uuid: parts[2].trim().to_owned(),
                        lv_tags: parts[3]
                            .split(',')
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(str::to_owned)
                            .collect(),
                    });
                }
            }
        }
    }
    let plan = super::guard::validate_lv_removal_batch(
        pool,
        &committed_layout.members,
        &allowed,
        &lv_name,
        Some(&job.lv_tag),
        &std::collections::BTreeMap::new(),
        &discovered,
        Some(committed_layout),
        None,
    )?;
    for item in plan {
        let m = committed_layout
            .members
            .iter()
            .find(|m| m.records_guid == item.disk_guid)
            .ok_or_else(|| invalid("missing member for guarded FastMirror LV removal"))?;
        let target = format!("{}/{}", item.vg_name, item.lv_name);
        super::linux::mutate_pv(m, "lvremove", &["-y", &target])?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_record(mode: CacheMode, ownership: CacheOwnership) -> CacheAttachmentRecord {
        CacheAttachmentRecord {
            home_id: "00000000-0000-0000-0000-000000000001".into(),
            origin_uuid: "00000000-0000-0000-0000-000000000002".into(),
            origin_sectors: 524_288,
            cache_members: BTreeSet::from([
                "00000000-0000-0000-0000-00000000000a".into(),
                "00000000-0000-0000-0000-00000000000b".into(),
            ]),
            cache_array_uuid: Some("00000000-0000-0000-0000-00000000000c".into()),
            meta_offset_sectors: 0,
            meta_sectors: 32_768,
            data_offset_sectors: 32_768,
            data_sectors: 341_504,
            block_size_sectors: 512,
            metadata_version: 2,
            mode,
            attachment_generation: 7,
            ownership,
            finish_durable: true,
        }
    }

    #[test]
    fn strict_dm_cache_status_parser_handles_fail_parity_and_clean_handoff() {
        // Short 4-token Fail line (CM_FAIL)
        let fail = parse_dm_cache_status("0 524288 cache Fail").unwrap();
        assert_eq!(fail, DmCacheStatus::Fail { start: 0, length: 524_288 });
        assert!(fail.verify_clean_handoff_barrier(CacheMode::WriteBack).is_err());

        // Real Dell Parity+WB status line with kernel-appended no_discard_passdown
        let parity_line = "0 744960 cache 8 10/4096 512 38/667 5 13 0 0 0 0 34 3 metadata2 writeback no_discard_passdown 2 migration_threshold 2048 smq 0 rw -";
        let st = parse_dm_cache_status(parity_line).unwrap();
        match &st {
            DmCacheStatus::Active {
                nr_dirty,
                features,
                policy,
                mode,
                needs_check,
                ..
            } => {
                assert_eq!(*nr_dirty, 34);
                assert_eq!(features, &vec!["metadata2", "writeback", "no_discard_passdown"]);
                assert_eq!(policy, "smq");
                assert_eq!(mode, "rw");
                assert!(!*needs_check);
            }
            _ => panic!("expected Active"),
        }
        assert!(st.verify_active_mode(CacheMode::WriteBack).is_ok());
        assert!(st.verify_active_mode(CacheMode::WriteThrough).is_err());
        assert!(st.verify_clean_handoff_barrier(CacheMode::WriteBack).is_err());

        // Clean cleaner handoff status line
        let clean = parse_dm_cache_status(
            "0 524288 cache 8 10/4096 512 0/667 5 13 0 0 38 0 0 2 metadata2 writeback 2 migration_threshold 2048 cleaner 0 rw -",
        )
        .unwrap();
        assert!(clean.verify_clean_handoff_barrier(CacheMode::WriteBack).is_ok());

        // Reject needs_check, ro, truncated, and trailing garbage
        let nc = parse_dm_cache_status(
            "0 524288 cache 8 10/4096 512 0/667 0 0 0 0 0 0 0 2 metadata2 writeback 2 migration_threshold 2048 cleaner 0 rw needs_check",
        )
        .unwrap();
        assert!(nc.verify_clean_handoff_barrier(CacheMode::WriteBack).is_err());

        let ro = parse_dm_cache_status(
            "0 524288 cache 8 10/4096 512 0/667 0 0 0 0 0 0 0 2 metadata2 writeback 2 migration_threshold 2048 cleaner 0 ro -",
        )
        .unwrap();
        assert!(ro.verify_clean_handoff_barrier(CacheMode::WriteBack).is_err());

        assert!(parse_dm_cache_status("0 524288 cache 8 10/4096").is_err());
        assert!(
            parse_dm_cache_status(
                "0 524288 cache 8 10/4096 512 0/667 0 0 0 0 0 0 0 2 metadata2 writeback 2 migration_threshold 2048 cleaner 0 rw - EXTRA"
            )
            .is_err()
        );
    }

    #[test]
    fn teardown_authorization_separates_paths_a_b_c_d_and_forbids_resume_after_handoff() {
        // Path A: Preserving stop allows dirty stop, forbids reclaim
        let rec_wb = sample_record(
            CacheMode::WriteBack,
            CacheOwnership::Attached {
                attachment_generation: 7,
                mode: CacheMode::WriteBack,
                exclusively_writethrough: false,
            },
        );
        let auth_a = authorize_cache_teardown(
            &rec_wb,
            &TeardownPath::PreservingStop {
                exclusive_unmounted: true,
                zero_holders: true,
            },
        )
        .unwrap();
        assert!(auth_a.allow_kernel_stop);
        assert!(!auth_a.media_reclaim_permitted);

        // Path B rejected without committed CleanHandoff
        assert!(
            authorize_cache_teardown(
                &rec_wb,
                &TeardownPath::CommittedWriteBackHandoff {
                    handoff_generation: 7,
                    target_suspended_or_removed: true,
                    zero_holders: true,
                }
            )
            .is_err()
        );

        // Path B permitted after CleanHandoff, explicitly forbidding resume before remove
        let rec_done = sample_record(
            CacheMode::WriteBack,
            CacheOwnership::CleanHandoff {
                attachment_generation: 7,
                origin_uuid: "00000000-0000-0000-0000-000000000002".into(),
            },
        );
        let auth_b = authorize_cache_teardown(
            &rec_done,
            &TeardownPath::CommittedWriteBackHandoff {
                handoff_generation: 7,
                target_suspended_or_removed: true,
                zero_holders: true,
            },
        )
        .unwrap();
        assert!(auth_b.allow_kernel_stop);
        assert!(auth_b.resume_before_remove_forbidden);
        assert!(!auth_b.media_reclaim_permitted);

        // Path C: WriteThrough bypass permitted ONLY with exclusively_writethrough proof
        let rec_wt = sample_record(
            CacheMode::WriteThrough,
            CacheOwnership::Attached {
                attachment_generation: 7,
                mode: CacheMode::WriteThrough,
                exclusively_writethrough: true,
            },
        );
        let auth_c = authorize_cache_teardown(
            &rec_wt,
            &TeardownPath::JournaledWriteThroughBypass {
                target_removed: true,
                zero_holders: true,
                generation_invalidated: true,
                origin_verified: true,
            },
        )
        .unwrap();
        assert!(auth_c.allow_kernel_stop);
        assert!(!auth_c.media_reclaim_permitted);

        // Path C rejected on WriteBack history
        assert!(
            authorize_cache_teardown(
                &rec_wb,
                &TeardownPath::JournaledWriteThroughBypass {
                    target_removed: true,
                    zero_holders: true,
                    generation_invalidated: true,
                    origin_verified: true,
                }
            )
            .is_err()
        );
    }

    #[test]
    fn boot_reconciliation_fences_missing_wb_ssds_and_never_resumes_post_handoff_target() {
        // Both SSDs missing on WriteBack -> unconditional fence
        let rec_wb = sample_record(
            CacheMode::WriteBack,
            CacheOwnership::Attached {
                attachment_generation: 7,
                mode: CacheMode::WriteBack,
                exclusively_writethrough: false,
            },
        );
        assert!(matches!(
            reconcile_cache_on_boot(&rec_wb, 0, false, false),
            CacheBootAction::FenceAndPreserve { .. }
        ));

        // Finish not durable -> fence even if both SSDs present
        let mut rec_unfinished = rec_wb.clone();
        rec_unfinished.finish_durable = false;
        assert!(matches!(
            reconcile_cache_on_boot(&rec_unfinished, 2, false, false),
            CacheBootAction::FenceAndPreserve { .. }
        ));

        // Controller kill after CleanHandoff with surviving suspended target -> roll forward & remove without resume
        let rec_done = sample_record(
            CacheMode::WriteBack,
            CacheOwnership::CleanHandoff {
                attachment_generation: 7,
                origin_uuid: "00000000-0000-0000-0000-000000000002".into(),
            },
        );
        assert_eq!(
            reconcile_cache_on_boot(&rec_done, 2, true, false),
            CacheBootAction::RollForwardOrigin {
                remove_surviving_suspended_target: true
            }
        );

        // Unresolved record conflict -> always fence before replay
        assert!(matches!(
            reconcile_cache_on_boot(&rec_done, 2, false, true),
            CacheBootAction::FenceAndPreserve { .. }
        ));
    }

    #[test]
    fn fast_mirror_replace_never_uses_assume_clean() {
        let create = build_fast_mirror_create_args(
            "/dev/md/fm0",
            "/dev/mapper/fms",
            "/dev/mapper/fmh",
            100_000,
            100_000,
            true,
        )
        .unwrap();
        assert!(create.iter().any(|a| a == "--assume-clean"));
        assert!(create.iter().any(|a| a == "--write-mostly"));

        // Mismatched side lengths refused at creation
        assert!(
            build_fast_mirror_create_args(
                "/dev/md/fm0",
                "/dev/mapper/fms",
                "/dev/mapper/fmh",
                100_000,
                99_999,
                true,
            )
            .is_err()
        );

        // Replacement NEVER uses --assume-clean
        let rep =
            build_fast_mirror_replace_args("/dev/md/fm0", "/dev/mapper/fmh2", true, true).unwrap();
        assert!(!rep.iter().any(|a| a == "--assume-clean"));
        assert!(rep.iter().any(|a| a == "--write-mostly"));
    }
}
