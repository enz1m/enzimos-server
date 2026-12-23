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

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum UnsafeCreatePhase {
    Provisioning,
    Committing,
}

/// Durable intent job persisted BEFORE `lvcreate` for `smart-unsafe-folder-create`.
/// Ensures a hard crash right after `lvcreate` or `mkfs.btrfs` can never strand an LV
/// or leak a dedicated-home ledger charge.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UnsafeCreateJob {
    pub pool: String,
    pub fs_uuid: String,
    pub folder_id: String,
    pub folder_name: String,
    pub member_guid: String,
    pub bytes: u64,
    pub lv_name: String,
    pub job_tag: String,
    pub lv_uuid: Option<String>,
    pub phase: UnsafeCreatePhase,
}

/// Guarded rollback for an uncommitted `UnsafeCreateJob`.
/// Refuses if the area or folder is already committed in `committed_layout`, unmounts via
/// `guard::verified_unmount_opt`, and removes the tagged LV strictly through `guard.rs` + `mutate_pv`.
pub fn teardown_aborted_unsafe_create(
    pool: &str,
    job: &UnsafeCreateJob,
    committed_layout: &super::Layout,
) -> Result<()> {
    require(
        !committed_layout
            .areas
            .iter()
            .any(|a| a.fs_uuid == job.fs_uuid)
            && !committed_layout
                .folders
                .iter()
                .any(|f| f.id == job.folder_id),
        "refusing Unsafe create teardown: area or folder is already committed in decided layout",
    )?;
    let dir = super::activation::path(pool, &job.fs_uuid);
    let lv_path = committed_layout
        .members
        .iter()
        .find(|m| m.records_guid == job.member_guid)
        .map(|m| super::activation::lv_path(pool, m, &job.fs_uuid));
    super::guard::verified_unmount_opt(&dir, Some(&job.fs_uuid), lv_path.as_deref())?;
    let allowed = BTreeSet::from([job.member_guid.clone()]);
    let mut recorded_uuids = std::collections::BTreeMap::new();
    if let Some(uuid) = &job.lv_uuid {
        recorded_uuids.insert(job.member_guid.clone(), uuid.clone());
    }
    let discovered = super::guard::inventory_job_lvs(
        pool,
        &committed_layout.members,
        &allowed,
        &job.lv_name,
        Some(&job.job_tag),
        &recorded_uuids,
    )?;
    if !discovered.is_empty() {
        let required_tag = if job.lv_uuid.is_some() {
            "enz_lv"
        } else {
            job.job_tag.as_str()
        };
        let removals = super::guard::validate_lv_removal_batch(
            pool,
            &committed_layout.members,
            &allowed,
            &job.lv_name,
            Some(required_tag),
            &recorded_uuids,
            &discovered,
            Some(committed_layout),
            None,
        )?;
        super::guard::execute_validated_lv_removals(&committed_layout.members, &removals)?;
    }
    Ok(())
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
    #[serde(default)]
    pub base_digest: String,
    pub pool: String,
    pub folder_id: String,
    pub area_uuid: String,
    pub target_policy: LayoutPolicy,
    pub target_members: Vec<String>,
    pub added_lvs: Vec<ReclaimEntry>,
    pub removed_lvs: Vec<ReclaimEntry>,
    pub phase: DeviceChangePhase,
    #[serde(default)]
    pub decision_txid: Option<String>,
}

/// Durable LVM tag applied to every LV allocated by a `DeviceChangeJob` (Blocker B).
pub fn lv_tag_for_job(job_id: &str) -> String {
    format!("enz_dc_{job_id}")
}

/// Strictly discover and validate all LVs carrying `enz_dc_{job_id}` through
/// `guard.rs` so a crash right after `lvcreate` never loses the allocation record
/// AND never accepts a foreign VG, non-job member, wrong LV name, or conflicting UUID (Blocker B).
pub fn discover_tagged_lvs(
    pool: &str,
    job: &DeviceChangeJob,
    layout: &super::Layout,
) -> Result<Vec<ReclaimEntry>> {
    let tag = lv_tag_for_job(&job.job_id);
    let expected_lv_name = format!("a{}", job.area_uuid);
    let committed_legs: BTreeSet<&String> = layout
        .areas
        .iter()
        .find(|a| a.fs_uuid == job.area_uuid)
        .map(|a| a.legs.iter().collect())
        .unwrap_or_default();
    let allowed: BTreeSet<String> = job
        .target_members
        .iter()
        .filter(|g| !committed_legs.contains(g))
        .cloned()
        .collect();
    let recorded: std::collections::BTreeMap<String, String> = job
        .added_lvs
        .iter()
        .map(|e| (e.disk_guid.clone(), e.lv_uuid.clone()))
        .collect();
    let discovered = super::guard::inventory_job_lvs(
        pool,
        &layout.members,
        &allowed,
        &expected_lv_name,
        Some(&tag),
        &recorded,
    )?;
    let validated = super::guard::validate_lv_removal_batch(
        pool,
        &layout.members,
        &allowed,
        &expected_lv_name,
        Some(&tag),
        &recorded,
        &discovered,
        Some(layout),
        None,
    )?;
    Ok(validated
        .into_iter()
        .map(|v| ReclaimEntry {
            disk_guid: v.disk_guid,
            vg_name: v.vg_name,
            lv_name: v.lv_name,
            lv_uuid: v.lv_uuid,
        })
        .collect())
}

/// Map a target `LayoutPolicy` to its corresponding Stage A `SmartPreset` so normal commit
/// and crash recovery always probe and commit the exact same target preset (M-B2 Code #1).
pub fn preset_for_policy(
    policy: &LayoutPolicy,
    fallback: enzimos_server_protocol::SmartPreset,
) -> enzimos_server_protocol::SmartPreset {
    match policy.recipe {
        Recipe::Copies { n: 3 } => enzimos_server_protocol::SmartPreset::SuperSafe,
        Recipe::Copies { n: 2 } => enzimos_server_protocol::SmartPreset::Safe,
        Recipe::Stripe | Recipe::Single => enzimos_server_protocol::SmartPreset::Fast,
        _ => fallback,
    }
}

/// Apply target legs, preset, policy, and exclusive folder ownership together.
pub fn apply_target_area_policy(
    area: &mut super::records::Area,
    target_members: Vec<String>,
    target_policy: LayoutPolicy,
    exclusive_folder: String,
) {
    area.legs = target_members;
    area.preset = preset_for_policy(&target_policy, area.preset);
    area.policy = Some(target_policy);
    area.exclusive_folder = Some(exclusive_folder);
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

/// The recipe of a home once it spans `width` disks: one without copies is
/// striped from the second disk on.
pub fn spread(recipe: &Recipe, width: usize) -> Recipe {
    match recipe {
        Recipe::Single if width > 1 => Recipe::Stripe,
        recipe => recipe.clone(),
    }
}

/// A home with an SSD cache opens only on one disk.
pub(super) fn uncached(layout: &super::Layout, home: &str) -> Result<()> {
    require(
        super::writers::cache_attachment_for_home(layout, home).is_none(),
        "This folder uses an SSD cache. Remove the cache first, then change the folder's disks.",
    )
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

    let add_members: Vec<String> = target_members
        .difference(current_members)
        .cloned()
        .collect();
    let remove_members: Vec<String> = current_members
        .difference(target_members)
        .cloned()
        .collect();

    // A fast home may have been set up on one disk.
    let current_recipe = match current_policy.recipe {
        Recipe::Stripe if current_members.len() == 1 => &Recipe::Single,
        ref recipe => recipe,
    };
    let (cur_data, cur_meta) = target_profiles(current_recipe, current_members.len())?;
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

    let profile_changed = cur_data != target_data_profile || cur_meta != target_metadata_profile;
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
    super::failpoint("device-change-after-add")?;
    if plan.rebalance_required {
        if !add_lv_paths.is_empty() && !plan.profile_changed {
            // Same-profile add: run full rebalance without `soft` so existing chunks
            // actually redistribute onto the newly added device(s).
            command(
                "btrfs",
                &["balance", "start", "-d", "-m", "-s", "-f", area_mount],
            )?;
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
        &[
            "inspect-internal",
            "dump-tree",
            "-t",
            "chunk",
            retained_dev_path,
        ],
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
        for tier in &ps.extra_tiers {
            if super::parity::span::tier_lv_name(&ps.home_id, tier.tier_index) == entry.lv_name
                && tier
                    .members
                    .iter()
                    .any(|pm| pm.member_guid == entry.disk_guid || pm.lv_uuid == entry.lv_uuid)
            {
                return true;
            }
        }
    }
    for fm in &layout.fast_mirrors {
        if super::ssd_tier::fast_mirror_lv_name(&fm.home_id) == entry.lv_name
            && (fm.ssd_side.contains(&entry.disk_guid) || fm.hdd_side.contains(&entry.disk_guid))
        {
            return true;
        }
    }
    for ca in &layout.cache_attachments {
        if super::ssd_tier::cache_lv_name(&ca.home_id) == entry.lv_name
            && ca.cache_members.contains(&entry.disk_guid)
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

/// Pure parser for ALL `DEV_ITEM` entries in `btrfs inspect-internal dump-tree -t chunk`.
/// Captures EVERY device registered in the filesystem — including zero-stripe devices
/// that have no `CHUNK_ITEM` stripes yet (Blocker B).
pub fn parse_chunk_tree_dev_items(
    dump_tree: &str,
) -> Result<std::collections::BTreeMap<u64, String>> {
    let mut items = std::collections::BTreeMap::new();
    let mut cur_devid: Option<u64> = None;
    for line in dump_tree.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("item ") {
            require(
                cur_devid.is_none(),
                "incomplete DEV_ITEM entry missing uuid in chunk tree",
            )?;
            if let Some(rest) = trimmed.split(" DEV_ITEM ").nth(1)
                && let Some(id_str) = rest.split(')').next()
            {
                let id = id_str.trim().parse::<u64>().map_err(invalid)?;
                cur_devid = Some(id);
            }
            continue;
        }
        if let Some(id) = cur_devid
            && let Some(uuid_rest) = trimmed
                .strip_prefix("uuid ")
                .or_else(|| trimmed.strip_prefix("dev uuid "))
        {
            let uuid = uuid_rest.split_whitespace().next().unwrap_or("").to_owned();
            require(super::records::guid(&uuid), "malformed DEV_ITEM uuid")?;
            require(
                items.insert(id, uuid).is_none(),
                "duplicate DEV_ITEM in chunk tree",
            )?;
            cur_devid = None;
        }
    }
    require(
        cur_devid.is_none(),
        "incomplete trailing DEV_ITEM entry missing uuid in chunk tree",
    )?;
    require(
        !items.is_empty(),
        "chunk tree contained no DEV_ITEM entries",
    )?;
    Ok(items)
}

/// Pure comparator checking that the complete filesystem device inventory (`actual_dev_items`,
/// including zero-stripe devices) matches the exact expected `(devid -> dev_uuid)` map.
pub fn dev_inventory_matches(
    actual_dev_items: &std::collections::BTreeMap<u64, String>,
    expected_devices: &std::collections::BTreeMap<String, super::records::Device>,
) -> bool {
    let expected: std::collections::BTreeMap<u64, String> = expected_devices
        .values()
        .map(|d| (d.devid, d.uuid.clone()))
        .collect();
    expected.len() == expected_devices.len() && actual_dev_items == &expected
}

/// Verify the COMPLETE Btrfs device inventory (exact devids AND dev UUIDs, including
/// zero-stripe devices!) against BOTH:
/// 1. On-disk `DEV_ITEM`s from `btrfs inspect-internal dump-tree -t chunk` (cold or mounted), AND
/// 2. Live kernel inventory (`btrfs filesystem show --raw` + `/sys/fs/btrfs/<fs_uuid>/devinfo/*`)
///    whenever the area is mounted (Blocker B).
pub fn verify_complete_btrfs_inventory(
    pool: &str,
    layout: &super::Layout,
    area: &super::Area,
    expected_bindings: &std::collections::BTreeMap<String, super::records::Device>,
) -> Result<()> {
    use super::linux::{command, mounted};
    let mut want_paths = BTreeSet::new();
    let mut first_lv = None;
    for guid in &area.legs {
        let m = layout
            .members
            .iter()
            .find(|m| &m.records_guid == guid)
            .ok_or_else(|| invalid("missing member for btrfs inventory check"))?;
        let d = expected_bindings
            .get(guid)
            .ok_or_else(|| invalid("missing device binding for btrfs inventory check"))?;
        let lv = super::activation::lv_path(pool, m, &area.fs_uuid);
        if first_lv.is_none() {
            first_lv = Some(lv.clone());
        }
        want_paths.insert((
            d.devid,
            std::fs::canonicalize(&lv).map_err(super::unavailable)?,
        ));
    }
    let dir = super::activation::path(pool, &area.fs_uuid);
    if mounted(&dir, &area.fs_uuid, 5)? {
        // Mounted: check live kernel inventory (same exact mechanism as topology.rs:299-343).
        let text = command("btrfs", &["filesystem", "show", "--raw", &dir])?;
        let mut got = BTreeSet::new();
        for line in text.lines() {
            let cols: Vec<&str> = line.split_whitespace().collect();
            if cols.first() == Some(&"devid") {
                let devid = cols
                    .get(1)
                    .ok_or_else(|| invalid("missing devid"))?
                    .parse::<u64>()
                    .map_err(invalid)?;
                require(
                    cols.len() == 8 && cols[6] == "path",
                    "incomplete btrfs kernel membership",
                )?;
                require(
                    got.insert((
                        devid,
                        std::fs::canonicalize(cols[7]).map_err(super::unavailable)?,
                    )),
                    "duplicate btrfs kernel membership",
                )?;
            }
        }
        require(
            got == want_paths,
            "mounted btrfs device list does not match expected membership (possible attached zero-stripe or departing device)",
        )?;
        let mut sysfs_ids = BTreeSet::new();
        for entry in std::fs::read_dir(format!("/sys/fs/btrfs/{}/devinfo", area.fs_uuid))
            .map_err(super::unavailable)?
        {
            let entry = entry.map_err(super::unavailable)?;
            let id = entry
                .file_name()
                .to_string_lossy()
                .parse::<u64>()
                .map_err(invalid)?;
            let absent = std::fs::read_to_string(entry.path().join("missing"))
                .map_err(super::unavailable)?;
            require(
                absent.trim() == "0",
                "missing device in mounted btrfs devinfo",
            )?;
            sysfs_ids.insert(id);
        }
        let want_ids: BTreeSet<u64> = expected_bindings.values().map(|d| d.devid).collect();
        require(
            sysfs_ids == want_ids,
            "mounted btrfs sysfs devinfo IDs do not match expected membership",
        )?;
        // Sync before reading on-disk chunk tree so newly added DEV_ITEMs are visible on disk.
        command("btrfs", &["filesystem", "sync", &dir])?;
    }
    // Cold or mounted: verify on-disk chunk tree DEV_ITEMs match exact (devid -> dev_uuid) set!
    let probe_lv = first_lv.ok_or_else(|| invalid("no leg LV for chunk tree inspection"))?;
    let tree = command(
        "btrfs",
        &["inspect-internal", "dump-tree", "-t", "chunk", &probe_lv],
    )?;
    let on_disk = parse_chunk_tree_dev_items(&tree)?;
    require(
        dev_inventory_matches(&on_disk, expected_bindings),
        "on-disk btrfs DEV_ITEM inventory does not match expected membership (attached zero-stripe or departing device present)",
    )?;
    Ok(())
}

/// Reclaim a detached LV strictly through `guard.rs` + `linux::mutate_pv` (Blocker B, R2, R3):
/// validates pool/member VG identity, exact LV name, unique UUID match, non-reference in
/// committed layout & active job, non-attachment in live/on-disk Btrfs DEV_ITEM inventory
/// (including zero-stripe devices!), and verified post-removal absence.
pub fn reclaim_detached_lv_verified(
    pool: &str,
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
    // Blocker B: if this LV corresponds to an area in `layout`, verify it is NOT still
    // attached to that Btrfs filesystem (even as a zero-stripe device!) before reclaiming!
    if let Some(area_uuid) = entry.lv_name.strip_prefix('a')
        && let Some(area) = layout.areas.iter().find(|a| a.fs_uuid == area_uuid)
    {
        verify_complete_btrfs_inventory(pool, layout, area, &area.devices)?;
    }
    let select = format!("lv_uuid={}", entry.lv_uuid);
    let discovered = super::guard::query_lvs_select(&select)?;
    if discovered.is_empty() {
        return Ok(());
    }
    let allowed = BTreeSet::from([entry.disk_guid.clone()]);
    let recorded =
        std::collections::BTreeMap::from([(entry.disk_guid.clone(), entry.lv_uuid.clone())]);
    let removals = super::guard::validate_lv_removal_batch(
        pool,
        &layout.members,
        &allowed,
        &entry.lv_name,
        Some("enz_lv"),
        &recorded,
        &discovered,
        Some(layout),
        active_job,
    )?;
    super::guard::execute_validated_lv_removals(&layout.members, &removals)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::smart_pools::policy::PresetTemplate;

    #[test]
    fn chunk_tree_dev_items_detect_attached_zero_stripe_and_departing_devices() {
        let u1 = "00000000-0000-0000-0000-000000000001";
        let u2 = "00000000-0000-0000-0000-000000000002";
        let u3 = "00000000-0000-0000-0000-000000000003";
        let dump = format!(
            "\
\titem 0 key (DEV_ITEMS DEV_ITEM 1) itemoff 16185 itemsize 98
\t\tdevid 1 total_bytes 536870912 bytes_used 67108864
\t\tuuid {u1}
\titem 1 key (DEV_ITEMS DEV_ITEM 2) itemoff 16087 itemsize 98
\t\tdevid 2 total_bytes 536870912 bytes_used 67108864
\t\tuuid {u2}
\titem 2 key (DEV_ITEMS DEV_ITEM 3) itemoff 15989 itemsize 98
\t\tdevid 3 total_bytes 536870912 bytes_used 0
\t\tuuid {u3}
"
        );
        let items = parse_chunk_tree_dev_items(&dump).unwrap();
        assert_eq!(items.len(), 3);
        let mk = |devid, uuid: &str| crate::storage::smart_pools::records::Device {
            devid,
            uuid: uuid.into(),
            bytes: 536870912,
        };
        // 2-device old map MUST NOT match when zero-stripe devid 3 is attached (prevents false rollback/reclaim)!
        let old_two =
            std::collections::BTreeMap::from([("m1".into(), mk(1, u1)), ("m2".into(), mk(2, u2))]);
        assert!(!dev_inventory_matches(&items, &old_two));
        // Symmetric 2-device target map MUST NOT match while departing devid 1 is still attached!
        let target_two =
            std::collections::BTreeMap::from([("m2".into(), mk(2, u2)), ("m3".into(), mk(3, u3))]);
        assert!(!dev_inventory_matches(&items, &target_two));
        // Exact 3-device map matches!
        let all_three = std::collections::BTreeMap::from([
            ("m1".into(), mk(1, u1)),
            ("m2".into(), mk(2, u2)),
            ("m3".into(), mk(3, u3)),
        ]);
        assert!(dev_inventory_matches(&items, &all_three));
    }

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
        assert_eq!(
            ok_job.recovery_action(),
            RecoveryAction::PublishNewHomeForward
        );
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

        let m1 = BTreeSet::from(["a".to_owned()]);
        for alone in [&fast, &LayoutPolicy::from_template(PresetTemplate::Unsafe)] {
            let target = LayoutPolicy {
                recipe: spread(&alone.recipe, 2),
                ..alone.clone()
            };
            let grow = plan_native_device_change("h1", alone, &m1, &target, &m2).unwrap();
            assert_eq!(grow.target_data_profile, "raid0");
            assert_eq!(grow.target_metadata_profile, "raid1");
        }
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
            active_writer_homes: Default::default(),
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
            fast_mirrors: vec![],
            cache_attachments: vec![],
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
        assert!(reclaim_detached_lv_verified("p", &layout, None, &entry).is_err());

        // Blocker A & R6: per-pool lease allows owning thread to retire writers (`pool_busy_for_others == false`),
        // blocks OTHER threads (`pool_busy_for_others == true`), allows distinct pool, releases on drop.
        let lease_a =
            super::super::acquire_pool_lease("pool-a", "smart-parity-set-create").unwrap();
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

    #[test]
    fn is_lv_referenced_returns_true_for_spanned_parity_extra_tiers() {
        use super::super::policy::{DiskScope, LayoutPolicy, MediaFilter, Recipe};
        use super::super::records::{
            ParityMember, ParitySet, ParitySetState, ParityTier, TierKind,
        };
        let m1 = super::super::tests::member(1);
        let m2 = super::super::tests::member(2);
        let m3 = super::super::tests::member(3);
        let m4 = super::super::tests::member(4);
        let pm = |m: &super::super::Member, tag: &str| ParityMember {
            member_guid: m.records_guid.clone(),
            lv_uuid: format!("lv-{tag}"),
            dm_uuid: format!("dm-{tag}"),
            provided_data_sectors: 1024,
            sector_size: 4096,
            tag_size: 4,
            journal_size: 0,
            verified: true,
        };
        let layout = super::super::Layout {
            writers_active: None,
            active_writer_homes: Default::default(),
            name: "p".into(),
            members: vec![m1.clone(), m2.clone(), m3.clone(), m4.clone()],
            retired: vec![],
            areas: vec![],
            parity_sets: vec![ParitySet {
                home_id: "home01".into(),
                fs_uuid: "00000000-0000-0000-0000-0000000000bb".into(),
                md_uuid: "00000000:00000000:00000000:00000001".into(),
                data_offset_sectors: 4096,
                chunk_bytes: 131072,
                member_bytes: 512 << 20,
                state: ParitySetState::Ready,
                policy: LayoutPolicy {
                    recipe: Recipe::Parity { p: 1 },
                    media: MediaFilter::Any,
                    scope: DiskScope::Auto,
                    cache: None,
                },
                members: vec![
                    pm(&m1, "t0-1"),
                    pm(&m2, "t0-2"),
                    pm(&m3, "t0-3"),
                    pm(&m4, "t0-4"),
                ],
                extra_tiers: vec![ParityTier {
                    tier_index: 1,
                    kind: TierKind::Raid1Mirror,
                    md_uuid: "00000000:00000000:00000000:00000002".into(),
                    devid: 2,
                    data_offset_sectors: 4096,
                    chunk_bytes: 0,
                    member_bytes: 2048 << 20,
                    state: ParitySetState::Ready,
                    members: vec![pm(&m3, "t1-3"), pm(&m4, "t1-4")],
                }],
            }],
            fast_mirrors: vec![],
            cache_attachments: vec![],
            folders: vec![],
        };
        let tier1_lv = super::super::parity::span::tier_lv_name("home01", 1);
        let tier1_m3 = ReclaimEntry {
            disk_guid: m3.records_guid.clone(),
            vg_name: "vg3".into(),
            lv_name: tier1_lv.clone(),
            lv_uuid: "other-uuid".into(),
        };
        assert!(is_lv_referenced(&layout, None, &tier1_m3));

        let tier1_by_uuid = ReclaimEntry {
            disk_guid: "unrelated-disk".into(),
            vg_name: "vg4".into(),
            lv_name: tier1_lv.clone(),
            lv_uuid: "lv-t1-4".into(),
        };
        assert!(is_lv_referenced(&layout, None, &tier1_by_uuid));

        let tier1_non_member = ReclaimEntry {
            disk_guid: m1.records_guid.clone(),
            vg_name: "vg1".into(),
            lv_name: tier1_lv,
            lv_uuid: "unrelated-uuid".into(),
        };
        assert!(!is_lv_referenced(&layout, None, &tier1_non_member));
    }
}
