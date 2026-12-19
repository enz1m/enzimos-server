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
    if i + nr_features > tokens.len() {
        return Err(invalid("truncated dm-cache status inside feature args"));
    }
    let features: Vec<String> = tokens[i..i + nr_features]
        .iter()
        .map(|s| (*s).to_owned())
        .collect();
    i += nr_features;

    let nr_core = parse_u64(next(&mut i), "nr_core_args")? as usize;
    if i + nr_core > tokens.len() {
        return Err(invalid("truncated dm-cache status inside core args"));
    }
    let core_args: Vec<String> = tokens[i..i + nr_core]
        .iter()
        .map(|s| (*s).to_owned())
        .collect();
    i += nr_core;

    let policy = next(&mut i)
        .ok_or_else(|| invalid("truncated dm-cache status at policy name"))?
        .to_owned();
    let nr_pol = parse_u64(next(&mut i), "nr_policy_args")? as usize;
    if i + nr_pol > tokens.len() {
        return Err(invalid("truncated dm-cache status inside policy args"));
    }
    let policy_args: Vec<String> = tokens[i..i + nr_pol]
        .iter()
        .map(|s| (*s).to_owned())
        .collect();
    i += nr_pol;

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
            let wt_only = matches!(
                record.ownership,
                CacheOwnership::Attached {
                    mode: CacheMode::WriteThrough,
                    exclusively_writethrough: true,
                    ..
                } | CacheOwnership::Bypassed { .. }
            );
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
        } => {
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
pub fn build_dm_cache_table(
    origin_sectors: u64,
    meta_dev: &str,
    data_dev: &str,
    origin_dev: &str,
    block_size_bytes: u32,
    mode: CacheMode,
    policy: &str,
) -> Result<String> {
    if mode == CacheMode::WriteBack && !writeback_cache_enabled() && policy != "cleaner" {
        return Err(invalid(
            "WriteBack dm-cache creation is gated off until bare-metal AC power-loss qualification passes",
        ));
    }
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
