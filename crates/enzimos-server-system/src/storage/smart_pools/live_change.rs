//! Intent-wrapped live cutover and native btrfs device add/remove/convert
//! (Layout Model Revision 3 §2, Recheck #1, #2, #3, #4, #5; M-B1 Review #3, #4, #7, #8).

use super::policy::{LayoutPolicy, Recipe};
use super::{Result, invalid, require};
use enzimos_server_protocol::SmartPreset;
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

/// Durable UUID-bound LV reclaim entry. Never removes an LV unless its UUID matches.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReclaimEntry {
    pub disk_guid: String,
    pub vg_name: String,
    pub lv_name: String,
    pub lv_uuid: String,
}

/// Persistent reclaim ledger under `@storage-intents` (`pools/{pool}/reclaim-ledger`).
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReclaimLedger {
    pub entries: Vec<ReclaimEntry>,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum DeviceChangePhase {
    /// New LVs created and recorded; btrfs filesystem has not been mutated yet.
    Prepared,
    /// btrfs device add/balance/remove is in flight; crash recovery must mount RO.
    Mutating,
    /// New membership committed to v4 records; old LVs queued in ReclaimLedger.
    Committed,
}

/// Durable intent job for native btrfs device add/remove/convert (`pools/{pool}/device-change-job`).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DeviceChangeJob {
    pub job_id: String,
    pub base_txid: String,
    pub pool: String,
    pub folder_id: String,
    pub area_uuid: String,
    pub target_policy: LayoutPolicy,
    pub target_members: Vec<String>,
    pub added_lvs: Vec<ReclaimEntry>,
    pub removed_lvs: Vec<ReclaimEntry>,
    pub phase: DeviceChangePhase,
}

/// Durable LVM tag applied to every LV allocated by a `DeviceChangeJob` (Blocker B).
pub fn lv_tag_for_job(job_id: &str) -> String {
    format!("enz_dc_{job_id}")
}

/// Strictly discover all LVs carrying `enz_dc_{job_id}` so a crash right after
/// `lvcreate` and before rewriting `added_lvs` never loses the allocation record (Blocker B).
pub fn discover_tagged_lvs(
    pool: &str,
    job_id: &str,
    members: &[super::Member],
) -> Result<Vec<ReclaimEntry>> {
    let tag = lv_tag_for_job(job_id);
    let select = format!("lv_tags={tag}");
    let out = super::linux::lvm(
        "lvs",
        &[
            "--noheadings",
            "--separator",
            "|",
            "-o",
            "vg_name,lv_name,lv_uuid",
            "--select",
            &select,
        ],
    )?;
    let mut found = Vec::new();
    for line in out.lines() {
        let fields: Vec<&str> = line.split('|').map(str::trim).collect();
        if fields.len() != 3 || fields[0].is_empty() {
            continue;
        }
        let (vg_name, lv_name, lv_uuid) = (fields[0], fields[1], fields[2]);
        let disk_guid = members
            .iter()
            .find(|m| super::provision::vg(pool, m) == vg_name)
            .map(|m| m.records_guid.clone())
            .ok_or_else(|| invalid(format!("tagged LV {vg_name}/{lv_name} has no matching pool member")))?;
        found.push(ReclaimEntry {
            disk_guid,
            vg_name: vg_name.to_owned(),
            lv_name: lv_name.to_owned(),
            lv_uuid: lv_uuid.to_owned(),
        });
    }
    Ok(found)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NativeDevicePlan {
    pub home_id: String,
    pub pre_convert_metadata: Option<&'static str>,
    pub add_members: Vec<String>,
    pub remove_members: Vec<String>,
    pub target_data_profile: &'static str,
    pub target_metadata_profile: &'static str,
    pub profile_changed: bool,
    pub rebalance_required: bool,
    pub invalidate_writer_epoch: bool,
}

/// Single authoritative profile table delegated directly to `health::profiles`.
pub fn target_profiles(recipe: &Recipe, width: usize) -> Result<(&'static str, &'static str)> {
    let preset = match recipe {
        Recipe::Single => {
            require(width == 1, "single-disk recipe requires exactly 1 member")?;
            SmartPreset::Fast
        }
        Recipe::Stripe => {
            require(width >= 2, "striped recipe requires at least 2 members")?;
            SmartPreset::Fast
        }
        Recipe::Copies { n: 2 } => SmartPreset::Safe,
        Recipe::Copies { n: 3 } => SmartPreset::SuperSafe,
        _ => return Err(invalid("unsupported native btrfs recipe")),
    };
    super::health::profiles(preset, width)
}

/// Plan an intent-wrapped native btrfs device add/remove/convert on a dedicated home.
/// Uses the exact same profile table as `health::profiles`, pre-converts metadata when
/// shrinking width drops metadata redundancy, redistributes chunks on adds, and invalidates
/// SMB writer epochs whenever membership or SMB eligibility changes.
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

    let (cur_data, cur_meta) = target_profiles(&current_policy.recipe, current_members.len())?;
    let (target_data_profile, target_metadata_profile) =
        target_profiles(&target_policy.recipe, target_members.len())?;

    // When shrinking width reduces metadata profile (e.g. 3-leg raid1c3 -> 2-leg raid1,
    // or 2-leg raid1 -> 1-leg dup), convert metadata/system BEFORE `btrfs device remove`.
    let pre_convert_metadata =
        if target_members.len() < current_members.len() && cur_meta != target_metadata_profile {
            Some(target_metadata_profile)
        } else {
            None
        };

    let profile_changed =
        cur_data != target_data_profile || cur_meta != target_metadata_profile;
    let rebalance_required = !add_members.is_empty() || profile_changed;
    let invalidate_writer_epoch = !target_policy.supports_smb_editing(target_members.len())
        || current_members != target_members
        || current_policy != target_policy;

    Ok(NativeDevicePlan {
        home_id: home_id.to_owned(),
        pre_convert_metadata,
        add_members,
        remove_members,
        target_data_profile,
        target_metadata_profile,
        profile_changed,
        rebalance_required,
        invalidate_writer_epoch,
    })
}

/// Verify every DATA, METADATA, and SYSTEM chunk in `dump-tree -t chunk` matches
/// the exact target profiles (no substring matching).
pub fn verify_chunk_profiles(
    chunk_tree: &str,
    expected_data: &str,
    expected_meta: &str,
) -> Result<()> {
    let chunks = super::health::parse(chunk_tree)?;
    for chunk in &chunks {
        let want = if chunk.kind == "DATA" {
            expected_data
        } else {
            expected_meta
        };
        require(
            chunk.profile == want,
            &format!(
                "post-change {} chunk profile '{}' did not match expected '{}'",
                chunk.kind, chunk.profile, want
            ),
        )?;
    }
    Ok(())
}

/// Execute an intent-wrapped native btrfs device add/remove/convert on Linux.
/// Caller persists `DeviceChangeJob` in `Mutating` BEFORE calling this, commits updated
/// membership AFTER this returns Ok, and only then drains `ReclaimLedger`.
pub fn execute_native_device_change(
    area_mount: &str,
    plan: &NativeDevicePlan,
    add_lv_paths: &[String],
    remove_lv_paths: &[String],
    retained_dev_path: &str,
) -> Result<()> {
    use super::linux::command;
    if let Some(meta) = plan.pre_convert_metadata {
        let m = format!("-mconvert={meta},soft");
        let s = format!("-sconvert={meta},soft");
        command("btrfs", &["balance", "start", &m, &s, "-f", area_mount])?;
    }
    for lv in add_lv_paths {
        command("btrfs", &["device", "add", "-f", lv, area_mount])?;
    }
    if plan.rebalance_required {
        if !add_lv_paths.is_empty() && !plan.profile_changed {
            // Same-profile add: run full rebalance without `soft` so existing chunks
            // actually redistribute onto the newly added device(s).
            command("btrfs", &["balance", "start", "-d", "-m", "-s", "-f", area_mount])?;
        } else if !add_lv_paths.is_empty() {
            // Profile change + add: convert without `soft` so all chunks move and convert.
            let d = format!("-dconvert={}", plan.target_data_profile);
            let m = format!("-mconvert={}", plan.target_metadata_profile);
            let s = format!("-sconvert={}", plan.target_metadata_profile);
            command("btrfs", &["balance", "start", &d, &m, &s, "-f", area_mount])?;
        } else {
            let d = format!("-dconvert={},soft", plan.target_data_profile);
            let m = format!("-mconvert={},soft", plan.target_metadata_profile);
            let s = format!("-sconvert={},soft", plan.target_metadata_profile);
            command("btrfs", &["balance", "start", &d, &m, &s, "-f", area_mount])?;
        }
    }
    for lv in remove_lv_paths {
        command("btrfs", &["device", "remove", lv, area_mount])?;
    }
    command("btrfs", &["filesystem", "sync", area_mount])?;
    // Verify EVERY DATA, METADATA, and SYSTEM chunk via dump-tree before committing.
    let tree = command(
        "btrfs",
        &["inspect-internal", "dump-tree", "-t", "chunk", retained_dev_path],
    )?;
    verify_chunk_profiles(
        &tree,
        plan.target_data_profile,
        plan.target_metadata_profile,
    )?;
    Ok(())
}

/// Read the durable LVM UUID of an existing LV (`lvs --noheadings -o lv_uuid`).
pub fn lv_uuid_of(vg_name: &str, lv_name: &str) -> Result<String> {
    let target = format!("{vg_name}/{lv_name}");
    let out = super::linux::lvm("lvs", &["--noheadings", "-o", "lv_uuid", &target])?;
    let uuid = out.trim().to_owned();
    require(!uuid.is_empty(), "empty lv_uuid")?;
    Ok(uuid)
}

/// Check whether an LV reclaim entry is still referenced by ANY committed area leg
/// or parity set member in `layout`, or by an active `DeviceChangeJob` (R2).
pub fn is_lv_referenced(
    layout: &super::Layout,
    active_job: Option<&DeviceChangeJob>,
    entry: &ReclaimEntry,
) -> bool {
    for area in &layout.areas {
        if format!("a{}", area.fs_uuid) == entry.lv_name
            && area.legs.iter().any(|g| g == &entry.disk_guid)
        {
            return true;
        }
    }
    for ps in &layout.parity_sets {
        if super::parity::parity_lv_name(&ps.home_id) == entry.lv_name
            && ps
                .members
                .iter()
                .any(|pm| pm.member_guid == entry.disk_guid || pm.lv_uuid == entry.lv_uuid)
        {
            return true;
        }
    }
    if let Some(job) = active_job
        && format!("a{}", job.area_uuid) == entry.lv_name
        && (job.target_members.iter().any(|g| g == &entry.disk_guid)
            || job.added_lvs.iter().any(|l| l.lv_uuid == entry.lv_uuid))
    {
        return true;
    }
    false
}

/// Reclaim a detached LV ONLY when:
/// 1. It is NOT referenced by any committed area, parity set, or active device-change job (R2),
/// 2. Its live LVM UUID matches `entry.lv_uuid`, AND
/// 3. Post-removal `lvs --select lv_uuid=...` succeeds and returns empty (never treating LVM errors as absent, R3).
pub fn reclaim_detached_lv_verified(
    layout: &super::Layout,
    active_job: Option<&DeviceChangeJob>,
    entry: &ReclaimEntry,
) -> Result<()> {
    require(
        !is_lv_referenced(layout, active_job, entry),
        &format!(
            "refusing to reclaim {}/{}: leg is still referenced by committed layout or active job",
            entry.vg_name, entry.lv_name
        ),
    )?;
    let target = format!("{}/{}", entry.vg_name, entry.lv_name);
    let select = format!("lv_uuid={}", entry.lv_uuid);
    // Query by lv_uuid via --select: exits 0 with empty stdout if absent, Err only on LVM failure.
    let by_uuid = super::linux::lvm("lvs", &["--noheadings", "-o", "vg_name,lv_name,lv_uuid", "--select", &select])?;
    if by_uuid.trim().is_empty() {
        return Ok(());
    }
    let existing = super::linux::lvm("lvs", &["--noheadings", "-o", "lv_uuid", &target])?;
    let actual = existing.trim();
    require(
        actual == entry.lv_uuid,
        &format!(
            "refusing to reclaim {target}: lv_uuid mismatch (expected {}, found {actual})",
            entry.lv_uuid
        ),
    )?;
    if let Some(m) = layout
        .members
        .iter()
        .find(|m| m.records_guid == entry.disk_guid)
    {
        super::linux::mutate_pv(m, "lvremove", &["-qy", &target])?;
    } else {
        super::linux::lvm("lvremove", &["-qy", &target])?;
    }
    let remaining = super::linux::lvm("lvs", &["--noheadings", "-o", "lv_uuid", "--select", &select])?;
    require(
        remaining.trim().is_empty(),
        &format!("LV {} still present in LVM metadata after reclaim", entry.lv_uuid),
    )?;
    Ok(())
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
    fn native_device_plan_matches_health_profiles_and_preconverts_metadata() {
        let safe = LayoutPolicy::from_template(PresetTemplate::Safe);
        let fast = LayoutPolicy::from_template(PresetTemplate::Fast);
        let m3 = BTreeSet::from(["a".into(), "b".into(), "c".into()]);
        let m2 = BTreeSet::from(["a".into(), "b".into()]);

        // 3-leg Safe -> 2-leg Safe must pre-convert raid1c3 metadata to raid1 before removing c
        let shrink = plan_native_device_change("h1", &safe, &m3, &safe, &m2).unwrap();
        assert_eq!(shrink.pre_convert_metadata, Some("raid1"));
        assert_eq!(shrink.remove_members, vec!["c"]);
        assert_eq!(shrink.target_metadata_profile, "raid1");
        assert!(shrink.invalidate_writer_epoch);

        // 2-leg Fast -> 3-leg Fast must target raid1c3 metadata (matching health::profiles)
        let fast_grow = plan_native_device_change("h1", &fast, &m2, &fast, &m3).unwrap();
        assert_eq!(fast_grow.target_data_profile, "raid0");
        assert_eq!(fast_grow.target_metadata_profile, "raid1c3");
        assert!(fast_grow.profile_changed);
        assert!(fast_grow.rebalance_required);

        // 3-leg Fast -> 2-leg Fast must pre-convert raid1c3 metadata to raid1
        let fast_shrink = plan_native_device_change("h1", &fast, &m3, &fast, &m2).unwrap();
        assert_eq!(fast_shrink.pre_convert_metadata, Some("raid1"));
    }

    #[test]
    fn verify_chunk_profiles_rejects_raid1_substring_and_system_mismatch() {
        let tree_raid1c3 = "\
key (FIRST_CHUNK_TREE CHUNK_ITEM 1048576)
length 1048576 owner 2 stripe_len 65536 type DATA|RAID1C3
num_stripes 3 sub_stripes 1
stripe 0 devid 1 offset 1048576
stripe 1 devid 2 offset 1048576
stripe 2 devid 3 offset 1048576
key (FIRST_CHUNK_TREE CHUNK_ITEM 2097152)
length 1048576 owner 2 stripe_len 65536 type METADATA|RAID1C3
num_stripes 3 sub_stripes 1
stripe 0 devid 1 offset 2097152
stripe 1 devid 2 offset 2097152
stripe 2 devid 3 offset 2097152
key (FIRST_CHUNK_TREE CHUNK_ITEM 3145728)
length 1048576 owner 2 stripe_len 65536 type SYSTEM|RAID1
num_stripes 2 sub_stripes 1
stripe 0 devid 1 offset 3145728
stripe 1 devid 2 offset 3145728
";
        // RAID1C3 must NOT satisfy expected "raid1"
        assert!(verify_chunk_profiles(tree_raid1c3, "raid1", "raid1").is_err());
        // SYSTEM|RAID1 must NOT satisfy expected "raid1c3"
        assert!(verify_chunk_profiles(tree_raid1c3, "raid1c3", "raid1c3").is_err());
    }

    #[test]
    fn r2_reclaim_refuses_reattached_leg_and_r6_pool_lease_isolates_per_pool() {
        let m1 = super::super::tests::member(1);
        let m2 = super::super::tests::member(2);
        let area_uuid = "00000000-0000-0000-0000-0000000000aa".to_owned();
        let layout = super::super::Layout {
            writers_active: None,
            name: "p".into(),
            members: vec![m1.clone(), m2.clone()],
            retired: vec![],
            areas: vec![super::super::Area {
                fs_uuid: area_uuid.clone(),
                preset: SmartPreset::Safe,
                legs: vec![m1.records_guid.clone(), m2.records_guid.clone()],
                devices: Default::default(),
                policy: None,
                exclusive_folder: None,
            }],
            parity_sets: vec![],
            folders: vec![],
        };
        let entry = ReclaimEntry {
            disk_guid: m1.records_guid.clone(),
            vg_name: "vg1".into(),
            lv_name: format!("a{area_uuid}"),
            lv_uuid: "u1".into(),
        };
        // R2: leg is referenced in committed layout -> MUST refuse reclaim!
        assert!(is_lv_referenced(&layout, None, &entry));
        assert!(reclaim_detached_lv_verified(&layout, None, &entry).is_err());

        // Blocker A & R6: per-pool lease allows owning thread to retire writers (`pool_busy_for_others == false`),
        // blocks OTHER threads (`pool_busy_for_others == true`), allows distinct pool, releases on drop.
        let lease_a = super::super::acquire_pool_lease("pool-a", "smart-parity-set-create").unwrap();
        assert!(super::super::pool_busy("pool-a"));
        assert!(!super::super::pool_busy_for_others("pool-a"));
        let other_sees_busy = std::thread::spawn(|| super::super::pool_busy_for_others("pool-a"))
            .join()
            .unwrap();
        assert!(other_sees_busy);
        assert!(!super::super::pool_busy("pool-b"));
        assert!(super::super::acquire_pool_lease("pool-a", "smart-folder-device-change").is_err());
        let lease_b = super::super::acquire_pool_lease("pool-b", "smart-parity-set-scrub").unwrap();
        drop(lease_a);
        assert!(!super::super::pool_busy("pool-a"));
        assert!(super::super::pool_busy("pool-b"));
        drop(lease_b);
        assert!(!super::super::pool_busy("pool-b"));
    }
}
