//! Intent-wrapped live cutover and native btrfs device add/remove/convert
//! (Layout Model Revision 3 §2, Recheck #1, #2, #3, #4, #5).

use super::policy::{LayoutPolicy, Recipe};
use super::{Result, invalid, require};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// Bounded live catch-up: at most 3 incremental rounds before fencing or aborting.
pub const MAX_CATCHUP_ROUNDS: u32 = 3;
/// Early-fence convergence threshold (64 MiB delta).
pub const CONVERGENCE_THRESHOLD_BYTES: u64 = 64 << 20;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "phase", rename_all = "camelCase")]
pub enum CutoverPhase {
    /// Destination is private; old_home is the sole write owner.
    Seeding { round: u32, last_delta_bytes: u64 },
    /// Old share stopped, handles drained/flushed, history frozen; NO write owner.
    Fenced { final_snapshot_id: String },
    /// Durable binding decision committed; new_home is the sole write owner.
    Decided,
    /// new_home published; old copy retained 14 days without grants.
    Published,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CutoverJob {
    pub folder_id: String,
    pub old_home_id: String,
    pub new_home_id: String,
    pub phase: CutoverPhase,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WriteOwner {
    OldHome,
    NoneFenced,
    NewHome,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecoveryAction {
    /// Pre-decision crash: discard private staging and restore old_home.
    RollbackToOldHome,
    /// Post-decision crash: forward-only publication of new_home.
    PublishNewHomeForward,
}

impl CutoverJob {
    pub fn write_owner(&self) -> WriteOwner {
        match self.phase {
            CutoverPhase::Seeding { .. } => WriteOwner::OldHome,
            CutoverPhase::Fenced { .. } => WriteOwner::NoneFenced,
            CutoverPhase::Decided | CutoverPhase::Published => WriteOwner::NewHome,
        }
    }

    /// Crash recovery picks strictly ONE owner from durable records — never both writable.
    pub fn recovery_action(&self) -> RecoveryAction {
        match self.phase {
            CutoverPhase::Seeding { .. } | CutoverPhase::Fenced { .. } => {
                RecoveryAction::RollbackToOldHome
            }
            CutoverPhase::Decided | CutoverPhase::Published => {
                RecoveryAction::PublishNewHomeForward
            }
        }
    }

    /// Evaluate bounded catch-up after an incremental round.
    /// Returns Ok(true) when ready to enter Fenced, Ok(false) to run another round,
    /// or Err when catch-up failed to converge within MAX_CATCHUP_ROUNDS (caller aborts
    /// safely and offers offline conversion).
    pub fn record_catchup_round(&mut self, delta_bytes: u64) -> Result<bool> {
        let CutoverPhase::Seeding { round, .. } = self.phase else {
            return Err(invalid("cutover is not in Seeding phase"));
        };
        let next_round = round + 1;
        self.phase = CutoverPhase::Seeding {
            round: next_round,
            last_delta_bytes: delta_bytes,
        };
        if delta_bytes <= CONVERGENCE_THRESHOLD_BYTES {
            return Ok(true);
        }
        if next_round >= MAX_CATCHUP_ROUNDS {
            return Err(invalid(
                "live catch-up did not converge within 3 rounds; aborting cleanly to source — use offline conversion",
            ));
        }
        Ok(false)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NativeDevicePlan {
    pub home_id: String,
    pub pre_convert_metadata_to_raid1: bool,
    pub add_members: Vec<String>,
    pub remove_members: Vec<String>,
    pub target_data_profile: &'static str,
    pub target_metadata_profile: &'static str,
    pub rebalance_required: bool,
    pub invalidate_writer_epoch: bool,
}

/// Plan an intent-wrapped native btrfs device add/remove/convert on a dedicated home.
/// Enforces 3-leg Safe metadata pre-conversion before 3->2 removal, verified redistribution
/// on same-profile adds, and SMB writer epoch invalidation when leaving 2-leg Safe.
pub fn plan_native_device_change(
    home_id: &str,
    current_policy: &LayoutPolicy,
    current_members: &BTreeSet<String>,
    target_policy: &LayoutPolicy,
    target_members: &BTreeSet<String>,
) -> Result<NativeDevicePlan> {
    require(
        !matches!(current_policy.recipe, Recipe::Parity { .. })
            && !matches!(target_policy.recipe, Recipe::Parity { .. }),
        "md RAID5+PPL does not support native device reshape; use fixed-set conversion",
    )?;
    require(
        target_members.len() >= target_policy.min_legs(),
        "target disk set below recipe minimum",
    )?;

    let add_members: Vec<String> = target_members.difference(current_members).cloned().collect();
    let remove_members: Vec<String> = current_members.difference(target_members).cloned().collect();

    // Three-leg Safe uses raid1c3 metadata/system chunks; convert to raid1 before dropping to 2 legs.
    let pre_convert_metadata_to_raid1 = matches!(current_policy.recipe, Recipe::Copies { n: 2 })
        && current_members.len() >= 3
        && target_members.len() == 2;

    let (target_data_profile, target_metadata_profile) = match target_policy.recipe {
        Recipe::Single => ("single", "dup"),
        Recipe::Stripe => ("raid0", if target_members.len() >= 2 { "raid1" } else { "dup" }),
        Recipe::Copies { n: 2 } => (
            "raid1",
            if target_members.len() >= 3 { "raid1c3" } else { "raid1" },
        ),
        Recipe::Copies { n: 3 } => ("raid1c3", "raid1c3"),
        _ => return Err(invalid("unsupported native btrfs target recipe")),
    };

    let rebalance_required = !add_members.is_empty() || current_policy.recipe != target_policy.recipe;
    let invalidate_writer_epoch = !target_policy.supports_smb_editing(target_members.len())
        || current_members != target_members;

    Ok(NativeDevicePlan {
        home_id: home_id.to_owned(),
        pre_convert_metadata_to_raid1,
        add_members,
        remove_members,
        target_data_profile,
        target_metadata_profile,
        rebalance_required,
        invalidate_writer_epoch,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::smart_pools::policy::PresetTemplate;

    #[test]
    fn cutover_has_strictly_one_write_owner_and_bounded_catchup() {
        let mut job = CutoverJob {
            folder_id: "f1".into(),
            old_home_id: "h_old".into(),
            new_home_id: "h_new".into(),
            phase: CutoverPhase::Seeding {
                round: 0,
                last_delta_bytes: 0,
            },
        };
        assert_eq!(job.write_owner(), WriteOwner::OldHome);
        assert_eq!(job.recovery_action(), RecoveryAction::RollbackToOldHome);

        // Non-converging busy share aborts cleanly on round 3
        assert!(!job.record_catchup_round(200 << 20).unwrap());
        assert!(!job.record_catchup_round(150 << 20).unwrap());
        assert!(job.record_catchup_round(120 << 20).is_err());

        // Converging share enters Fenced (no owner), then Decided (forward-only new_home)
        let mut ok_job = CutoverJob {
            folder_id: "f1".into(),
            old_home_id: "h_old".into(),
            new_home_id: "h_new".into(),
            phase: CutoverPhase::Seeding {
                round: 0,
                last_delta_bytes: 0,
            },
        };
        assert!(ok_job.record_catchup_round(32 << 20).unwrap());
        ok_job.phase = CutoverPhase::Fenced {
            final_snapshot_id: "snap1".into(),
        };
        assert_eq!(ok_job.write_owner(), WriteOwner::NoneFenced);
        assert_eq!(ok_job.recovery_action(), RecoveryAction::RollbackToOldHome);

        ok_job.phase = CutoverPhase::Decided;
        assert_eq!(ok_job.write_owner(), WriteOwner::NewHome);
        assert_eq!(ok_job.recovery_action(), RecoveryAction::PublishNewHomeForward);
    }

    #[test]
    fn native_device_plan_preconverts_3leg_safe_metadata_and_invalidates_writers() {
        let safe = LayoutPolicy::from_template(PresetTemplate::Safe);
        let m3 = BTreeSet::from(["a".into(), "b".into(), "c".into()]);
        let m2 = BTreeSet::from(["a".into(), "b".into()]);

        // 3-leg Safe -> 2-leg Safe must pre-convert raid1c3 metadata to raid1 before removing c
        let shrink = plan_native_device_change("h1", &safe, &m3, &safe, &m2).unwrap();
        assert!(shrink.pre_convert_metadata_to_raid1);
        assert_eq!(shrink.remove_members, vec!["c"]);
        assert_eq!(shrink.target_metadata_profile, "raid1");
        assert!(shrink.invalidate_writer_epoch);

        // 2-leg Safe -> 3-leg Safe invalidates SMB writer epoch and requires rebalance
        let grow = plan_native_device_change("h1", &safe, &m2, &safe, &m3).unwrap();
        assert!(!grow.pre_convert_metadata_to_raid1);
        assert_eq!(grow.add_members, vec!["c"]);
        assert!(grow.rebalance_required);
        assert!(grow.invalidate_writer_epoch);
    }
}
