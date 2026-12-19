//! Stage B distributed parity engine (md RAID5 + PPL over journaled dm-integrity).
//!
//! Encodes the M-B0 qualification contracts:
//! - Mandatory flush + close + reopen + resumable O_DIRECT zero-proof (B-01/B-02).
//! - Pre-assembly `mdadm --examine` dirty+degraded gate before any `mdadm --assemble` (B-03).
//! - Member-level fault verification & kmsg+sysfs `md check` completion proof (B-06).
//! - Stacked overlay rescue (B-08).

use super::{Result, invalid, require};
use serde::{Deserialize, Serialize};

/// Default journal size (8 MiB, ≤ 16 sellable slices + 4 recovery reserve per B-07).
pub const DEFAULT_JOURNAL_BYTES: u64 = 8 << 20;
/// Smaller journal size qualified in B-07 for higher slice counts (≤ 20 sellable + 4 reserve).
pub const COMPACT_JOURNAL_BYTES: u64 = 4 << 20;
/// Default resumable zero-proof range size (1 GiB).
pub const ZERO_PROOF_RANGE_BYTES: u64 = 1 << 30;
/// Default RAID5 chunk size (128 KiB).
pub const RAID5_CHUNK_BYTES: u64 = 128 << 10;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ZeroProofProgress {
    pub lv_uuid: String,
    pub dm_uuid: String,
    pub size_bytes: u64,
    pub next_offset: u64,
    pub verified: bool,
}

impl ZeroProofProgress {
    pub fn advance(&mut self, next_offset: u64) -> Result<()> {
        require(
            next_offset >= self.next_offset && next_offset <= self.size_bytes,
            "invalid zero-proof progress offset",
        )?;
        self.next_offset = next_offset;
        self.verified = next_offset == self.size_bytes && self.size_bytes > 0;
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExamineDecision {
    /// Clean full-width array: safe for normal read-write assembly.
    CleanFullWidth,
    /// Clean degraded array (all missing members previously fenced): safe for degraded assembly.
    CleanDegraded,
    /// Dirty full-width array: assemble read-write and schedule full md check.
    DirtyFullWidth,
    /// Dirty degraded array: MUST stay offline (never call plain `mdadm --assemble`,
    /// because an already-degraded dirty array starts without `--run` — B-03).
    DirtyDegradedOffline,
    /// Ambiguous or unreadable examine output: fail closed offline.
    AmbiguousOffline,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExamineSummary {
    pub active_dirty: bool,
    pub degraded: bool,
    pub raid_devices: u32,
    pub present_members: u32,
    pub has_ppl: bool,
}

/// Parse `mdadm --examine` output across surviving members BEFORE calling
/// `mdadm --assemble`. Implements the B-03 pre-assembly gate.
pub fn classify_examine(examine_output: &str, expected_members: u32) -> (ExamineDecision, ExamineSummary) {
    let mut active_dirty = false;
    let mut degraded = false;
    let mut raid_devices = 0u32;
    let mut present_members = 0u32;
    let mut has_ppl = false;

    for line in examine_output.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("Magic :") {
            present_members += 1;
        } else if let Some(rest) = trimmed.strip_prefix("Raid Devices :") {
            if let Ok(n) = rest.trim().parse::<u32>() {
                raid_devices = raid_devices.max(n);
            }
        } else if let Some(rest) = trimmed.strip_prefix("State :") {
            if rest.trim() == "active" {
                active_dirty = true;
            }
        } else if let Some(rest) = trimmed.strip_prefix("Array State :") {
            let state = rest.split_whitespace().next().unwrap_or("");
            if state.contains('.') {
                degraded = true;
            }
        } else if trimmed.starts_with("Consistency Policy :") && trimmed.contains("ppl") {
            has_ppl = true;
        }
    }

    if present_members == 0 || raid_devices == 0 || !has_ppl {
        return (
            ExamineDecision::AmbiguousOffline,
            ExamineSummary {
                active_dirty,
                degraded,
                raid_devices,
                present_members,
                has_ppl,
            },
        );
    }

    if present_members < expected_members || present_members < raid_devices {
        degraded = true;
    }

    let decision = match (active_dirty, degraded) {
        (false, false) => ExamineDecision::CleanFullWidth,
        (false, true) => ExamineDecision::CleanDegraded,
        (true, false) => ExamineDecision::DirtyFullWidth,
        (true, true) => ExamineDecision::DirtyDegradedOffline,
    };

    (
        decision,
        ExamineSummary {
            active_dirty,
            degraded,
            raid_devices,
            present_members,
            has_ppl,
        },
    )
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScrubProof {
    pub started_after_observer: bool,
    pub done_line_seen: bool,
    pub interrupted_line_seen: bool,
    pub drained_idle: bool,
    pub last_sync_action: String,
    pub sync_min: u64,
    pub sync_max_is_max: bool,
    pub mismatch_cnt: u64,
}

/// Plan §8.2 & B-06 completion rule: a parity scrub counts as completed ONLY
/// with start + done seen after observer start, no interruption, drained idle,
/// full range (`sync_min=0`, `sync_max=max`), and `last_sync_action == "check"`.
pub fn verify_scrub_completion(proof: &ScrubProof) -> Result<()> {
    require(
        proof.started_after_observer
            && proof.done_line_seen
            && !proof.interrupted_line_seen
            && proof.drained_idle
            && proof.last_sync_action == "check"
            && proof.sync_min == 0
            && proof.sync_max_is_max,
        "md parity check incomplete or interrupted",
    )?;
    if proof.mismatch_cnt > 0 {
        return Err(invalid(format!(
            "md parity check found {} mismatches; freezing set",
            proof.mismatch_cnt
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn examine_gate_catches_already_degraded_dirty_array_before_assembly() {
        // Real mdadm --examine excerpt from an already-degraded dirty RAID5+PPL crash (B-03)
        let sample = "\
          Magic : a92b4efc
   Raid Devices : 3
          State : active
    Array State : AA. ('A' == active, '.' == missing, 'R' == replacing)
Consistency Policy : ppl
          Magic : a92b4efc
   Raid Devices : 3
          State : active
    Array State : AA. ('A' == active, '.' == missing, 'R' == replacing)
Consistency Policy : ppl
";
        let (decision, summary) = classify_examine(sample, 3);
        assert_eq!(decision, ExamineDecision::DirtyDegradedOffline);
        assert!(summary.active_dirty && summary.degraded && summary.has_ppl);

        // Clean full-width array
        let clean = "\
          Magic : a92b4efc
   Raid Devices : 3
          State : clean
    Array State : AAA
Consistency Policy : ppl
          Magic : a92b4efc
   Raid Devices : 3
          State : clean
    Array State : AAA
Consistency Policy : ppl
          Magic : a92b4efc
   Raid Devices : 3
          State : clean
    Array State : AAA
Consistency Policy : ppl
";
        assert_eq!(classify_examine(clean, 3).0, ExamineDecision::CleanFullWidth);
    }

    #[test]
    fn scrub_completion_rejects_interrupted_partial_late_and_mismatches() {
        let ok = ScrubProof {
            started_after_observer: true,
            done_line_seen: true,
            interrupted_line_seen: false,
            drained_idle: true,
            last_sync_action: "check".into(),
            sync_min: 0,
            sync_max_is_max: true,
            mismatch_cnt: 0,
        };
        assert!(verify_scrub_completion(&ok).is_ok());

        let mut intr = ok.clone();
        intr.interrupted_line_seen = true;
        assert!(verify_scrub_completion(&intr).is_err());

        let mut partial = ok.clone();
        partial.sync_max_is_max = false;
        assert!(verify_scrub_completion(&partial).is_err());

        let mut late = ok.clone();
        late.started_after_observer = false;
        assert!(verify_scrub_completion(&late).is_err());

        let mut mm = ok;
        mm.mismatch_cnt = 4;
        assert!(verify_scrub_completion(&mm).is_err());
    }
}
