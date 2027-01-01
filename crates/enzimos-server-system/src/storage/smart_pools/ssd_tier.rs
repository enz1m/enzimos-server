//! Never resume a cache target between CleanHandoff and removal.
//! Preserving stops, bypass and replacement each require separate authorization.

use super::checksums::Notes;
use super::policy::{CacheMode, CachePolicy, DEFAULT_CACHE_BLOCK_BYTES, writeback_cache_enabled};
use super::{Result, invalid, require, unavailable};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

/// Default dm-cache migration threshold in 512 B sectors (1 MiB).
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

/// Durable identity binding for an SSD dm-cache attachment.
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
    /// True only once Finish is durable on all required pool members.
    #[serde(default)]
    pub finish_durable: bool,
    /// Generation-specific LV tag (`ezca-<home12>-g<gen>`) bound at creation for guarded reclaim.
    #[serde(default)]
    pub lv_tag: String,
    /// Exact LV UUIDs (`member_guid -> lv_uuid`) recorded at creation for guarded reclaim.
    #[serde(default)]
    pub cache_lv_uuids: std::collections::BTreeMap<String, String>,
}

impl CacheAttachmentRecord {
    /// Whether every save also went to the origin, so that the cache can go without being read.
    pub(super) fn exclusively_write_through(&self) -> bool {
        match self.ownership {
            CacheOwnership::Attached {
                mode: CacheMode::WriteThrough,
                exclusively_writethrough,
                ..
            } => exclusively_writethrough && self.mode == CacheMode::WriteThrough,
            CacheOwnership::CleanHandoff { .. } | CacheOwnership::Bypassed { .. } => true,
            _ => false,
        }
    }
}

pub fn fast_mirror_lv_name(home_id: &str) -> String {
    let short = &home_id[..home_id.len().min(12)];
    format!("fm{short}")
}

pub fn cache_lv_name(home_id: &str) -> String {
    let short = &home_id[..home_id.len().min(12)];
    format!("ca{short}")
}

pub fn fast_mirror_mount_path(pool: &str, home_id: &str) -> String {
    format!("/run/enzimos-server/pools/{pool}/fm-{home_id}")
}

pub fn fast_mirror_md_path(pool: &str, home_id: &str) -> String {
    let p8 = &pool[..pool.len().min(8)];
    let h8 = &home_id[..home_id.len().min(8)];
    format!("/dev/md/ezfm-{p8}-{h8}")
}

/// md goes on with a check when the service is killed, and the mirror stays
/// closed until it is over.
pub(super) fn stop_leftover_check(pool: &str, fm: &FastMirrorRecord) -> Result<()> {
    let md = fast_mirror_md_path(pool, &fm.home_id);
    if std::path::Path::new(&md).exists()
        && super::parity::reshape::sys(&md, "sync_action")? == "check"
    {
        super::linux::command("mdadm", &["--action=idle", &md])?;
    }
    Ok(())
}

pub fn fast_mirror_integrity_name(pool: &str, home_id: &str, side: &str) -> String {
    let p8 = &pool[..pool.len().min(8)];
    let h8 = &home_id[..home_id.len().min(8)];
    format!("ezfm-{p8}-{h8}-{side}")
}

pub fn cache_dm_name(pool: &str, home_id: &str) -> String {
    let p8 = &pool[..pool.len().min(8)];
    let h8 = &home_id[..home_id.len().min(8)];
    format!("ezc-{p8}-{h8}")
}

pub fn cache_meta_linear_name(pool: &str, home_id: &str) -> String {
    format!("{}-meta", cache_dm_name(pool, home_id))
}

pub fn cache_data_linear_name(pool: &str, home_id: &str) -> String {
    format!("{}-data", cache_dm_name(pool, home_id))
}

pub fn cache_md_path(pool: &str, home_id: &str) -> String {
    format!("/dev/md/{}", cache_dm_name(pool, home_id))
}

pub fn cache_integrity_name(pool: &str, home_id: &str, leg: usize) -> String {
    format!("{}-s{leg}", cache_dm_name(pool, home_id))
}

/// Durable intent job persisted to `pools/{pool}/cache-attach-job` before allocating
/// SSD cache LVs.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CacheAttachJob {
    pub pool: String,
    pub home_id: String,
    pub mode: CacheMode,
    pub cache_members: Vec<String>,
    pub cache_bytes: u64,
    pub block_size_bytes: u32,
    pub journal_mib: u32,
    pub lv_tag: String,
    pub base_txid: String,
    pub base_generation: u64,
    #[serde(default)]
    pub attachment_generation: u64,
    #[serde(default)]
    pub cache_lv_uuids: std::collections::BTreeMap<String, String>,
    #[serde(default)]
    pub decided: bool,
}

/// Phase of a durable `CacheDetachJob` (4-step cleaner drain -> CleanHandoff -> guarded LV reclaim).
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum CacheDetachPhase {
    #[default]
    Draining,
    HandedOff,
    Reclaiming,
}

/// Durable intent job persisted to `pools/{pool}/cache-detach-job` before detaching a cache.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CacheDetachJob {
    pub pool: String,
    pub home_id: String,
    pub attachment_generation: u64,
    pub base_txid: String,
    pub base_generation: u64,
    #[serde(default)]
    pub phase: CacheDetachPhase,
    #[serde(default)]
    pub lv_tag: String,
    #[serde(default)]
    pub cache_members: Vec<String>,
    #[serde(default)]
    pub cache_lv_uuids: std::collections::BTreeMap<String, String>,
    #[serde(default)]
    pub decided: bool,
}

// Durable degraded-writer authority for a 2-SSD mirrored cache RAID1; persisted before degraded writes so a returning peer is fenced.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CacheMirrorAuthority {
    pub attachment_generation: u64,
    pub authoritative_member: String,
    pub fenced_peer_member: String,
    pub degraded_writer_epoch: u64,
}

pub fn cache_authority_path(pool: &str, home_id: &str) -> String {
    format!("pools/{pool}/cache-authority-{home_id}")
}

// True only when superblock proves own slot is active (`Active device 0/1`) and peer slot is `.` (rejects `AA`/`rr`, faulty, spare).
fn is_sole_active_degraded_survivor(examine: &MdExamineInfo) -> bool {
    let Some(role_str) = examine.device_role.strip_prefix("Active device ") else {
        return false;
    };
    let Ok(role) = role_str.trim().parse::<usize>() else {
        return false;
    };
    if role >= 2 {
        return false;
    }
    let bytes = examine.array_state.as_bytes();
    if bytes.len() != 2 {
        return false;
    }
    let self_ch = bytes[role].to_ascii_lowercase();
    let peer_ch = bytes[1 - role].to_ascii_lowercase();
    matches!(self_ch, b'a' | b'r') && peer_ch == b'.'
}

/// Validates a lone surviving SSD of a 2-SSD cache mirror against durable authority or degraded superblock proof; refuses fenced/ambiguous disks.
pub fn validate_cache_mirror_survivor(
    ca: &CacheAttachmentRecord,
    surviving_guid: &str,
    examine: &MdExamineInfo,
    existing_authority: Option<&CacheMirrorAuthority>,
    retired_members: &BTreeSet<String>,
) -> Result<Option<CacheMirrorAuthority>> {
    require(
        ca.cache_members.len() == 2 && ca.cache_members.contains(surviving_guid),
        "validate_cache_mirror_survivor requires a 2-SSD cache and a member survivor",
    )?;
    let expected_uuid = ca
        .cache_array_uuid
        .as_deref()
        .ok_or_else(|| unavailable("missing cache_array_uuid for 2-SSD mirrored cache"))?;
    require(
        examine.array_uuid == expected_uuid,
        &format!(
            "P-12 fence: cache mirror leg {surviving_guid} Array UUID mismatch (got {}, expected {expected_uuid})",
            examine.array_uuid
        ),
    )?;
    let peer_guid = ca
        .cache_members
        .iter()
        .find(|g| g.as_str() != surviving_guid)
        .ok_or_else(|| unavailable("missing peer member in 2-SSD cache record"))?;
    if let Some(auth) = existing_authority
        && auth.attachment_generation == ca.attachment_generation
    {
        require(
            auth.authoritative_member == surviving_guid && auth.fenced_peer_member == *peer_guid,
            &format!(
                "P-12 fence: returning cache SSD {surviving_guid} is not authoritative (authoritative={}, fenced={}); refusing stale replay",
                auth.authoritative_member, auth.fenced_peer_member
            ),
        )?;
        return Ok(None);
    }
    // Unrecorded singleton must prove sole active degraded survivor in its own superblock.
    require(
        is_sole_active_degraded_survivor(examine),
        &format!(
            "P-12 Ambiguous/Stale fence: unrecorded cache SSD singleton {surviving_guid} (role='{}', array_state='{}') is not a sole active degraded survivor; refusing to promote",
            examine.device_role, examine.array_state
        ),
    )?;
    require(
        retired_members.contains(peer_guid),
        &format!(
            "P-12 fence: lone 2-SSD cache leg {surviving_guid} cannot assemble without peer {peer_guid} adjudicated retired or prior durable authority"
        ),
    )?;
    Ok(Some(CacheMirrorAuthority {
        attachment_generation: ca.attachment_generation,
        authoritative_member: surviving_guid.to_owned(),
        fenced_peer_member: peer_guid.clone(),
        degraded_writer_epoch: 1,
    }))
}

/// Runtime health and state for an SSD cache attachment.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct CacheRuntimeStatus {
    pub home_id: String,
    pub mode: CacheMode,
    pub ownership: String,
    pub mounted: bool,
    pub writable: bool,
    pub degraded: bool,
    pub bypassed: bool,
    pub fenced: bool,
    /// No SSD of a write-back cache works.
    #[serde(default)]
    pub failed: bool,
    /// One SSD of a mirrored cache is broken, and the other one still works.
    #[serde(default)]
    pub one_left: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read_error_ssds: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nr_dirty: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_action: Option<String>,
}

/// Outcome of cache boot assembly.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CacheAssembleOutcome {
    Attached { degraded: bool },
    NeedsWriteThroughBypass,
    Bypassed,
    RolledForwardOrigin,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum FastMirrorCreatePhase {
    Allocating,
    Formatting,
    Verifying,
    Assembling,
    Committing,
    Cancelling,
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
    pub ssd_progress: Option<super::parity::ZeroProofProgress>,
    #[serde(default)]
    pub hdd_progress: Option<super::parity::ZeroProofProgress>,
    #[serde(default)]
    pub decided: bool,
}

impl FastMirrorCreateJob {
    pub(super) fn pending(s: &super::Store, pool: &str) -> Result<Option<Self>> {
        let path = format!("pools/{pool}/fast-mirror-create-job");
        if !s.journal.exists(&path)? {
            return Ok(None);
        }
        let job: Option<Self> = s.journal.single(&path)?;
        require(
            job.as_ref().is_none_or(|j| j.pool == pool),
            "wrong Fast mirror pool",
        )?;
        Ok(job)
    }

    pub(super) fn published(&self, layout: &super::Layout) -> bool {
        layout
            .fast_mirrors
            .iter()
            .any(|f| f.home_id == self.home_id)
            || layout.folders.iter().any(|f| f.id == self.folder_id)
    }

    pub(super) fn ready_to_resume(&self, layout: &super::Layout) -> bool {
        self.ssd_side.iter().chain(&self.hdd_side).all(|guid| {
            layout
                .members
                .iter()
                .any(|m| m.records_guid == *guid && super::absence::attached(m))
        })
    }

    pub(super) fn cancellable(&self, layout: &super::Layout) -> bool {
        !self.decided
            && self.phase != FastMirrorCreatePhase::Cancelling
            && !self.published(layout)
            && layout.members.iter().chain(&layout.retired).any(|m| {
                (self.ssd_side.contains(&m.records_guid) || self.hdd_side.contains(&m.records_guid))
                    && super::backend::disconnected(m)
            })
    }

    pub(super) fn resume_cancel(s: &mut super::Store, pool: &str) -> Result<()> {
        if let Some(job) = Self::pending(s, pool)?
            && job.phase == FastMirrorCreatePhase::Cancelling
        {
            let _lease = super::acquire_pool_lease(pool, "cancel-fast-mirror")?;
            let layout = s.verified_layout(pool)?;
            job.finish_cancel(s, &layout)?;
        }
        Ok(())
    }

    // The pool lease spans teardown. Keep the durable cancellation until both
    // reservations are gone so replay cannot start provisioning again.
    pub(super) fn finish_cancel(&self, s: &mut super::Store, layout: &super::Layout) -> Result<()> {
        let pool = &self.pool;
        require(
            self.phase == FastMirrorCreatePhase::Cancelling && !self.published(layout),
            "Fast mirror cancellation is no longer safe",
        )?;
        let absent = s.unlocked(|_| teardown_aborted_fast_mirror(pool, self, layout))?;
        require(
            Self::pending(s, pool)?.as_ref() == Some(self),
            super::PLAN_CHANGED,
        )?;
        // A spare can rejoin before the owner gives it up. Its closed volume
        // still takes space, but is never a mirror in the committed layout.
        for guid in absent {
            let lv = fast_mirror_lv_name(&self.home_id);
            s.journal.replace(
                &format!("pools/{pool}/cancelled-{guid}-{lv}"),
                &self.home_id,
            )?;
        }
        let mut ledger = s.admission_ledger()?;
        ledger
            .fast_mirrors
            .remove(&format!("{pool}:{}:fast-mirror", self.home_id));
        ledger.dedicated_homes.remove(&self.home_id);
        s.save_admission_ledger(&ledger)?;
        s.journal.replace(
            &format!("pools/{pool}/fast-mirror-create-job"),
            &None::<Self>,
        )?;
        super::store::set_cached_pool_pending_job(pool, s.has_active_job(pool)?);
        Ok(())
    }
}

/// Durable identity binding for a FastMirror set.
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub saves_on: Option<super::one_side::OneSide>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_pass: Option<super::first_pass::FirstPass>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub marks: Option<super::checksums::Marks>,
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

/// Strictly tokenizes `dmsetup status` for `dm-cache`, including 4-token `0 <len> cache Fail`.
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
    let policy_args: Vec<String> = tokens[i..pol_end].iter().map(|s| (*s).to_owned()).collect();
    i = pol_end;

    let mode = next(&mut i)
        .ok_or_else(|| invalid("truncated dm-cache status at mode"))?
        .to_owned();
    let check_tok =
        next(&mut i).ok_or_else(|| invalid("truncated dm-cache status at needs_check flag"))?;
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
    /// Whether the kernel stopped using a cache that only holds copies.
    fn gave_up(&self, ca: &CacheAttachmentRecord) -> bool {
        matches!(ca.ownership, CacheOwnership::Attached { .. })
            && ca.exclusively_write_through()
            && match self {
                Self::Fail { .. } => true,
                Self::Active {
                    features,
                    mode,
                    needs_check,
                    ..
                } => features.iter().any(|f| f == "writethrough") && (mode != "rw" || *needs_check),
            }
    }

    /// Verifies the CleanHandoff barrier: healthy `rw`, `cleaner` policy, `metadata2`, expected mode, and `nr_dirty == 0`.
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
                require(
                    mode == "rw",
                    &format!("dm-cache mode is '{mode}' (expected 'rw')"),
                )?;
                require(
                    !*needs_check,
                    "dm-cache metadata flagged needs_check; refusing CleanHandoff",
                )?;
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
                require(
                    mode == "rw",
                    &format!("dm-cache mode is '{mode}' (expected 'rw')"),
                )?;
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

/// Teardown authorization paths; permission to stop never grants permission to reclaim media LVs.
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

/// Central authorization validator for all dm-cache stop and teardown paths.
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
            require(
                *exclusive_unmounted,
                "Path A preserving stop requires exclusive clean unmount",
            )?;
            require(
                *zero_holders,
                "Path A preserving stop requires zero upper holders",
            )?;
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CacheBootAction {
    /// Normal reconstruction through the intact dm-cache stack (authority check first if mirrored).
    ReconstructThroughCache,
    /// Roll forward to origin after CleanHandoff/Bypass; remove any suspended target directly without `dmsetup resume`.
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

/// Build the exact `dmsetup create` / `dmsetup reload` table line for a dm-cache target.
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
    require(
        origin_sectors > 0,
        "dm-cache origin_sectors must be non-zero",
    )?;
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

/// Build `mdadm --create` arguments for a FastMirror set.
/// `--assume-clean` is included only when `zero_proven` is true; otherwise
/// `md` performs the initial mirror sync in the background.
pub fn build_fast_mirror_create_args(
    md_dev: &str,
    ssd_integrity_dev: &str,
    hdd_integrity_dev: &str,
    ssd_exported_sectors: u64,
    hdd_exported_sectors: u64,
    zero_proven: bool,
) -> Result<Vec<String>> {
    require(
        ssd_exported_sectors > 0 && ssd_exported_sectors == hdd_exported_sectors,
        &format!(
            "FastMirror sides must have equal exported data ranges (ssd={ssd_exported_sectors}, hdd={hdd_exported_sectors})"
        ),
    )?;
    let mut args = vec![
        "--create".into(),
        md_dev.into(),
        "--run".into(),
        "--metadata=1.2".into(),
        "--level=1".into(),
        "--raid-devices=2".into(),
        "--bitmap=internal".into(),
    ];
    if zero_proven {
        args.push("--assume-clean".into());
    }
    args.push(ssd_integrity_dev.into());
    args.push("--write-mostly".into());
    args.push(hdd_integrity_dev.into());
    Ok(args)
}

/// Build `mdadm --manage --add` args for FastMirror replacement rebuild (never uses `--assume-clean`).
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
        require(
            n > 0,
            &format!("unexpected EOF during O_DIRECT zero-proof on {dev}"),
        )?;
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

fn fast_mirror_fs_label(home_id: &str) -> String {
    format!("ezfm-{}", &home_id[..home_id.len().min(12)])
}

// Adopts existing Btrfs after a crash before persisting `job.fs_uuid` only if its label matches; refuses foreign/corrupt fs.
fn classify_fast_mirror_fs_probe(
    fs_type: Option<&str>,
    fs_uuid: Option<&str>,
    expected_label: &str,
    actual_label: Option<&str>,
) -> Result<Option<String>> {
    match fs_type.map(str::trim).filter(|s| !s.is_empty()) {
        None => Ok(None),
        Some("btrfs") => {
            let uuid = fs_uuid
                .map(str::trim)
                .filter(|s| super::records::guid(s))
                .ok_or_else(|| {
                    invalid("FastMirror btrfs probe found invalid UUID; manual recovery required")
                })?;
            require(
                actual_label.map(str::trim) == Some(expected_label),
                "existing btrfs filesystem on FastMirror md device does not match this job; manual recovery required",
            )?;
            Ok(Some(uuid.to_owned()))
        }
        Some(other) => Err(invalid(format!(
            "unexpected filesystem '{other}' on FastMirror md device; manual recovery required"
        ))),
    }
}

/// Output of `provision_fast_mirror_home` needed to commit canonical `FastMirrorRecord` + `Folder`.
pub struct ProvisionedFastMirror {
    pub record: FastMirrorRecord,
    pub subvolume_id: u64,
    pub subvolume_uuid: String,
    pub mount_dir: String,
}

/// Provisions or resumes a FastMirror home (LVs, optional side RAID0 with 4096K data-offset, dm-integrity, md RAID1 with write-mostly HDD, Btrfs).
pub fn provision_fast_mirror_home(
    pool: &str,
    job: &mut FastMirrorCreateJob,
    members: &[super::Member],
    mut on_job: impl FnMut(&FastMirrorCreateJob) -> Result<()>,
) -> Result<ProvisionedFastMirror> {
    require(
        !job.ssd_side.is_empty() && !job.hdd_side.is_empty(),
        "FastMirror requires non-empty SSD and HDD sides",
    )?;
    let lv_name = fast_mirror_lv_name(&job.home_id);
    let (_aligned_side, ssd_leg_bytes, hdd_leg_bytes) = super::preview::fast_mirror_leg_bytes(
        job.side_bytes,
        job.ssd_side.len(),
        job.hdd_side.len(),
    )
    .ok_or_else(|| {
        invalid("FastMirror sideBytes must be an extent-aligned size within supported bounds")
    })?;

    let ensure_lv = |g: &str, leg_bytes: u64, side_label: &str| -> Result<String> {
        let m = members
            .iter()
            .find(|m| m.records_guid == g)
            .ok_or_else(|| invalid(format!("unknown FastMirror {side_label} member {g}")))?;
        let vg_name = super::provision::vg(pool, m);
        let lv_path = format!("/dev/{vg_name}/{lv_name}");
        if Path::new(&lv_path).try_exists().map_err(unavailable)? {
            let tags = super::linux::lvm("lvs", &["--noheadings", "-o", "lv_tags", &lv_path])?;
            require(
                tags.split(',').any(|t| t.trim() == job.lv_tag),
                &format!("refusing to reuse unexplained pre-existing FastMirror LV '{lv_path}'"),
            )?;
            return Ok(lv_path);
        }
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
        Ok(lv_path)
    };

    let mut ssd_lvs = Vec::with_capacity(job.ssd_side.len());
    for g in &job.ssd_side {
        ssd_lvs.push(ensure_lv(g, ssd_leg_bytes, "SSD")?);
    }

    let mut hdd_lvs = Vec::with_capacity(job.hdd_side.len());
    for g in &job.hdd_side {
        hdd_lvs.push(ensure_lv(g, hdd_leg_bytes, "HDD")?);
    }

    let ensure_side_backing = |lvs: &[String], side_tag: &str| -> Result<String> {
        if lvs.len() == 1 {
            return Ok(lvs[0].clone());
        }
        let r0 = fast_mirror_side_md_path(pool, &job.home_id, side_tag);
        if Path::new(&r0).try_exists().map_err(unavailable)? {
            return Ok(r0);
        }
        // On resume after reboot, try assembling the existing RAID0 from the job's LVs first.
        let mut assemble_args: Vec<String> = vec!["--assemble".into(), r0.clone()];
        assemble_args.extend(lvs.iter().cloned());
        let assemble_refs: Vec<&str> = assemble_args.iter().map(String::as_str).collect();
        if super::linux::command("mdadm", &assemble_refs).is_ok()
            && Path::new(&r0).try_exists().map_err(unavailable)?
        {
            return Ok(r0);
        }
        let n_str = lvs.len().to_string();
        let mut args = vec![
            "--create".into(),
            r0.clone(),
            "--run".into(),
            "--metadata=1.2".into(),
            "--level=0".into(),
            format!("--raid-devices={n_str}"),
            "--chunk=128".into(),
            "--data-offset=4096K".into(),
        ];
        args.extend(lvs.iter().cloned());
        let refs: Vec<&str> = args.iter().map(String::as_str).collect();
        super::linux::command("mdadm", &refs)?;
        Ok(r0)
    };

    let ssd_backing = ensure_side_backing(&ssd_lvs, "s")?;
    let hdd_backing = ensure_side_backing(&hdd_lvs, "h")?;

    let ssd_backing_sectors: u64 = super::linux::command("blockdev", &["--getsz", &ssd_backing])?
        .trim()
        .parse()
        .map_err(|_| invalid("unreadable SSD backing sector count"))?;
    let hdd_backing_sectors: u64 = super::linux::command("blockdev", &["--getsz", &hdd_backing])?
        .trim()
        .parse()
        .map_err(|_| invalid("unreadable HDD backing sector count"))?;
    require(
        ssd_backing_sectors > 0 && ssd_backing_sectors == hdd_backing_sectors,
        &format!(
            "FastMirror backing devices must have equal sector counts (ssd={ssd_backing_sectors}, hdd={hdd_backing_sectors})"
        ),
    )?;

    if job.phase == FastMirrorCreatePhase::Allocating {
        job.phase = FastMirrorCreatePhase::Formatting;
        on_job(job)?;
    }

    // Format (if not already formatted & persisted) and open journaled dm-integrity on both sides.
    let j_bytes = (u64::from(job.journal_mib) << 20).to_string();
    let ssd_int = fast_mirror_integrity_name(pool, &job.home_id, "ssd");
    let hdd_int = fast_mirror_integrity_name(pool, &job.home_id, "hdd");
    let ssd_map = format!("/dev/mapper/{ssd_int}");
    let hdd_map = format!("/dev/mapper/{hdd_int}");

    let format_or_open = |backing: &str,
                          name: &str,
                          map_path: &str,
                          existing: &mut Option<super::parity::ZeroProofProgress>|
     -> Result<bool> {
        let already_formatted = existing.as_ref().is_some_and(|p| p.size_bytes > 0);
        if !already_formatted {
            if Path::new(map_path).try_exists().map_err(unavailable)? {
                super::linux::command("integritysetup", &["close", name])?;
            }
            super::linux::command(
                "integritysetup",
                &[
                    "format",
                    "--batch-mode",
                    "--no-wipe",
                    "--integrity",
                    "crc32c",
                    "--sector-size",
                    "4096",
                    "--journal-size",
                    &j_bytes,
                    "--interleave-sectors",
                    &super::parity::INTERLEAVE_SECTORS.to_string(),
                    backing,
                ],
            )?;
            super::linux::command("blockdev", &["--flushbufs", backing])?;
        }
        // The first pass reads all of the SSD side and writes all of the HDD
        // side, so only the SSD side needs checksums for its old content.
        let hdd = map_path == hdd_map;
        if !Path::new(map_path).try_exists().map_err(unavailable)? {
            open_integrity(backing, name, !hdd)?;
        }
        if !already_formatted {
            if hdd {
                super::first_pass::erase_ends(map_path)?;
                // Anything that looked at the disk before that got an error, and
                // the device counts them until it is closed.
                let _ = super::linux::command("udevadm", &["settle", "--timeout=10"]);
                super::linux::command("integritysetup", &["close", name])?;
                open_integrity(backing, name, false)?;
            } else {
                // md reads this side first, and an SSD can still hold the file
                // system of an earlier folder.
                super::first_pass::erase_ends(map_path)?;
            }
            let size_bytes: u64 = super::linux::command("blockdev", &["--getsize64", map_path])?
                .trim()
                .parse()
                .map_err(|_| invalid(format!("unreadable integrity size on {map_path}")))?;
            *existing = Some(super::parity::ZeroProofProgress {
                lv_uuid: backing.to_owned(),
                dm_uuid: name.to_owned(),
                size_bytes,
                wiped: 0,
                next_offset: 0,
                verified: false,
                front: None,
            });
            return Ok(true);
        }
        Ok(false)
    };

    if format_or_open(&ssd_backing, &ssd_int, &ssd_map, &mut job.ssd_progress)? {
        on_job(job)?;
    }
    if format_or_open(&hdd_backing, &hdd_int, &hdd_map, &mut job.hdd_progress)? {
        on_job(job)?;
    }

    let ssd_sectors: u64 = super::linux::command("blockdev", &["--getsz", &ssd_map])?
        .trim()
        .parse()
        .map_err(|_| invalid("unreadable SSD integrity sector count"))?;
    let hdd_sectors: u64 = super::linux::command("blockdev", &["--getsz", &hdd_map])?
        .trim()
        .parse()
        .map_err(|_| invalid("unreadable HDD integrity sector count"))?;
    require(
        ssd_sectors > 0 && ssd_sectors == hdd_sectors,
        &format!(
            "FastMirror sides must have equal exported data ranges (ssd={ssd_sectors}, hdd={hdd_sectors})"
        ),
    )?;
    if job.exported_sectors != Some(ssd_sectors)
        || matches!(
            job.phase,
            FastMirrorCreatePhase::Formatting | FastMirrorCreatePhase::Verifying
        )
    {
        job.exported_sectors = Some(ssd_sectors);
        job.phase = FastMirrorCreatePhase::Assembling;
        on_job(job)?;
    }

    // Create (or assemble on resume) md RAID1 with --write-mostly on HDD side, --bitmap=internal, write_behind=0.
    // Without --assume-clean, md performs initial mirror sync in the kernel background alongside dm-integrity recalculation.
    let md_path = fast_mirror_md_path(pool, &job.home_id);
    if !Path::new(&md_path).try_exists().map_err(unavailable)? {
        let mut assembled = false;
        if let Some(ref want_uuid) = job.md_uuid {
            let uuid_arg = format!("--uuid={want_uuid}");
            if super::linux::command(
                "mdadm",
                &["--assemble", &md_path, &uuid_arg, &ssd_map, &hdd_map],
            )
            .is_ok()
                && Path::new(&md_path).try_exists().map_err(unavailable)?
            {
                assembled = true;
            }
        }
        if !assembled {
            let md_args = build_fast_mirror_create_args(
                &md_path,
                &ssd_map,
                &hdd_map,
                ssd_sectors,
                hdd_sectors,
                false,
            )?;
            let md_refs: Vec<&str> = md_args.iter().map(String::as_str).collect();
            super::linux::command("mdadm", &md_refs)?;
        }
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
        &format!(
            "FastMirror write_behind backlog must be 0 (got '{}')",
            wb.trim()
        ),
    )?;
    let detail = super::linux::command("mdadm", &["--detail", "--export", &md_path])?;
    let md_uuid = detail
        .lines()
        .find_map(|l| l.strip_prefix("MD_UUID="))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| unavailable("missing MD_UUID on FastMirror array"))?
        .to_owned();
    if job.md_uuid.as_deref() != Some(md_uuid.as_str()) {
        job.md_uuid = Some(md_uuid.clone());
        on_job(job)?;
    }

    // Create btrfs (-d single -m dup, block-group-tree, squota) if not already formatted on resume.
    // Probe blkid first so a power cut between mkfs.btrfs and persisting job.fs_uuid adopts our filesystem cleanly.
    let fs_label = fast_mirror_fs_label(&job.home_id);
    let fs_uuid = if let Some(ref existing_fs) = job.fs_uuid {
        existing_fs.clone()
    } else {
        let probed_type =
            super::linux::command("blkid", &["-s", "TYPE", "-o", "value", &md_path]).ok();
        let probed_uuid =
            super::linux::command("blkid", &["-s", "UUID", "-o", "value", &md_path]).ok();
        let probed_label =
            super::linux::command("blkid", &["-s", "LABEL", "-o", "value", &md_path]).ok();
        let adopted = classify_fast_mirror_fs_probe(
            probed_type.as_deref(),
            probed_uuid.as_deref(),
            &fs_label,
            probed_label.as_deref(),
        )?;
        let uuid = if let Some(uuid) = adopted {
            uuid
        } else {
            super::linux::command(
                "mkfs.btrfs",
                &[
                    "-q",
                    "-L",
                    &fs_label,
                    "-O",
                    "block-group-tree,squota",
                    "-d",
                    "single",
                    "-m",
                    "dup",
                    &md_path,
                ],
            )?;
            let uuid = super::linux::command("blkid", &["-s", "UUID", "-o", "value", &md_path])?
                .trim()
                .to_owned();
            require(
                super::records::guid(&uuid),
                &format!("invalid FastMirror btrfs UUID '{uuid}'"),
            )?;
            uuid
        };
        job.fs_uuid = Some(uuid.clone());
        on_job(job)?;
        uuid
    };
    let mount_dir = fast_mirror_mount_path(pool, &job.home_id);
    if !super::linux::mounted(&mount_dir, &fs_uuid, 5)? {
        super::activation::mount_point(&mount_dir)?;
        super::linux::command(
            "mount",
            &[
                "-t",
                "btrfs",
                "-o",
                "nodev,nosuid,noexec",
                &md_path,
                &mount_dir,
            ],
        )?;
    }
    let subvol_path = format!("{mount_dir}/f{}", job.folder_id);
    if !Path::new(&subvol_path).try_exists().map_err(unavailable)? {
        super::linux::command("btrfs", &["subvolume", "create", &subvol_path])?;
        super::linux::command("btrfs", &["filesystem", "sync", &mount_dir])?;
    }
    let (subvolume_id, subvolume_uuid) = super::folders::identity(&subvol_path)?
        .ok_or_else(|| invalid("unreadable FastMirror folder subvolume"))?;
    job.subvolume_id = Some(subvolume_id);
    job.subvolume_uuid = Some(subvolume_uuid.clone());
    job.phase = FastMirrorCreatePhase::Committing;
    on_job(job)?;

    Ok(ProvisionedFastMirror {
        record: FastMirrorRecord {
            home_id: job.home_id.clone(),
            ssd_side: job.ssd_side.iter().cloned().collect(),
            hdd_side: job.hdd_side.iter().cloned().collect(),
            md_uuid,
            fs_uuid,
            exported_sectors: ssd_sectors,
            degraded_writer_epoch: false,
            saves_on: None,
            first_pass: Some(super::first_pass::FirstPass::new()),
            marks: None,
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
    /// What was saved before a power cut is read before it opens by itself.
    #[serde(default)]
    pub rereading: bool,
    #[serde(flatten)]
    rebuild: super::telemetry::Rebuild,
    /// Percent of the first pass that makes both sides equal, or of the one
    /// after a power cut. All files are on both sides meanwhile.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_pass: Option<u64>,
    #[serde(default)]
    pub faster_after_restart: bool,
    /// The disks of the missing side, if they were left out for being slow.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slow_disk: Option<String>,
    /// The disks of the sides that can't be read, while the owner is asked.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub unreadable: Vec<String>,
    /// Keeping the only copy that can be kept loses newer files.
    #[serde(default)]
    pub loses_newer: bool,
    /// The last attempt to make the missing side again on its own disks failed.
    #[serde(default)]
    pub rebuild_failed: bool,
    /// A new disk is being made ready or gets the files.
    #[serde(default)]
    pub new_disk: bool,
    /// Percent of erasing and checking the new disk, before any file is
    /// copied to it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preparing: Option<u64>,
    pub failures_tolerated: u8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub missing_side: Option<String>,
    /// The server has to restart before the missing side can be replaced.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub restart_first: bool,
    /// The disks of the missing side are connected, so it can be rebuilt on
    /// them.
    #[serde(default)]
    pub rebuild_in_place: bool,
    /// The copies the owner may keep when the two do not match.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub keep_sides: Vec<String>,
    /// The only connected copy, when the missing one can be newer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub older_copy: Option<OlderCopy>,
    /// The disks with the newer files, after the owner opened the older copy.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub newer_copy: Option<NewerCopy>,
    /// They are connected again.
    #[serde(default)]
    pub newer_connected: bool,
    /// The only side that takes saves, because somebody chose that.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub saves_on: Option<String>,
    /// Rebuilt after such saves, and both copies were not compared since.
    #[serde(default)]
    pub unchecked: bool,
    /// The disks of the other side. They are connected but take no more
    /// writes, so nothing can be saved until they are gone.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub refusing: Vec<String>,
    /// The disks of the side that stopped working while they were connected.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stopped: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_action: Option<String>,
}

/// A copy that the owner has to open explicitly, because newer files are or
/// may be on the missing disk.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct OlderCopy {
    pub side: String,
    pub certain: bool,
}

/// Durable writer-epoch authority persisted before degraded writable assembly so a returning peer cannot split-brain.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FastMirrorAuthority {
    /// `"ssd"` or `"hdd"` — the ONLY side authorized to serve degraded writes.
    pub authoritative_side: String,
    /// Member GUIDs of the fenced (missing/stale) peer side.
    pub fenced_peer_members: Vec<String>,
    /// Monotonic epoch recorded when degraded writable assembly is authorized.
    pub degraded_writer_epoch: u64,
    #[serde(default)]
    pub md_uuid: String,
    #[serde(default)]
    pub authoritative_members: Vec<String>,
}

pub fn fast_mirror_authority_path(pool: &str, home_id: &str) -> String {
    format!("pools/{pool}/fast-mirror-authority-{home_id}")
}

/// Parsed subset of `mdadm --examine <dev>` used for read-only freshness checks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MdExamineInfo {
    pub array_uuid: String,
    pub events: u64,
    pub state: String,
    pub array_state: String,
    pub device_role: String,
    /// When the side was last written, as mdadm prints it.
    pub updated: String,
    /// This side is the target of a rebuild that did not finish.
    pub rebuilding: bool,
}

impl MdExamineInfo {
    fn ran_alone(&self, side: &str) -> bool {
        self.array_state == if side == "ssd" { "A." } else { ".A" }
    }

    fn ran_together(&self) -> bool {
        matches!(self.array_state.to_ascii_lowercase().as_str(), "aa" | "rr")
    }

    fn whole(&self) -> bool {
        !self.rebuilding && self.device_role.starts_with("Active")
    }
}

pub fn parse_md_examine(out: &str) -> Result<MdExamineInfo> {
    let mut array_uuid = None;
    let mut events = None;
    let mut state = None;
    let mut array_state = None;
    let mut device_role = None;
    let mut updated = None;
    let mut rebuilding = false;
    for line in out.lines() {
        let Some((k, v)) = line.split_once(':') else {
            continue;
        };
        let key = k.trim();
        let val = v.trim();
        match key {
            "Array UUID" => array_uuid = Some(val.to_owned()),
            "Events" => {
                events = val
                    .split_whitespace()
                    .next()
                    .and_then(|n| n.parse::<u64>().ok());
            }
            "State" => state = Some(val.to_owned()),
            "Array State" => {
                array_state = val.split_whitespace().next().map(str::to_owned);
            }
            "Device Role" => device_role = Some(val.to_owned()),
            "Update Time" => updated = Some(val.to_owned()),
            "Recovery Offset" => rebuilding = true,
            _ => {}
        }
    }
    Ok(MdExamineInfo {
        array_uuid: array_uuid.ok_or_else(|| invalid("mdadm --examine missing Array UUID"))?,
        events: events.ok_or_else(|| invalid("mdadm --examine missing Events"))?,
        state: state.unwrap_or_default(),
        array_state: array_state.unwrap_or_default(),
        device_role: device_role.unwrap_or_default(),
        updated: updated.unwrap_or_default(),
        rebuilding,
    })
}

/// Result of read-only authority evaluation before writable FastMirror assembly.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum P12Verdict {
    /// Both sides are present, clean, match the expected md UUID, have equal Events,
    /// active-active array state, and no degraded writer authority fences either side.
    HealthyMatch,
    /// Only one side is present, matches the expected md UUID, and is not fenced by
    /// a prior degraded writer authority on the opposite side.
    DegradedSingleSide { side: String },
    /// A returning or divergent side is stale relative to the authoritative side.
    /// Must NEVER be silently assembled as a current mirror member.
    StaleSide {
        authoritative_side: String,
        stale_side: String,
        reason: String,
    },
    /// Only the fenced/stale peer side is present while the authoritative side is absent.
    /// Must NEVER be assembled writable (prevents alternating-side split-brain).
    FencedPeer {
        authoritative_side: String,
        present_side: String,
        reason: String,
    },
    /// Ambiguous or corrupt state (UUID mismatch, both dirty, unreadable state).
    /// Must stay offline pending read-only overlay inspection and owner adjudication.
    Ambiguous { reason: String },
}

/// True when `auth` fenced a peer whose member GUIDs were already replaced in `fm` (handles crash between commit and clear).
pub fn authority_superseded_by_layout(auth: &FastMirrorAuthority, fm: &FastMirrorRecord) -> bool {
    !auth.fenced_peer_members.is_empty()
        && auth
            .fenced_peer_members
            .iter()
            .all(|g| !fm.ssd_side.contains(g) && !fm.hdd_side.contains(g))
}

/// Pure freshness/authority check over read-only `mdadm --examine` metadata and durable writer authority.
/// Without `seen_together`, a lone side cannot be proved current; only the owner can open an older copy.
pub fn evaluate_p12_authority(
    ssd: Option<&MdExamineInfo>,
    hdd: Option<&MdExamineInfo>,
    expected_md_uuid: &str,
    authority: Option<&FastMirrorAuthority>,
    seen_together: bool,
) -> P12Verdict {
    let clean_state = |s: &str| s.to_ascii_lowercase().contains("clean");
    let active_state = |s: &str| s.to_ascii_lowercase().contains("active");
    match (ssd, hdd) {
        (Some(s), Some(h)) => {
            if s.array_uuid != expected_md_uuid || h.array_uuid != expected_md_uuid {
                return P12Verdict::Ambiguous {
                    reason: format!(
                        "FastMirror md UUID mismatch (expected {expected_md_uuid}, ssd={}, hdd={})",
                        s.array_uuid, h.array_uuid
                    ),
                };
            }
            // Only this side was written while the two ran apart. The other
            // one is stale even if its counts look equal, and stays closed.
            if let Some(auth) = authority {
                return P12Verdict::DegradedSingleSide {
                    side: auth.authoritative_side.clone(),
                };
            }
            // md writes its two superblocks one after the other, so a power cut
            // between them leaves the counts one apart. Neither side ran alone
            // while both still list their partner. md accepts this gap and
            // copies what its bitmap marks.
            if s.events.abs_diff(h.events) == 1 && s.ran_together() && h.ran_together() {
                return P12Verdict::HealthyMatch;
            }
            if s.events != h.events {
                let (auth_side, stale_side, newer, older) = if s.events > h.events {
                    ("ssd", "hdd", s, h)
                } else {
                    ("hdd", "ssd", h, s)
                };
                // md records a missing partner before it accepts a write
                // without it. The newer side did, the older one never did, so
                // only the newer one ran alone.
                if newer.ran_alone(auth_side) && older.ran_together() {
                    return P12Verdict::DegradedSingleSide {
                        side: auth_side.to_owned(),
                    };
                }
                return P12Verdict::StaleSide {
                    authoritative_side: auth_side.to_owned(),
                    stale_side: stale_side.to_owned(),
                    reason: format!(
                        "FastMirror P-12 event divergence (ssd events={}, hdd events={}); {stale_side} side is stale and cannot be silently assembled",
                        s.events, h.events
                    ),
                };
            }
            let both_clean = clean_state(&s.state) && clean_state(&h.state);
            let both_active = active_state(&s.state) && active_state(&h.state);
            if !both_clean && !both_active {
                return P12Verdict::Ambiguous {
                    reason: format!(
                        "FastMirror P-12 unclean state on return (ssd='{}', hdd='{}'); keeping offline for read-only overlay inspection",
                        s.state, h.state
                    ),
                };
            }
            if !s.ran_together() || !h.ran_together() {
                return P12Verdict::Ambiguous {
                    reason: format!(
                        "FastMirror P-12 non-full array state (ssd='{}', hdd='{}'); keeping offline for adjudication",
                        s.array_state, h.array_state
                    ),
                };
            }
            P12Verdict::HealthyMatch
        }
        (Some(s), None) => {
            if s.array_uuid != expected_md_uuid {
                return P12Verdict::Ambiguous {
                    reason: format!(
                        "FastMirror SSD side UUID mismatch (expected {expected_md_uuid}, got {})",
                        s.array_uuid
                    ),
                };
            }
            if let Some(auth) = authority {
                if auth.authoritative_side != "ssd" {
                    return P12Verdict::FencedPeer {
                        authoritative_side: auth.authoritative_side.clone(),
                        present_side: "ssd".into(),
                        reason: format!(
                            "FastMirror SSD side is fenced by degraded writer epoch {} on {}; refusing alternating-side writable assembly",
                            auth.degraded_writer_epoch, auth.authoritative_side
                        ),
                    };
                }
            } else if !s.ran_alone("ssd") || !seen_together {
                return P12Verdict::Ambiguous {
                    reason: "the HDD side of the FastMirror is missing and may hold newer files"
                        .into(),
                };
            }
            P12Verdict::DegradedSingleSide { side: "ssd".into() }
        }
        (None, Some(h)) => {
            if h.array_uuid != expected_md_uuid {
                return P12Verdict::Ambiguous {
                    reason: format!(
                        "FastMirror HDD side UUID mismatch (expected {expected_md_uuid}, got {})",
                        h.array_uuid
                    ),
                };
            }
            if let Some(auth) = authority {
                if auth.authoritative_side != "hdd" {
                    return P12Verdict::FencedPeer {
                        authoritative_side: auth.authoritative_side.clone(),
                        present_side: "hdd".into(),
                        reason: format!(
                            "FastMirror HDD side is fenced by degraded writer epoch {} on {}; refusing alternating-side writable assembly",
                            auth.degraded_writer_epoch, auth.authoritative_side
                        ),
                    };
                }
            } else if !h.ran_alone("hdd") || !seen_together {
                return P12Verdict::Ambiguous {
                    reason: "the SSD side of the FastMirror is missing and may hold newer files"
                        .into(),
                };
            }
            P12Verdict::DegradedSingleSide { side: "hdd".into() }
        }
        (None, None) => P12Verdict::Ambiguous {
            reason: "both FastMirror sides are missing".into(),
        },
    }
}

/// Snapshot of a single `/sys/block/<md>/md/dev-*` sysfs entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MdMemberSysfs {
    pub kname: String,
    pub slot: String,
    pub state: String,
}

pub fn read_md_members(md_kname: &str) -> Result<Vec<MdMemberSysfs>> {
    let dir = format!("/sys/block/{md_kname}/md");
    let mut out = Vec::new();
    for entry in std::fs::read_dir(&dir).map_err(unavailable)? {
        let entry = entry.map_err(unavailable)?;
        let fname = entry.file_name().to_string_lossy().into_owned();
        if let Some(kname) = fname.strip_prefix("dev-") {
            let base = entry.path();
            let slot = std::fs::read_to_string(base.join("slot"))
                .unwrap_or_default()
                .trim()
                .to_owned();
            let state = std::fs::read_to_string(base.join("state"))
                .unwrap_or_default()
                .trim()
                .to_owned();
            out.push(MdMemberSysfs {
                kname: kname.to_owned(),
                slot,
                state,
            });
        }
    }
    Ok(out)
}

/// Requires a degraded 2-slot RAID1 with the opposite side active/in-sync, 0 spares, and the target side missing.
pub fn validate_replace_preconditions(
    degraded: &str,
    raid_disks: &str,
    side: &str,
    members: &[MdMemberSysfs],
    surviving_dm_kname: &str,
    requested_dm_kname: Option<&str>,
) -> Result<()> {
    require(
        raid_disks.trim() == "2",
        &format!(
            "FastMirror must be a 2-slot RAID1 before replacement (raid_disks='{}')",
            raid_disks.trim()
        ),
    )?;
    require(
        degraded.trim() == "1",
        &format!(
            "FastMirror is not degraded (degraded='{}'); refusing side replacement on a healthy or offline array",
            degraded.trim()
        ),
    )?;
    // A failed side has no slot either.
    let has_spare = members.iter().any(|m| {
        let is = |flag| m.state.split(',').any(|tok| tok.trim() == flag);
        is("spare") || m.slot == "none" && !is("faulty")
    });
    require(
        !has_spare,
        "FastMirror already has a spare or rebuilding device; wait for active rebuild instead of adding another",
    )?;
    let active_in_sync: Vec<&MdMemberSysfs> = members
        .iter()
        .filter(|m| {
            (m.slot == "0" || m.slot == "1")
                && m.state.split(',').any(|tok| tok.trim() == "in_sync")
                && !m.state.split(',').any(|tok| tok.trim() == "faulty")
        })
        .collect();
    require(
        active_in_sync.len() == 1,
        &format!(
            "FastMirror expected exactly 1 active in-sync surviving side before replacement (found {})",
            active_in_sync.len()
        ),
    )?;
    require(
        active_in_sync[0].kname == surviving_dm_kname,
        &format!(
            "FastMirror surviving side mismatch for replacing '{side}' (expected active '{surviving_dm_kname}', found '{}')",
            active_in_sync[0].kname
        ),
    )?;
    if let Some(req_k) = requested_dm_kname {
        require(
            !active_in_sync.iter().any(|m| m.kname == req_k),
            &format!("FastMirror requested '{side}' side ({req_k}) is already active in-sync"),
        )?;
    }
    Ok(())
}

/// Verifies rebuilt member device, active slot, `in_sync`, HDD `write_mostly`, `degraded == 0`, idle sync, and 0 backlog.
pub fn verify_rebuilt_member(
    degraded: &str,
    sync_action: &str,
    backlog: &str,
    members: &[MdMemberSysfs],
    target_dm_kname: &str,
    expect_write_mostly: bool,
) -> Result<()> {
    require(
        degraded.trim() == "0",
        &format!(
            "FastMirror still degraded after rebuild (degraded='{}')",
            degraded.trim()
        ),
    )?;
    require(
        sync_action.trim() == "idle",
        &format!(
            "FastMirror sync_action must be idle after rebuild (got '{}')",
            sync_action.trim()
        ),
    )?;
    require(
        backlog.trim() == "0",
        &format!(
            "FastMirror write_behind backlog must be 0 after rebuild (got '{}')",
            backlog.trim()
        ),
    )?;
    let target = members
        .iter()
        .find(|m| m.kname == target_dm_kname)
        .ok_or_else(|| {
            invalid(format!(
                "replacement device '{target_dm_kname}' is not present in parent FastMirror md array"
            ))
        })?;
    require(
        target.slot == "0" || target.slot == "1",
        &format!(
            "replacement device '{target_dm_kname}' remained a spare (slot='{}') instead of joining an active RAID1 slot",
            target.slot
        ),
    )?;
    let toks: Vec<&str> = target.state.split(',').map(str::trim).collect();
    require(
        toks.contains(&"in_sync") && !toks.contains(&"spare") && !toks.contains(&"faulty"),
        &format!(
            "replacement device '{target_dm_kname}' is not in_sync (state='{}')",
            target.state
        ),
    )?;
    if expect_write_mostly {
        require(
            toks.contains(&"write_mostly"),
            &format!(
                "HDD replacement device '{target_dm_kname}' is missing required write_mostly flag (state='{}')",
                target.state
            ),
        )?;
    }
    let active_in_sync = members
        .iter()
        .filter(|m| {
            (m.slot == "0" || m.slot == "1")
                && m.state.split(',').any(|t| t.trim() == "in_sync")
                && !m
                    .state
                    .split(',')
                    .any(|t| t.trim() == "spare" || t.trim() == "faulty")
        })
        .count();
    require(
        active_in_sync == 2,
        &format!(
            "FastMirror expected 2 active in_sync members after rebuild (found {active_in_sync})"
        ),
    )?;
    Ok(())
}

pub(super) fn other_side(side: &str) -> &'static str {
    if side == "ssd" { "hdd" } else { "ssd" }
}

/// Whether a replacement rebuilds `side` on the disks it is on now, rather
/// than on others.
pub fn rebuilds_in_place(
    fm: &FastMirrorRecord,
    side: &str,
    replacement: &BTreeSet<String>,
) -> Result<bool> {
    let current = if side == "ssd" {
        &fm.ssd_side
    } else {
        &fm.hdd_side
    };
    require(
        replacement == current || replacement.is_disjoint(current),
        "rebuild this side on all of its own disks, or on other disks only",
    )?;
    Ok(replacement == current)
}

/// Live pre-mutation check called by both Plan and Submit of `smart-fast-mirror-replace`.
pub fn verify_degraded_fast_mirror_for_replace(
    pool: &str,
    fm: &FastMirrorRecord,
    side: &str,
    lose_newer: bool,
) -> Result<()> {
    let md_path = fast_mirror_md_path(pool, &fm.home_id);
    if let Some(found) = undecided(pool, &fm.home_id) {
        // A rebuild copies from the remaining side.
        require(
            !found.lone,
            "the missing disk may have newer files. Open the older copy first",
        )?;
        require(
            lose_newer || found.loses(other_side(side)) != Newer::Yes,
            "the other copy is newer. Reconnect its disk, or confirm that the last changes are lost",
        )?;
        // Choosing the side to rebuild also decides which one is kept.
        return require(
            found.can_keep(other_side(side)) && !Path::new(&md_path).exists(),
            "this copy is incomplete, out of date or could not be read",
        );
    }
    require(
        Path::new(&md_path).try_exists().unwrap_or(false),
        "FastMirror md array must be assembled degraded before side replacement",
    )?;
    require(
        side != "ssd" || !restart_first(pool, fm),
        "Restart the server first. Then replace the SSD side.",
    )?;
    let real_md = std::fs::canonicalize(&md_path).map_err(unavailable)?;
    let md_kname = real_md
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| unavailable("unreadable FastMirror md device name"))?;
    let degraded = std::fs::read_to_string(format!("/sys/block/{md_kname}/md/degraded"))
        .map_err(unavailable)?;
    let raid_disks = std::fs::read_to_string(format!("/sys/block/{md_kname}/md/raid_disks"))
        .map_err(unavailable)?;
    let members = read_md_members(md_kname)?;
    let surviving_side = if side == "ssd" { "hdd" } else { "ssd" };
    let surv_map = format!(
        "/dev/mapper/{}",
        fast_mirror_integrity_name(pool, &fm.home_id, surviving_side)
    );
    let surv_kname = std::fs::canonicalize(&surv_map)
        .map_err(|_| {
            invalid(format!(
                "surviving {surviving_side} dm-integrity device is not open"
            ))
        })?
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| unavailable("unreadable surviving dm-integrity kname"))?
        .to_owned();
    let req_map = format!(
        "/dev/mapper/{}",
        fast_mirror_integrity_name(pool, &fm.home_id, side)
    );
    let req_kname = std::fs::canonicalize(&req_map)
        .ok()
        .and_then(|p| p.file_name().map(|s| s.to_string_lossy().into_owned()));
    validate_replace_preconditions(
        &degraded,
        &raid_disks,
        side,
        &members,
        &surv_kname,
        req_kname.as_deref(),
    )
}

/// Probe the live runtime health of a FastMirror home (mount, md degraded/rebuilding state, missing side).
pub fn probe_fast_mirror_status(
    pool: &str,
    fm: &FastMirrorRecord,
    members: &[super::Member],
) -> FastMirrorRuntimeStatus {
    let mount_dir = fast_mirror_mount_path(pool, &fm.home_id);
    let mounted_rw = super::linux::mounted_rw(&mount_dir, &fm.fs_uuid).unwrap_or(false);
    let mounted_any =
        mounted_rw || super::linux::mounted(&mount_dir, &fm.fs_uuid, 5).unwrap_or(false);
    let lv_name = fast_mirror_lv_name(&fm.home_id);
    let side_present = |guids: &BTreeSet<String>| {
        guids.iter().all(|g| {
            members
                .iter()
                .find(|m| &m.records_guid == g)
                .is_some_and(|m| {
                    Path::new(&format!("/dev/{}/{lv_name}", super::provision::vg(pool, m)))
                        .try_exists()
                        .unwrap_or(false)
                })
        })
    };
    let ssd_ok = side_present(&fm.ssd_side);
    let hdd_ok = side_present(&fm.hdd_side);
    let md_path = fast_mirror_md_path(pool, &fm.home_id);
    let md = super::telemetry::md_dir(&md_path);
    let md_degraded = md
        .as_ref()
        .and_then(|dir| std::fs::read_to_string(dir.join("degraded")).ok())
        .map(|s| s.trim() != "0")
        .unwrap_or(!ssd_ok || !hdd_ok);
    let mut rebuild = super::telemetry::sample(md.as_deref(), &fm.md_uuid);
    let first_pass = (rebuild.rebuilding
        && !(md_degraded || !ssd_ok || !hdd_ok)
        && !super::telemetry::filling(md.as_deref()))
    .then(|| std::mem::take(&mut rebuild).progress().0.unwrap_or(0));
    let rebuilding = rebuild.rebuilding;
    let degraded = md_degraded || !ssd_ok || !hdd_ok || rebuilding;
    let missing_side = if !ssd_ok && hdd_ok {
        Some("ssd".into())
    } else if ssd_ok && !hdd_ok {
        Some("hdd".into())
    } else if !ssd_ok && !hdd_ok {
        Some("both".into())
    } else if md_degraded && mounted_any && !rebuilding {
        let map = |side| {
            let name = fast_mirror_integrity_name(pool, &fm.home_id, side);
            format!("/dev/mapper/{name}")
        };
        match detect_live_md_degraded_survivor(&md_path, &map("ssd"), &map("hdd")) {
            Ok(Some(0)) => Some("hdd".into()),
            Ok(Some(_)) => Some("ssd".into()),
            _ => Some("unknown".into()),
        }
    } else if md_degraded {
        Some("unknown".into())
    } else {
        None
    };
    let undecided = undecided(pool, &fm.home_id)
        .filter(|found| !mounted_any && found.lone != (ssd_ok && hdd_ok));
    let rereading =
        !mounted_any && undecided.is_none() && super::checksums::waits(pool, Some(&fm.home_id));
    let older_copy = undecided.as_ref().and_then(Undecided::older_copy);
    let failures_tolerated = if mounted_any && !degraded && !rebuilding {
        1
    } else {
        0
    };
    let disks_of = |side: &str| {
        let disks = members
            .iter()
            .filter(|m| fm.side(side).contains(&m.records_guid));
        let names: Vec<_> = disks
            .map(|m| format!("{} ({})", m.disk.model.trim(), m.disk.serial))
            .collect();
        names.join(", ")
    };
    let unreadable = undecided
        .as_ref()
        .map(Undecided::unreadable)
        .unwrap_or_default();
    let keep_sides = undecided
        .as_ref()
        .map(Undecided::choices)
        .unwrap_or_default();
    let loses_newer = (undecided.iter())
        .any(|found| matches!(&keep_sides[..], [keep] if found.loses(keep) == Newer::Yes));
    let restart = degraded && missing_side.as_deref() == Some("ssd") && restart_first(pool, fm);
    let (warning, next_action) = if !mounted_any
        && super::checksums::failed_stripe(pool, &fm.home_id)
    {
        (
            Some(format!(
                "The SSD side cannot be read. Turn off the server, remove these SSDs ({}) and start it again to open this folder from the hard disk. The last few seconds of changes may be on the SSDs only.",
                disks_of("ssd")
            )),
            Some("inspect".into()),
        )
    } else if let Some(found) = &undecided {
        let action = if older_copy.is_some() {
            "open-older"
        } else if keep_sides.is_empty() {
            "inspect"
        } else {
            "choose-copy"
        };
        (Some(found.explain(disks_of)), Some(action.into()))
    } else if rereading {
        (None, None)
    } else if !mounted_any && ssd_ok && hdd_ok && super::pool_busy(pool) {
        (
            Some("This folder is still closed, because the pool is busy with a check or another change. It opens by itself after that.".into()),
            None,
        )
    } else if !mounted_any {
        (
            Some("Fast mirror is offline (0 failures tolerated). Reconnect a surviving disk or inspect before mounting.".into()),
            Some("inspect".into()),
        )
    } else if rebuilding {
        let prog = rebuild.rebuild_progress.as_deref().unwrap_or("in progress");
        (
            Some(format!(
                "Fast mirror is rebuilding ({prog}); 0 failures tolerated until rebuild finishes."
            )),
            Some("rebuilding".into()),
        )
    } else if degraded {
        let side_label = match missing_side.as_deref() {
            Some("ssd") => "SSD",
            Some("hdd") => "HDD",
            _ => "missing",
        };
        let rw_note = if mounted_rw {
            "Files remain readable and writable"
        } else {
            "Files are read-only until a new disk is in"
        };
        let what = if restart {
            "it runs without its SSD side. You can open and copy the files, but not save new ones. Losing the remaining side will lose this folder. Restart the server first, then replace the SSD side.".to_owned()
        } else if ssd_ok && hdd_ok {
            format!(
                "the {side_label} side is out of date and not in use. {rw_note}, but losing the other side will lose this folder. Rebuild the {side_label} side."
            )
        } else {
            format!(
                "it runs without its {side_label} side. You can open and copy the files, but not save new ones. Losing the remaining side will lose this folder. Replace the {side_label} side."
            )
        };
        (
            Some(format!(
                "Fast mirror is degraded (0 failures tolerated): {what}"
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
        rereading,
        rebuild,
        first_pass,
        faster_after_restart: false,
        slow_disk: None,
        unreadable: unreadable.into_iter().map(disks_of).collect(),
        loses_newer,
        rebuild_failed: false,
        new_disk: false,
        preparing: None,
        failures_tolerated,
        rebuild_in_place: missing_side.is_some() && ssd_ok && hdd_ok,
        keep_sides,
        older_copy,
        newer_copy: None,
        newer_connected: false,
        saves_on: fm.saves_on.as_ref().map(|on| on.side.clone()),
        unchecked: false,
        refusing: Vec::new(),
        stopped: Vec::new(),
        missing_side,
        restart_first: restart,
        warning,
        next_action,
    }
}

impl FastMirrorRuntimeStatus {
    /// The replacement is running, so nobody has to start it.
    pub(super) fn gets_new_disk(
        &mut self,
        pool: &str,
        fm: &FastMirrorRecord,
        job: &FastMirrorReplaceJob,
        members: &[super::Member],
    ) {
        self.new_disk = true;
        self.next_action = Some("rebuilding".into());
        if job.phase == FastMirrorReplacePhase::Allocating {
            let percent = prepared_percent(pool, fm, job, members).unwrap_or(0);
            self.preparing = Some(percent);
            self.warning = Some(format!(
                "The new disk is being prepared ({percent}%). The files are copied to it after that. You can open them, but not save new ones until that is done."
            ));
        } else if !self.rebuild.rebuilding {
            self.warning = Some("The new disk is being added to the Fast mirror.".into());
        }
    }

    /// The side is there but its disk failed, so it needs another one.
    pub(super) fn needs_other_disk(&mut self, disks: Vec<String>) {
        let side = self.missing_side.as_deref().unwrap_or_default();
        let note = if self.writable {
            "You can go on saving"
        } else {
            "Files are read-only until a new disk is in"
        };
        self.warning = Some(format!(
            "{} stopped working, so the {} side is not in use. {note}, but losing the other side will lose this folder. Replace the disk. If only its cable or power was the problem, you can also use it again.",
            disks.join(", "),
            side.to_uppercase()
        ));
        self.stopped = disks;
    }

    /// Says so if the missing side was left out because of a slow disk, or
    /// couldn't be made again.
    pub(super) fn names_slow_disk(
        &mut self,
        pool: &str,
        fm: &FastMirrorRecord,
        layout: &super::Layout,
        journal: &super::journal::Journal,
    ) -> Result<()> {
        let Some(side) = self.missing_side.as_deref().filter(|_| self.degraded) else {
            return Ok(());
        };
        let notes = notes(pool, &fm.home_id, journal)?;
        self.rebuild_failed = notes.failed.as_deref() == Some(side);
        if notes.slow.as_deref() != Some(side) {
            return Ok(());
        }
        let disk = layout.disk_names(fm.side(side).iter().map(String::as_str));
        let saves = if self.writable {
            "You can still open and save files"
        } else {
            "Until then, you can open the files, but not save new ones"
        };
        self.warning = Some(format!(
            "Disk {disk} answers too slowly, replace it. {saves}. If the other disk fails too, this folder is lost."
        ));
        self.slow_disk = Some(disk);
        Ok(())
    }

    /// Nothing is missing or out of date, so there is nothing to replace.
    pub(super) fn waits_for_check(&mut self) {
        self.missing_side = None;
        self.rebuild_in_place = false;
        self.next_action = Some("inspect".into());
        self.warning = Some(
            "An error stopped saving. You can open the files, but not save new ones until a check of the pool finds no more errors. No disk has to be replaced."
                .into(),
        );
    }
}

/// Phase of a durable `FastMirrorReplaceJob` for crash-resumable rebuilds.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum FastMirrorReplacePhase {
    /// Before `mdadm --add`: LVs may be partially created; safe to tear down ONLY if unjoined.
    #[default]
    Allocating,
    /// `mdadm --add` has joined the replacement dm-integrity device; md is recovering.
    /// Crash recovery MUST resume/wait rather than tearing down a joined member.
    Rebuilding,
    /// Rebuild verified complete (`degraded == 0`, `sync_action == "idle"`, exact slot `in_sync`);
    /// ready to commit the updated layout.
    ReadyToCommit,
    /// The new side is complete and the other one no longer takes writes. From
    /// here on only the new side counts, whatever happens to the other one.
    Leads,
}

/// Durable intent job persisted to `pools/{pool}/fast-mirror-replace-job` BEFORE allocating
/// replacement LVs for a degraded FastMirror side.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FastMirrorReplaceJob {
    pub pool: String,
    pub home_id: String,
    pub side: String,
    pub replacement_members: Vec<String>,
    pub side_bytes: u64,
    pub journal_mib: u32,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub lv_uuids: BTreeMap<String, String>,
    pub lv_tag: String,
    #[serde(default)]
    pub base_txid: String,
    #[serde(default)]
    pub base_generation: u64,
    #[serde(default)]
    pub phase: FastMirrorReplacePhase,
    #[serde(default)]
    pub decided: bool,
    /// The side is rebuilt on its own disks, so the layout never shows
    /// whether it finished. `decided` does.
    #[serde(default)]
    pub in_place: bool,
}

impl FastMirrorReplaceJob {
    /// The mirror as it is recorded once the new side is part of it.
    pub(super) fn with_new_side(&self, fm: &FastMirrorRecord) -> FastMirrorRecord {
        let mut fm = fm.clone();
        let side = self.replacement_members.iter().cloned().collect();
        if self.side == "ssd" {
            fm.ssd_side = side;
        } else {
            fm.hdd_side = side;
        }
        fm.degraded_writer_epoch = false;
        fm.saves_on = None;
        fm.first_pass = None;
        fm
    }

    pub(super) fn leads(&self) -> bool {
        self.phase == FastMirrorReplacePhase::Leads
    }

    /// The rebuilt side is verified and recorded.
    pub fn committed(&self, layout: &super::Layout) -> bool {
        if self.leads() {
            let mut mirrors = layout.fast_mirrors.iter();
            return mirrors.any(|f| f.home_id == self.home_id && *f == self.with_new_side(f));
        }
        if self.in_place {
            return self.decided;
        }
        let replacement: BTreeSet<String> = self.replacement_members.iter().cloned().collect();
        layout.fast_mirrors.iter().any(|f| {
            f.home_id == self.home_id
                && if self.side == "ssd" {
                    f.ssd_side == replacement
                } else {
                    f.hdd_side == replacement
                }
        })
    }
}

/// Reads a side's md superblock without writing to it. The newest superblock
/// can still be in the integrity journal, which this ignores: use it to
/// identify the side, never to judge which side is current.
fn examine_side_readonly(backing: &str, tmp_name: &str) -> Result<MdExamineInfo> {
    let map = format!("/dev/mapper/{tmp_name}");
    if let Some(table) = super::checksums::start_of_marked(backing)? {
        // Even this kind of opening would give up its marks.
        super::linux::command(
            "dmsetup",
            &["create", tmp_name, "--readonly", "--table", &table],
        )?;
        let info = examine_mapping(&map);
        super::linux::command("dmsetup", &["remove", "--retry", tmp_name])?;
        return info;
    }
    if !Path::new(&map).try_exists().unwrap_or(false) {
        super::linux::command(
            "integritysetup",
            &[
                "open",
                "--integrity-recovery-mode",
                "--buffer-sectors",
                "128",
                backing,
                tmp_name,
            ],
        )?;
    }
    let info = examine_mapping(&map);
    super::linux::command("integritysetup", &["close", tmp_name])?;
    info
}

fn examine_mapping(map: &str) -> Result<MdExamineInfo> {
    super::linux::command("mdadm", &["--examine", map]).and_then(|out| parse_md_examine(&out))
}

fn open_side(backing: &str, name: &str) -> Result<()> {
    if Path::new(&format!("/dev/mapper/{name}"))
        .try_exists()
        .unwrap_or(false)
    {
        return Ok(());
    }
    open_integrity(backing, name, false)
}

/// The closed sides of a mirror that a power cut left with marks, and whether
/// they are to be compared.
struct ToRead {
    /// Which, its volume, and the name to open it under for that.
    sides: Vec<(&'static str, String, String)>,
    together: bool,
}

type Heads = BTreeMap<(String, String), [Option<MdExamineInfo>; 2]>;

/// What the superblocks of the SSD and the HDD side said when a closed mirror
/// was last looked at. A side whose data can't be read may still have told
/// that it is the newer one.
fn heads() -> std::sync::MutexGuard<'static, Heads> {
    static HEADS: std::sync::Mutex<Heads> = std::sync::Mutex::new(BTreeMap::new());
    HEADS.lock().unwrap_or_else(|e| e.into_inner())
}

// An interrupted start can leave one volume busy while the other still has marks.
fn close_leftovers(name: &str, volume: &str) -> Result<()> {
    for name in [name, &format!("{name}-ro")] {
        let mapper = format!("/dev/mapper/{name}");
        if !Path::new(&mapper).try_exists().map_err(unavailable)? {
            continue;
        }
        verify_dm_zero_holders(name)?;
        let table = super::linux::command("dmsetup", &["table", name])?;
        if name.ends_with("-ro") && table.split_whitespace().nth(2) == Some("linear") {
            super::guard::verify_backing(&mapper, volume)?;
            super::guard::verified_dm_remove(name, name, Some("linear"))?;
        } else {
            super::guard::verified_dm_close(name, None, Some(volume))?;
        }
    }
    Ok(())
}

// When authority is decided, the other side must stay untouched.
fn sides_to_read(
    pool: &str,
    fm: &FastMirrorRecord,
    members: &[super::Member],
    journal: &super::journal::Journal,
    only: Option<&str>,
) -> Result<Option<ToRead>> {
    let mut found = Vec::new();
    let key = (pool.to_owned(), fm.home_id.clone());
    if only.is_none() {
        heads().remove(&key);
    }
    if Path::new(&fast_mirror_md_path(pool, &fm.home_id))
        .try_exists()
        .map_err(unavailable)?
    {
        return Ok(None);
    }
    for side in ["ssd", "hdd"] {
        if only.is_some_and(|only| only != side) {
            continue;
        }
        let name = fast_mirror_integrity_name(pool, &fm.home_id, side);
        if let Some(backing) = connected_backing(pool, fm, side, members)? {
            close_leftovers(&name, &backing)?;
            let marked = super::checksums::cut_off(&backing)?;
            if marked && super::checksums::postponed(pool).contains(&fm.home_id) {
                require(
                    !super::checksums::header_error(&backing, false)?,
                    SIDES_DISAGREE,
                )?;
            }
            found.push((side, backing, name, marked));
        }
    }
    // The md examination can fail after the integrity mapping opened.
    // Close it either way so the next header probe has exclusive access.
    let replay = |dev: &str, name: &str| {
        let read = examine_side_replayed(dev, name, &fm.md_uuid);
        super::guard::verified_dm_close(name, None, Some(dev))?;
        read.map(drop)
    };
    let marked = found.iter().any(|(.., marked)| *marked);
    if !marked && !(found.len() == 2 && notes(pool, &fm.home_id, journal)?.compare_again()) {
        // Assembly may have failed to read an md header even with clean bitmaps.
        if found.len() == 2 && super::checksums::postponed(pool).contains(&fm.home_id) {
            for (_, dev, name, _) in found {
                replay(&dev, &name)?;
            }
        }
        return Ok(None);
    }
    let mut together = false;
    if let [ssd, hdd] = &found[..] {
        // A newer superblock can still be in the integrity journal.
        for (_, backing, name, marked) in &found {
            if !marked {
                replay(backing, name)?;
            }
        }
        let ssd = examine_side_readonly(&ssd.1, &format!("{}-ro", ssd.2))?;
        let hdd = examine_side_readonly(&hdd.1, &format!("{}-ro", hdd.2))?;
        let verdict = evaluate_p12_authority(Some(&ssd), Some(&hdd), &fm.md_uuid, None, false);
        heads().insert(key, [Some(ssd), Some(hdd)]);
        match verdict {
            P12Verdict::HealthyMatch => together = true,
            P12Verdict::DegradedSingleSide { side } => {
                found.retain(|(name, ..)| *name == side);
            }
            _ => {}
        }
    }
    let sides: Vec<_> = (found.into_iter())
        .filter(|(.., marked)| together || *marked)
        .map(|(side, backing, name, _)| (side, backing, format!("{name}-ro")))
        .collect();
    Ok((!sides.is_empty()).then_some(ToRead { sides, together }))
}

enum Compared {
    Ready(Option<&'static str>),
    FailedWrite(&'static str),
}

impl ToRead {
    /// Returns the side that the mirror goes on with if the other one can't be
    /// used, as if the disk of that one were missing.
    fn read(
        &self,
        notes: &mut Notes,
        save: &mut dyn FnMut(&Notes) -> Result<()>,
    ) -> Result<Compared> {
        if !self.together {
            let mut read = false;
            for side in &self.sides {
                if Self::read_some(std::slice::from_ref(side), notes, save, false)?.is_none() {
                    read = true;
                } else {
                    tracing::warn!(side = side.0, "marked areas of the Fast mirror not read");
                }
            }
            require(read, "neither side of the Fast mirror can be used")?;
            return Ok(Compared::Ready(None));
        }
        let Some(first) = Self::read_some(&self.sides, notes, save, true)? else {
            return Ok(Compared::Ready(None));
        };
        let Some(failed) = Self::read_some(&self.sides, notes, save, true)? else {
            return Ok(Compared::Ready(None));
        };
        require(
            first == failed,
            "different failures while comparing the mirror",
        )?;
        let slow = notes.slow.clone();
        let other = &self.sides[1 - failed.index];
        require(
            Self::read_some(std::slice::from_ref(other), notes, save, false)?.is_none(),
            "neither side of the Fast mirror can be used",
        )?;
        if slow.is_some() {
            notes.slow = slow;
            save(notes)?;
        }
        // The peer is settled, but a disk refusing writes can still have
        // the latest saves. Leave that decision to the owner.
        if failed.write_error {
            return Ok(Compared::FailedWrite(self.sides[failed.index].0));
        }
        Ok(Compared::Ready(Some(other.0)))
    }

    /// Returns which of them can't be used.
    fn read_some(
        sides: &[(&'static str, String, String)],
        notes: &mut Notes,
        save: &mut dyn FnMut(&Notes) -> Result<()>,
        limited: bool,
    ) -> Result<Option<super::checksums::FailedSide>> {
        let volumes: Vec<(&str, &str)> = sides.iter().map(|(s, v, _)| (*s, &**v)).collect();
        let failed = super::checksums::read_marked(&volumes, notes, save, limited)?;
        if failed.is_some() {
            return Ok(failed);
        }
        for (_, volume, name) in sides {
            super::checksums::end_marks(volume, name)?;
        }
        Ok(None)
    }
}

fn notes_path(pool: &str, home_id: &str) -> String {
    format!("pools/{pool}/fast-mirror-doubtful-{home_id}")
}

/// They only help, so a mirror also opens without them.
fn notes(pool: &str, home_id: &str, journal: &super::journal::Journal) -> Result<Notes> {
    let path = notes_path(pool, home_id);
    if !journal.exists(&path)? {
        return Ok(Notes::default());
    }
    Ok(journal.single(&path).unwrap_or_else(|e| {
        tracing::error!(pool, home = home_id, %e, "notes about the Fast mirror are lost");
        Notes::default()
    }))
}

fn save_notes(
    pool: &str,
    home_id: &str,
    journal: &super::journal::Journal,
    notes: &Notes,
) -> Result<()> {
    let path = notes_path(pool, home_id);
    if notes.is_empty() {
        return journal.consume(&path).map(drop);
    }
    journal.replace(&path, notes)
}

/// The disks of this side failed while it was made again on them.
pub(super) fn note_failed_rebuild(
    pool: &str,
    job: &FastMirrorReplaceJob,
    layout: &super::Layout,
    journal: &super::journal::Journal,
) {
    // A disk that was only pulled out has nothing wrong with it.
    let here = |g: &String| {
        !layout.local.missing.contains(g) && layout.members.iter().any(|m| m.records_guid == *g)
    };
    if !job.in_place || !job.replacement_members.iter().all(here) {
        return;
    }
    let saved = notes(pool, &job.home_id, journal).and_then(|mut notes| {
        notes.failed = Some(job.side.clone());
        save_notes(pool, &job.home_id, journal, &notes)
    });
    if let Err(e) = saved {
        tracing::warn!(pool, home = %job.home_id, %e, "a failed rebuild is not on record");
    }
}

pub(super) fn forget_slow_disk(
    pool: &str,
    home_id: &str,
    journal: &super::journal::Journal,
) -> Result<()> {
    let mut notes = notes(pool, home_id, journal)?;
    if notes.slow.take().is_some() | notes.failed.take().is_some() {
        save_notes(pool, home_id, journal, &notes)?;
    }
    Ok(())
}

/// Reads the first of the doubtful parts of an open mirror. Returns whether
/// there are more.
fn read_doubtful(
    pool: &str,
    fm: &FastMirrorRecord,
    journal: &super::journal::Journal,
) -> Result<bool> {
    const AT_ONCE: u64 = 64;
    let mut notes = notes(pool, &fm.home_id, journal)?;
    let mount = fast_mirror_mount_path(pool, &fm.home_id);
    let Some(first) = notes.doubtful.first().copied() else {
        return Ok(false);
    };
    if !super::linux::mounted(&mount, &fm.fs_uuid, 5)? {
        return Ok(false);
    }
    let end = (notes.doubtful.range(first..first + AT_ONCE).last()).map_or(first, |last| last + 1);
    let size = super::checksums::DOUBTFUL * 512;
    super::keep::read_again(&mount, first * size, end * size)?;
    notes.doubtful = notes.doubtful.split_off(&end);
    save_notes(pool, &fm.home_id, journal, &notes)?;
    Ok(!notes.doubtful.is_empty())
}

/// Others get the store between two parts, and a mirror can be closed there.
fn read_doubtful_soon(
    pool: &str,
    fm: &FastMirrorRecord,
    journal: &super::journal::Journal,
) -> Result<()> {
    let Some(mount) = journal.intents() else {
        while read_doubtful(pool, fm, journal)? {}
        return Ok(());
    };
    if notes(pool, &fm.home_id, journal)?.doubtful.is_empty() {
        return Ok(());
    }
    let (mount, pool, fm) = (mount.clone(), pool.to_owned(), fm.clone());
    let read = move || {
        while !super::writers::cohort::stopping() {
            let more = super::Store::open_wait(mount.clone(), super::pool_check::STORE_WAIT)
                .and_then(|s| read_doubtful(&pool, &fm, &s.journal));
            match more {
                Ok(true) => std::thread::sleep(std::time::Duration::from_millis(100)),
                Ok(false) => break,
                Err(e) => {
                    tracing::warn!(pool, home = %fm.home_id, %e, "doubtful blocks are read later");
                    break;
                }
            }
        }
    };
    (std::thread::Builder::new().name("doubtful".into()))
        .spawn(read)
        .map(drop)
        .map_err(unavailable)
}

struct Survivor {
    side: Option<&'static str>,
    /// Those of the mirror that were connected. With others this isn't true
    /// any more.
    disks: BTreeSet<String>,
}
type Survivors = BTreeMap<(String, String), Survivor>;

/// The mirrors, by pool and home, that were read and not opened since, with
/// the side to go on with where the other one couldn't be used.
fn survivors() -> std::sync::MutexGuard<'static, Survivors> {
    static SURVIVORS: std::sync::Mutex<Survivors> = std::sync::Mutex::new(BTreeMap::new());
    SURVIVORS.lock().unwrap_or_else(|e| e.into_inner())
}

/// What has to be read of a closed mirror after a power cut.
struct Unread {
    key: (String, String),
    disks: BTreeSet<String>,
    sides: ToRead,
    notes: Notes,
}

impl Unread {
    fn find(
        pool: &str,
        fm: &FastMirrorRecord,
        members: &[super::Member],
        journal: &super::journal::Journal,
    ) -> Result<Option<Self>> {
        let newest = newest_side(pool, fm, journal)?;
        let only = (fm.saves_on.as_ref().map(|on| &*on.side)).or(newest.as_deref());
        let Some(sides) = sides_to_read(pool, fm, members, journal, only)? else {
            return Ok(None);
        };
        Ok(Some(Self {
            key: (pool.to_owned(), fm.home_id.clone()),
            disks: connected(fm, members),
            sides,
            notes: notes(pool, &fm.home_id, journal)?,
        }))
    }

    fn read(mut self, mount: &super::IntentMount) -> Result<()> {
        // They may use the same disks. The store is taken in between, so
        // nobody who has it may wait for this.
        static ONE: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
        survivors().remove(&self.key);
        let side = self.sides.read(&mut self.notes, &mut |notes| {
            let s = super::Store::open_wait(mount.clone(), super::pool_check::STORE_WAIT)?;
            save_notes(&self.key.0, &self.key.1, &s.journal, notes)
        })?;
        let side = match side {
            Compared::Ready(side) => side,
            Compared::FailedWrite(side) => {
                let s = super::Store::open_wait(mount.clone(), super::pool_check::STORE_WAIT)?;
                let (pool, home) = &self.key;
                let layout = s.verified_layout(pool)?;
                let fm = layout
                    .fast_mirrors
                    .iter()
                    .find(|f| f.home_id == *home)
                    .ok_or_else(|| invalid(SIDES_DISAGREE))?;
                require(
                    self.disks == connected(fm, &layout.members)
                        && fm.first_pass.is_none()
                        && fm.saves_on.is_none()
                        && newest_side(pool, fm, &s.journal)?.is_none()
                        && !Path::new(&fast_mirror_md_path(pool, home))
                            .try_exists()
                            .map_err(unavailable)?
                        && fm.side(side).len() == 1,
                    SIDES_DISAGREE,
                )?;
                return leave_failed(
                    &s,
                    pool,
                    &layout,
                    fm.side(side)
                        .first()
                        .ok_or_else(|| invalid(SIDES_DISAGREE))?,
                );
            }
        };
        let disks = self.disks;
        survivors().insert(self.key, Survivor { side, disks });
        Ok(())
    }
}

/// Reads the marked areas of a closed mirror in the background after a power
/// cut and opens the pool then. Returns false if there is nothing to wait for.
pub(super) fn read_sides_first(
    pool: &str,
    fm: &FastMirrorRecord,
    members: &[super::Member],
    journal: &super::journal::Journal,
) -> Result<bool> {
    if let Some(done) = super::checksums::read_already(pool, &fm.home_id) {
        return Ok(!done);
    }
    if super::checksums::postponed(pool).contains(&fm.home_id) {
        super::checksums::postpone(pool, &fm.home_id, connected(fm, members));
        return Ok(super::checksums::given_up(pool, &fm.home_id).is_none());
    }
    // The pool may have been busy for hours since then.
    let read = |s: &Survivor| s.disks == connected(fm, members);
    let key = (pool.to_owned(), fm.home_id.clone());
    if survivors().get(&key).is_some_and(read) {
        return Ok(false);
    }
    let Some(mount) = journal.intents() else {
        return Ok(false);
    };
    let unread = match Unread::find(pool, fm, members, journal) {
        Ok(Some(unread)) => unread,
        Ok(None) => return Ok(false),
        Err(e) => {
            tracing::warn!(pool, home = %fm.home_id, %e, "the mirror is not ready to compare");
            read_sides_later(mount, pool, fm, members)?;
            return Ok(true);
        }
    };
    let store = mount.clone();
    super::checksums::read_first(mount, pool, &fm.home_id, move || unread.read(&store))?;
    Ok(true)
}

fn connected(fm: &FastMirrorRecord, members: &[super::Member]) -> BTreeSet<String> {
    (members.iter().map(|m| &m.records_guid))
        .filter(|g| fm.ssd_side.contains(*g) || fm.hdd_side.contains(*g))
        .cloned()
        .collect()
}

/// Reads a mirror that stayed closed because that failed, again and again but
/// less often each time.
fn read_sides_later(
    mount: &super::IntentMount,
    pool: &str,
    fm: &FastMirrorRecord,
    members: &[super::Member],
) -> Result<()> {
    if !super::checksums::postpone(pool, &fm.home_id, connected(fm, members)) {
        return Ok(());
    }
    let (mount, pool, home) = (mount.clone(), pool.to_owned(), fm.home_id.clone());
    let again = move || {
        const TICK: u64 = 5;
        let (mut gap, mut waited) = (15, 0);
        let mut errors = None;
        loop {
            std::thread::sleep(std::time::Duration::from_secs(TICK));
            waited += TICK;
            if super::writers::cohort::stopping()
                || !super::checksums::postponed(&pool).contains(&home)
            {
                break;
            }
            if super::checksums::waits(&pool, None) {
                continue;
            }
            if super::checksums::disks_changed(&pool, &home) {
                errors = None;
                gap = 15;
            } else if waited < gap {
                continue;
            } else {
                gap = (gap * 2).min(600);
            }
            waited = 0;
            match read_sides_again(&mount, &pool, &home, &mut errors) {
                Ok(()) => break,
                Err(e) => tracing::warn!(pool, home, %e, "the Fast mirror is read again later"),
            }
        }
    };
    (std::thread::Builder::new().name("read again".into()))
        .spawn(again)
        .map(drop)
        .map_err(unavailable)
}

/// A busy volume, an unrecognized header or a failed command proves nothing.
pub(super) fn header_error(
    pool: &str,
    fm: &FastMirrorRecord,
    side: &str,
    members: &[super::Member],
) -> Result<bool> {
    let dev = connected_backing(pool, fm, side, members)?.ok_or_else(|| invalid(SIDES_DISAGREE))?;
    if super::checksums::header_error(&dev, false)? {
        return Ok(true);
    }
    let name = fast_mirror_integrity_name(pool, &fm.home_id, side);
    let info = examine_side_readonly(&dev, &format!("{name}-ro"))?;
    require(
        info.array_uuid == fm.md_uuid && info.whole(),
        SIDES_DISAGREE,
    )?;
    Ok(false)
}

/// Only a member read can identify a failed disk in a stripe. Both sides
/// must be idle and the other side must have a complete copy.
fn unreadable_disk(pool: &str, fm: &FastMirrorRecord, members: &[super::Member]) -> Result<String> {
    require(
        fm.first_pass.is_none()
            && fm.saves_on.is_none()
            && !Path::new(&fast_mirror_md_path(pool, &fm.home_id))
                .try_exists()
                .map_err(unavailable)?,
        SIDES_DISAGREE,
    )?;
    let mut failed = None;
    for side in ["hdd", "ssd"] {
        // The stripe under a healthy side can already be assembled.
        let name = fast_mirror_integrity_name(pool, &fm.home_id, side);
        for suffix in ["", "-ro"] {
            require(
                !Path::new(&format!("/dev/mapper/{name}{suffix}"))
                    .try_exists()
                    .map_err(unavailable)?,
                SIDES_DISAGREE,
            )?;
        }
        let disks = fm.side(side);
        if disks.len() > 1 {
            let mut bad = None;
            let lv = fast_mirror_lv_name(&fm.home_id);
            for m in members.iter().filter(|m| disks.contains(&m.records_guid)) {
                let dev = format!("/dev/{}/{lv}", super::provision::vg(pool, m));
                if super::checksums::header_error(&dev, true)? {
                    require(bad.is_none(), SIDES_DISAGREE)?;
                    bad = Some(m.records_guid.clone());
                }
            }
            if bad.is_some() {
                require(failed.is_none(), SIDES_DISAGREE)?;
                failed = bad;
                continue;
            }
        }
        let result = header_error(pool, fm, side, members);
        if side == "ssd" && disks.len() > 1 {
            super::checksums::stripe_failure(
                pool,
                &fm.home_id,
                failed.is_none() && matches!(result, Ok(true)),
            );
        }
        if result? {
            require(failed.is_none() && disks.len() == 1, SIDES_DISAGREE)?;
            failed = disks.first().cloned();
        }
    }
    failed.ok_or_else(|| invalid(SIDES_DISAGREE))
}

fn leave_failed(s: &super::Store, pool: &str, layout: &super::Layout, disk: &str) -> Result<()> {
    let j = &s.journal;
    let lost = BTreeSet::from([disk.to_owned()]);
    if !layout.local.missing.is_empty()
        || !s.survivable(pool, &s.history(pool)?)?
        || !super::absence::incident(j, pool)?.is_empty()
        || !layout.members.iter().all(super::absence::attached)
        || layout
            .cache_attachments
            .iter()
            .any(|c| c.cache_members.contains(disk))
        || !super::absence::can_leave(j, pool, &lost)?
    {
        return Err(invalid(SIDES_DISAGREE));
    }
    super::failing::unreadable(j, pool, disk)?;
    let (_, left) = s
        .without_missing(pool)?
        .ok_or_else(|| invalid(SIDES_DISAGREE))?;
    require(left.local.missing == lost, SIDES_DISAGREE)
}

fn read_sides_again(
    mount: &super::IntentMount,
    pool: &str,
    home: &str,
    errors: &mut Option<(String, u32)>,
) -> Result<()> {
    let previous = errors.take();
    let unread = {
        let s = super::Store::open_wait(mount.clone(), super::pool_check::STORE_WAIT)?;
        let layout = s.verified_layout(pool)?;
        let present: Vec<super::Member> = (layout.members.iter())
            .filter(|m| !layout.local.missing.contains(&m.records_guid))
            .cloned()
            .collect();
        match layout.fast_mirrors.iter().find(|f| f.home_id == home) {
            Some(fm) => Unread::find(pool, fm, &present, &s.journal).or_else(|e| {
                let j = &s.journal;
                if !layout.local.missing.is_empty() || newest_side(pool, fm, j)?.is_some() {
                    return Err(e);
                }
                let Ok(disk) = unreadable_disk(pool, fm, &present) else {
                    return Err(e);
                };
                let count = previous
                    .filter(|(g, _)| g == &disk)
                    .map_or(1, |(_, n)| n + 1);
                if count < super::checksums::TRIES {
                    *errors = Some((disk, count));
                    return Err(e);
                }
                close_fast_mirror(pool, home)?;
                leave_failed(&s, pool, &layout, &disk)?;
                let mut kept = present;
                kept.retain(|m| m.records_guid != disk);
                Unread::find(pool, fm, &kept, j)
            }),
            None => Ok(None),
        }
    };
    let unread = match unread {
        Ok(unread) => unread,
        // Neither side may be opened on its own if the comparison could not start.
        Err(e) => {
            return super::checksums::read_again(mount, pool, home, vec!["ssd", "hdd"], || Err(e));
        }
    };
    let sides = (unread.iter().flat_map(|unread| &unread.sides.sides))
        .map(|(side, ..)| *side)
        .collect();
    super::checksums::read_again(mount, pool, home, sides, || {
        unread.map_or(Ok(()), |unread| unread.read(mount))
    })
}

/// Whether a closed mirror has two sides in use that hold the same.
pub(super) fn both_sides_equal(
    pool: &str,
    fm: &FastMirrorRecord,
    journal: &super::journal::Journal,
) -> Result<bool> {
    let path = fast_mirror_authority_path(pool, &fm.home_id);
    let one_newer = journal.exists(&path)?
        && journal
            .single::<Option<FastMirrorAuthority>>(&path)?
            .is_some();
    let replaced = format!("pools/{pool}/fast-mirror-replace-job");
    let replaced = journal.exists(&replaced)?
        && journal
            .single::<Option<FastMirrorReplaceJob>>(&replaced)?
            .is_some_and(|job| job.home_id == fm.home_id);
    Ok(!one_newer
        && !replaced
        && fast_mirror_closed(pool, &fm.home_id)
        && seen_together(pool, fm, journal)?)
}

/// `accept` calculates missing checksums in the background, and lets blocks
/// without one be read until then. The device remembers that when it is closed.
fn open_integrity(backing: &str, name: &str, accept: bool) -> Result<()> {
    let accept: &[&str] = if accept {
        &["--integrity-recalculate"]
    } else {
        &[]
    };
    if accept.is_empty() {
        super::checksums::open(backing, name)
    } else {
        super::checksums::open_with(backing, name, accept)
    }
}

/// Opens the only side in use. An HDD side whose first pass didn't end has
/// blocks without a checksum, and a new SSD side is filled by reading them all.
fn open_side_alone(fm: &FastMirrorRecord, side: &str, backing: &str, name: &str) -> Result<()> {
    if side == "hdd" && fm.first_pass.is_some() && !accepts_missing_checksums(name) {
        if Path::new(&format!("/dev/mapper/{name}"))
            .try_exists()
            .unwrap_or(false)
        {
            super::linux::command("integritysetup", &["close", name])?;
        }
        return open_integrity(backing, name, true);
    }
    open_side(backing, name)
}

fn accepts_missing_checksums(name: &str) -> bool {
    super::linux::command("dmsetup", &["status", "--noflush", name])
        .is_ok_and(|out| recalculates(&out))
}

/// The status of dm-integrity ends with how far it calculated checksums, or
/// with "-" if it never did.
fn recalculates(status: &str) -> bool {
    let mut fields = status.split_whitespace().skip(2);
    fields.next() == Some("integrity") && fields.nth(2).is_some_and(|at| at.parse::<u64>().is_ok())
}

/// Whether a new SSD side can't be filled before the server restarted, because
/// the HDD side is open without the checksums that its first pass still owed.
fn restart_first(pool: &str, fm: &FastMirrorRecord) -> bool {
    let name = fast_mirror_integrity_name(pool, &fm.home_id, "hdd");
    fm.first_pass.is_some()
        && Path::new(&format!("/dev/mapper/{name}")).exists()
        && !accepts_missing_checksums(&name)
}

/// Opens a side, which replays its integrity journal, and reads its md
/// superblock. Replay writes to the disk, so the side must first prove that
/// it belongs to this mirror.
fn examine_side_replayed(backing: &str, name: &str, md_uuid: &str) -> Result<MdExamineInfo> {
    examine_side_opened(backing, name, md_uuid, None)
}

fn examine_side_opened(
    backing: &str,
    name: &str,
    md_uuid: &str,
    marks: Option<&super::checksums::Marks>,
) -> Result<MdExamineInfo> {
    let map = format!("/dev/mapper/{name}");
    if !Path::new(&map).try_exists().unwrap_or(false) {
        let found = examine_side_readonly(backing, &format!("{name}-ro"))?;
        require(
            found.array_uuid == md_uuid,
            &format!(
                "FastMirror side belongs to another mirror (expected {md_uuid}, got {})",
                found.array_uuid
            ),
        )?;
        super::checksums::open_marked(backing, name, marks)?;
    }
    examine_mapping(&map)
}

/// A mirror that stayed offline because it is not clear which side is the
/// newest, and what each side's superblock said. The owner decides.
#[derive(Clone, Debug)]
struct Undecided {
    /// Only one side is connected.
    lone: bool,
    ssd: Option<MdExamineInfo>,
    hdd: Option<MdExamineInfo>,
    /// The only side written since the two parted, when that was recorded,
    /// and its disks.
    writer: Option<(String, String)>,
    /// What the superblock of a side said that can't be read now.
    heads: [Option<MdExamineInfo>; 2],
}

/// Whether the side that can't be read has files that the other one lacks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Newer {
    No,
    Maybe,
    Yes,
}

static UNDECIDED: std::sync::LazyLock<
    std::sync::Mutex<std::collections::BTreeMap<(String, String), Undecided>>,
> = std::sync::LazyLock::new(Default::default);

fn set_undecided(pool: &str, home_id: &str, found: Option<Undecided>) {
    let mut map = UNDECIDED.lock().unwrap_or_else(|e| e.into_inner());
    let key = (pool.to_owned(), home_id.to_owned());
    match found {
        Some(found) => map.insert(key, found),
        None => map.remove(&key),
    };
}

fn undecided(pool: &str, home_id: &str) -> Option<Undecided> {
    let map = UNDECIDED.lock().unwrap_or_else(|e| e.into_inner());
    map.get(&(pool.to_owned(), home_id.to_owned())).cloned()
}

/// The mirrors of a pool that wait for the owner. Its other homes go on.
pub(super) fn waiting_for_owner(pool: &str) -> Vec<String> {
    let map = UNDECIDED.lock().unwrap_or_else(|e| e.into_inner());
    (map.keys())
        .filter(|(p, _)| p == pool)
        .map(|(_, home)| home.clone())
        .collect()
}

impl Undecided {
    fn side(&self, side: &str) -> Option<&MdExamineInfo> {
        if side == "ssd" { &self.ssd } else { &self.hdd }.as_ref()
    }

    /// A half-rebuilt copy is never complete, and a copy that missed the
    /// writes of a recorded writer is never the newest.
    fn can_keep(&self, side: &str) -> bool {
        self.side(side).is_some_and(|info| !info.rebuilding)
            && self
                .writer
                .as_ref()
                .is_none_or(|(writer, _)| writer == side)
    }

    /// What is lost with the other side when this one is kept.
    fn loses(&self, keep: &str) -> Newer {
        let other = other_side(keep);
        let (Some(kept), None) = (self.side(keep), self.side(other)) else {
            return Newer::No;
        };
        if self.writer.as_ref().is_some_and(|(side, _)| side == keep) {
            return Newer::No;
        }
        match &self.heads[usize::from(other == "hdd")] {
            None if kept.ran_alone(keep) => Newer::No,
            None => Newer::Maybe,
            Some(head) if head.rebuilding => Newer::No,
            Some(head) if head.ran_alone(other) => Newer::Yes,
            Some(head)
                if head.ran_together()
                    && kept.ran_together()
                    && head.events.abs_diff(kept.events) <= 1 =>
            {
                Newer::No
            }
            Some(head) if head.events > kept.events => Newer::Yes,
            Some(_) => Newer::No,
        }
    }

    /// The connected side of a lone copy, and whether the missing one is
    /// known to be newer.
    fn older_copy(&self) -> Option<OlderCopy> {
        let side = ["ssd", "hdd"]
            .into_iter()
            .find(|side| self.side(side).is_some_and(|info| !info.rebuilding))
            .filter(|_| self.lone)?;
        Some(OlderCopy {
            side: side.into(),
            certain: self.writer.is_some(),
        })
    }

    fn choices(&self) -> Vec<String> {
        if self.lone {
            return vec![];
        }
        ["ssd", "hdd"]
            .into_iter()
            .filter(|side| self.can_keep(side))
            .map(str::to_owned)
            .collect()
    }

    fn unreadable(&self) -> Vec<&'static str> {
        (["ssd", "hdd"].into_iter())
            .filter(|side| !self.lone && self.side(side).is_none())
            .collect()
    }

    fn explain(&self, disks_of: impl Fn(&str) -> String) -> String {
        if self.lone {
            return match self.older_copy() {
                Some(OlderCopy { certain: true, .. }) => {
                    "Fast mirror is offline. The missing disk has newer files than this copy."
                }
                Some(_) => {
                    "Fast mirror is offline. The missing disk may have newer files than this copy."
                }
                None => {
                    "Fast mirror is offline. The remaining copy is incomplete or could not be read."
                }
            }
            .into();
        }
        if let Some((side, disks)) = &self.writer
            && self.side(side).is_none()
        {
            return format!(
                "Fast mirror is offline. Its newest files are on the {} copy ({disks}), which could not be read. Reconnect that disk, then restart the server. The other copy is out of date and stays untouched.",
                side.to_uppercase()
            );
        }
        if let ([broken], [keep]) = (&*self.unreadable(), &*self.choices()) {
            let (disks, other) = (disks_of(broken), broken.to_uppercase());
            let copy = keep.to_uppercase();
            let ask = format!(
                "{disks} can't be read, so this folder is closed. To open it, keep the {copy} copy. The {other} copy is then made again."
            );
            return match self.loses(keep) {
                Newer::No => ask,
                Newer::Maybe => format!(
                    "{ask} If the {other} copy has newer files, they are lost. The server keeps trying to read it."
                ),
                Newer::Yes => format!(
                    "The {other} copy is newer, but can't be read right now, so this folder is closed. Reconnect {disks} or check its cable. The server keeps trying to read it. If you keep the {copy} copy instead, the last changes are lost."
                ),
            };
        }
        if self.unreadable().len() == 2 {
            return format!(
                "{}, {} can't be read, so this folder is closed. Reconnect the disks, then restart the server.",
                disks_of("ssd"),
                disks_of("hdd")
            );
        }
        let last = |side: &str| match self.side(side) {
            Some(info) if info.rebuilding => "was still being rebuilt and is incomplete".into(),
            Some(info) => format!("was last written {}", info.updated),
            None => "could not be read".into(),
        };
        let what = match self.choices().as_slice() {
            [] => "Reconnect its disks, then restart the server.".into(),
            [only] => format!(
                "Only the {} copy can be kept. The other one is erased and rebuilt from it.",
                only.to_uppercase()
            ),
            _ => "Choose the copy to keep. The other one is erased and rebuilt from it.".to_owned(),
        };
        format!(
            "Fast mirror is offline because its two copies do not match. The SSD copy {}, the HDD copy {} (server time). {what}",
            last("ssd"),
            last("hdd")
        )
    }
}

// Returns `Some(0)` or `Some(1)` for the sole active `in_sync` survivor of a degraded 2-leg RAID1.
fn detect_live_md_degraded_survivor(
    md_path: &str,
    leg0_map: &str,
    leg1_map: &str,
) -> Result<Option<usize>> {
    let Ok(real_md) = std::fs::canonicalize(md_path) else {
        return Ok(None);
    };
    let Some(md_kname) = real_md.file_name().and_then(|s| s.to_str()) else {
        return Ok(None);
    };
    let deg =
        std::fs::read_to_string(format!("/sys/block/{md_kname}/md/degraded")).unwrap_or_default();
    if deg.trim() != "1" {
        return Ok(None);
    }
    let md_members = read_md_members(md_kname)?;
    let active: Vec<&MdMemberSysfs> = md_members
        .iter()
        .filter(|m| {
            (m.slot == "0" || m.slot == "1")
                && m.state.split(',').any(|t| t.trim() == "in_sync")
                && !m.state.split(',').any(|t| t.trim() == "faulty")
        })
        .collect();
    if active.len() != 1 {
        return Ok(None);
    }
    let surv_k = &active[0].kname;
    let k0 = std::fs::canonicalize(leg0_map)
        .ok()
        .and_then(|p| p.file_name().map(|s| s.to_string_lossy().into_owned()));
    let k1 = std::fs::canonicalize(leg1_map)
        .ok()
        .and_then(|p| p.file_name().map(|s| s.to_string_lossy().into_owned()));
    if k0.as_deref() == Some(surv_k.as_str()) {
        Ok(Some(0))
    } else if k1.as_deref() == Some(surv_k.as_str()) {
        Ok(Some(1))
    } else {
        Ok(None)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum AuthorityDurability {
    Uncertain,
    Durable(FastMirrorAuthority),
}

static FM_AUTHORITY_DURABLE: std::sync::LazyLock<
    std::sync::Mutex<std::collections::BTreeMap<(String, String), AuthorityDurability>>,
> = std::sync::LazyLock::new(|| std::sync::Mutex::new(std::collections::BTreeMap::new()));

pub(super) fn clear_fast_mirror_authority_latch(pool: &str, home_id: &str) {
    if let Ok(mut map) = FM_AUTHORITY_DURABLE.lock() {
        map.remove(&(pool.to_owned(), home_id.to_owned()));
    }
}

pub fn cas_fast_mirror_authority(
    existing: Option<&FastMirrorAuthority>,
    md_uuid: &str,
    observed_side: &str,
    expected_auth: &[String],
    expected_fenced: &[String],
) -> Result<FastMirrorAuthority> {
    if let Some(ex) = existing {
        let uuid_ok = ex.md_uuid.is_empty() || ex.md_uuid == md_uuid;
        let auth_members_ok =
            ex.authoritative_members.is_empty() || ex.authoritative_members == expected_auth;
        require(
            uuid_ok
                && auth_members_ok
                && ex.authoritative_side == observed_side
                && ex.fenced_peer_members == expected_fenced,
            &format!(
                "FAST_MIRROR_AUTHORITY_CONFLICT: refusing to overwrite authoritative_side='{}' (md={}) with observed_side='{}' (md={})",
                ex.authoritative_side, ex.md_uuid, observed_side, md_uuid
            ),
        )?;
        let mut bound = ex.clone();
        if bound.md_uuid.is_empty() {
            bound.md_uuid = md_uuid.to_owned();
        }
        if bound.authoritative_members.is_empty() {
            bound.authoritative_members = expected_auth.to_vec();
        }
        return Ok(bound);
    }
    Ok(FastMirrorAuthority {
        authoritative_side: observed_side.to_owned(),
        fenced_peer_members: expected_fenced.to_vec(),
        degraded_writer_epoch: 1,
        md_uuid: md_uuid.to_owned(),
        authoritative_members: expected_auth.to_vec(),
    })
}

// A visible rename can precede a failed directory sync. Retry the barrier until durability is known.
pub(super) fn persist_fast_mirror_authority_durable(
    pool: &str,
    home_id: &str,
    auth_path: &str,
    existing: Option<&FastMirrorAuthority>,
    next_auth: &FastMirrorAuthority,
    journal: &super::journal::Journal,
) -> Result<()> {
    let key = (pool.to_owned(), home_id.to_owned());
    let already_durable = FM_AUTHORITY_DURABLE
        .lock()
        .map_err(|_| unavailable("FastMirror authority latch unavailable"))?
        .get(&key)
        .is_some_and(|st| matches!(st, AuthorityDurability::Durable(d) if d == next_auth));
    if existing == Some(next_auth) && already_durable {
        return Ok(());
    }
    {
        let mut map = FM_AUTHORITY_DURABLE
            .lock()
            .map_err(|_| unavailable("FastMirror authority latch unavailable"))?;
        map.insert(key.clone(), AuthorityDurability::Uncertain);
    }
    journal.replace(auth_path, &Some(next_auth))?;
    {
        let mut map = FM_AUTHORITY_DURABLE
            .lock()
            .map_err(|_| unavailable("FastMirror authority latch unavailable"))?;
        map.insert(key, AuthorityDurability::Durable(next_auth.clone()));
    }
    Ok(())
}

pub(super) fn record_live_fast_mirror_authority(
    pool: &str,
    fm: &FastMirrorRecord,
    journal: &super::journal::Journal,
) -> Result<Option<FastMirrorAuthority>> {
    let Some(side) = live_survivor(pool, fm)? else {
        return Ok(None);
    };
    let led = new_side_leads(pool, fm, journal, false)?;
    let fm = led.as_ref().unwrap_or(fm);
    record_fast_mirror_survivor(pool, fm, side, journal).map(Some)
}

pub(super) fn live_survivor(pool: &str, fm: &FastMirrorRecord) -> Result<Option<&'static str>> {
    let md_path = fast_mirror_md_path(pool, &fm.home_id);
    let ssd_map = format!(
        "/dev/mapper/{}",
        fast_mirror_integrity_name(pool, &fm.home_id, "ssd")
    );
    let hdd_map = format!(
        "/dev/mapper/{}",
        fast_mirror_integrity_name(pool, &fm.home_id, "hdd")
    );
    let Some(surv_idx) = detect_live_md_degraded_survivor(&md_path, &ssd_map, &hdd_map)? else {
        return Ok(None);
    };
    Ok(Some(if surv_idx == 0 { "ssd" } else { "hdd" }))
}

fn record_fast_mirror_survivor(
    pool: &str,
    fm: &FastMirrorRecord,
    side: &str,
    journal: &super::journal::Journal,
) -> Result<FastMirrorAuthority> {
    let auth_members: Vec<String> = fm.side(side).iter().cloned().collect();
    let fenced_peer: Vec<String> = fm.side(other_side(side)).iter().cloned().collect();
    let auth_path = fast_mirror_authority_path(pool, &fm.home_id);
    let existing: Option<FastMirrorAuthority> = if journal.exists(&auth_path)? {
        journal.single(&auth_path)?
    } else {
        None
    };
    let next_auth = cas_fast_mirror_authority(
        existing.as_ref(),
        &fm.md_uuid,
        side,
        &auth_members,
        &fenced_peer,
    )?;
    persist_fast_mirror_authority_durable(
        pool,
        &fm.home_id,
        &auth_path,
        existing.as_ref(),
        &next_auth,
        journal,
    )?;
    Ok(next_auth)
}

fn replacement_job(
    pool: &str,
    journal: &super::journal::Journal,
) -> Result<Option<FastMirrorReplaceJob>> {
    let path = format!("pools/{pool}/fast-mirror-replace-job");
    if journal.exists(&path)? {
        journal.single(&path)
    } else {
        Ok(None)
    }
}

/// Whether md has copied everything to the new side and still uses it.
pub(super) fn new_side_whole(pool: &str, job: &FastMirrorReplaceJob) -> bool {
    replacement_in_md(pool, job).is_some_and(|m| {
        let is = |what: &str| m.state.split(',').any(|s| s.trim() == what);
        matches!(m.slot.as_str(), "0" | "1") && is("in_sync") && !is("faulty")
    })
}

/// The record of this mirror with its new side, once that side is complete and
/// the other one fails. `ask` also reads from the other side, because md only
/// learns of its failure with the next write.
pub(super) fn new_side_leads(
    pool: &str,
    fm: &FastMirrorRecord,
    journal: &super::journal::Journal,
    ask: bool,
) -> Result<Option<FastMirrorRecord>> {
    let Some(mut job) = replacement_job(pool, journal)?.filter(|j| j.home_id == fm.home_id) else {
        return Ok(None);
    };
    if !job.leads() {
        let alone = || {
            super::telemetry::disks_missing(
                super::telemetry::md_dir(&fast_mirror_md_path(pool, &fm.home_id)).as_deref(),
            ) == Some(1)
        };
        if !new_side_whole(pool, &job)
            || !alone()
                && !(ask && ask_side(pool, &fm.home_id, other_side(&job.side)) == Some(false))
        {
            return Ok(None);
        }
        take_lead(pool, fm, &mut job, journal)?;
    }
    Ok(Some(job.with_new_side(fm)))
}

/// Records that the new side is the only one that counts. The job comes first:
/// it says which disks the new side is on.
pub(super) fn take_lead(
    pool: &str,
    fm: &FastMirrorRecord,
    job: &mut FastMirrorReplaceJob,
    journal: &super::journal::Journal,
) -> Result<()> {
    if !job.leads() {
        tracing::warn!(pool, home = %fm.home_id, side = %job.side, "the other side of a Fast mirror failed, its new side has all files");
        job.phase = FastMirrorReplacePhase::Leads;
        journal.replace(
            &format!("pools/{pool}/fast-mirror-replace-job"),
            &Some(&*job),
        )?;
        super::failpoint("fast-mirror-new-side-before-authority")?;
    }
    let path = fast_mirror_authority_path(pool, &fm.home_id);
    let existing: Option<FastMirrorAuthority> = if journal.exists(&path)? {
        journal.single(&path)?
    } else {
        None
    };
    if existing.as_ref().is_some_and(|a| {
        a.authoritative_side == job.side && a.authoritative_members == job.replacement_members
    }) {
        return Ok(());
    }
    let new = FastMirrorAuthority {
        authoritative_side: job.side.clone(),
        fenced_peer_members: fm.side(other_side(&job.side)).iter().cloned().collect(),
        degraded_writer_epoch: existing
            .as_ref()
            .map_or(1, |a| a.degraded_writer_epoch.saturating_add(1)),
        md_uuid: fm.md_uuid.clone(),
        authoritative_members: job.replacement_members.clone(),
    };
    persist_fast_mirror_authority_durable(
        pool,
        &fm.home_id,
        &path,
        existing.as_ref(),
        &new,
        journal,
    )
}

/// What the superblocks of a closed mirror say about its new side.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum NewSide {
    /// Not everything is copied yet.
    Partial,
    /// It was complete and missed writes since.
    Older,
    /// Both sides are complete.
    Equal,
    /// It is complete and the other side missed writes since.
    Newest,
}

/// Nothing may be copied to a complete side unless the other one is known to
/// be newer.
fn compare_new_side(
    side: &str,
    new: Option<&MdExamineInfo>,
    old: Option<&MdExamineInfo>,
) -> Result<NewSide> {
    let Some(new) = new.filter(|new| new.whole()) else {
        return Ok(NewSide::Partial);
    };
    let alone = new.ran_alone(side);
    match old {
        Some(old) if old.ran_alone(other_side(side)) && old.events > new.events => {
            Ok(NewSide::Older)
        }
        Some(old) if alone && new.events > old.events => Ok(NewSide::Newest),
        None if alone => Ok(NewSide::Newest),
        Some(old)
            if new.ran_together() && old.ran_together() && new.events.abs_diff(old.events) <= 1 =>
        {
            Ok(NewSide::Equal)
        }
        _ => Err(invalid(
            "the new side of the Fast mirror is complete, but it can't be compared with the other one",
        )),
    }
}

/// Compares the sides of a closed mirror before one of them is opened alone,
/// which would make that one look newer.
fn judge_new_side(
    pool: &str,
    fm: &FastMirrorRecord,
    job: &FastMirrorReplaceJob,
    members: &[super::Member],
) -> Result<NewSide> {
    if job.leads() {
        return Ok(NewSide::Newest);
    }
    if job.phase == FastMirrorReplacePhase::Allocating {
        return Ok(NewSide::Partial);
    }
    let mut opened = OpenedSides::default();
    let mut read = |fm: &FastMirrorRecord, side: &str| {
        let backing = side_backing(pool, fm, side, members)?;
        let name = fast_mirror_integrity_name(pool, &fm.home_id, side);
        opened.0.push(name.clone());
        examine_side_replayed(&backing, &name, &fm.md_uuid)
            .inspect_err(|e| tracing::warn!(pool, home = %fm.home_id, side, %e, "Fast mirror side not readable"))
            .ok()
    };
    let new = read(&job.with_new_side(fm), &job.side);
    if !new.as_ref().is_some_and(MdExamineInfo::whole) {
        return Ok(NewSide::Partial);
    }
    let old = read(fm, other_side(&job.side));
    let found = compare_new_side(&job.side, new.as_ref(), old.as_ref());
    tracing::info!(pool, home = %fm.home_id, side = %job.side, ?found, "compared the new side of a Fast mirror");
    found
}

/// Opens a closed mirror whose new side is complete, with that side. `false`
/// when it still has to be copied, or when the mirror is open already.
pub(super) fn open_with_new_side(
    pool: &str,
    fm: &FastMirrorRecord,
    job: &mut FastMirrorReplaceJob,
    layout: &super::Layout,
    journal: &super::journal::Journal,
    tip_generation: u64,
) -> Result<bool> {
    if job.committed(layout) || Path::new(&fast_mirror_md_path(pool, &fm.home_id)).exists() {
        return Ok(false);
    }
    match judge_new_side(pool, fm, job, &layout.members)? {
        NewSide::Partial | NewSide::Older => return Ok(false),
        NewSide::Equal => {
            join_fast_mirror_replacement(pool, fm, job, layout, journal, tip_generation, false)?;
        }
        NewSide::Newest => {
            take_lead(pool, fm, job, journal)?;
            // Its files wait for a full check, because the other side failed.
            super::damage::report(journal, pool, &fm.fs_uuid)?;
            let new = job.with_new_side(fm);
            show_fast_mirror(pool, &new, &layout.members, journal, None, false)?;
        }
    }
    Ok(true)
}

/// Mirrors in use, so that the disk watcher can follow them without opening
/// the pool's records.
static LIVE: std::sync::LazyLock<
    std::sync::Mutex<std::collections::BTreeMap<(String, String), FastMirrorRecord>>,
> = std::sync::LazyLock::new(Default::default);

fn seen_path(pool: &str, home_id: &str) -> String {
    format!("pools/{pool}/fast-mirror-seen-{home_id}")
}

fn seen_together(
    pool: &str,
    fm: &FastMirrorRecord,
    journal: &super::journal::Journal,
) -> Result<bool> {
    let path = seen_path(pool, &fm.home_id);
    Ok(journal.exists(&path)? && journal.single::<String>(&path)? == fm.md_uuid)
}

/// Follows a mirror that was just put into use.
pub(super) fn follow_fast_mirror(
    pool: &str,
    fm: &FastMirrorRecord,
    journal: &super::journal::Journal,
    healthy: bool,
) -> Result<()> {
    if healthy && !seen_together(pool, fm, journal)? {
        journal.replace(&seen_path(pool, &fm.home_id), &fm.md_uuid)?;
    }
    if healthy {
        forget_slow_disk(pool, &fm.home_id, journal)?;
    }
    let key = (pool.to_owned(), fm.home_id.clone());
    for side in ["ssd", "hdd"] {
        let side = fast_mirror_integrity_name(pool, &fm.home_id, side);
        PEEKED.lock().map_err(unavailable)?.remove(&side);
    }
    LIVE.lock().map_err(unavailable)?.insert(key, fm.clone());
    Ok(())
}

/// Whether md accepts no writes. A home that waits for a check is opened like
/// this from one of its sides, although both may hold the same.
fn only_shown(md: &Path) -> bool {
    std::fs::read_to_string(md.join("array_state")).is_ok_and(|state| state.trim() == "readonly")
}

#[test]
fn a_side_that_is_only_shown_was_not_written() {
    let md = tempfile::tempdir().unwrap();
    for (state, shown) in [("readonly", true), ("clean", false), ("read-auto", false)] {
        std::fs::write(md.path().join("array_state"), format!("{state}\n")).unwrap();
        assert_eq!(only_shown(md.path()), shown, "{state}");
    }
}

fn shown_from_one_side(pool: &str, home_id: &str) -> bool {
    super::telemetry::md_dir(&fast_mirror_md_path(pool, home_id)).is_some_and(|md| only_shown(&md))
}

pub(super) fn live_mirrors() -> Vec<(String, FastMirrorRecord)> {
    let live = LIVE.lock().unwrap_or_else(|e| e.into_inner());
    live.iter()
        .map(|((pool, _), fm)| (pool.clone(), fm.clone()))
        .collect()
}

/// Records the remaining side of every mirror that lost its other one as the
/// only one that was written since. An operation on the pool keeps these
/// records itself.
pub(super) fn record_sole_writers(pool: &str, journal: &super::journal::Journal) -> Result<()> {
    if super::pool_busy(pool) {
        return Ok(());
    }
    let live: Vec<FastMirrorRecord> = LIVE
        .lock()
        .map_err(unavailable)?
        .iter()
        .filter(|((p, home_id), _)| p == pool && !shown_from_one_side(p, home_id))
        .map(|(_, fm)| fm.clone())
        .collect();
    let mut result = Ok(());
    for fm in live {
        if let Err(e) = record_live_fast_mirror_authority(pool, &fm, journal) {
            result = Err(e);
        }
    }
    result
}

fn stopped_sides_path(pool: &str) -> String {
    format!("pools/{pool}/stopped-sides")
}

pub(super) type StoppedSides = BTreeMap<String, BTreeSet<String>>;

/// Sides that failed a moment ago, and since when.
static FAILED_SIDES: std::sync::Mutex<FailedSides> = std::sync::Mutex::new(BTreeMap::new());
type FailedSides = BTreeMap<(String, String), (BTreeSet<String>, std::time::Instant)>;

/// The disks of mirror sides that failed while they were connected.
pub(super) fn stopped_sides(pool: &str, journal: &super::journal::Journal) -> Result<StoppedSides> {
    let path = stopped_sides_path(pool);
    if journal.exists(&path)? {
        journal.single(&path)
    } else {
        Ok(StoppedSides::new())
    }
}

/// Remembers which side md dropped although its disks are there, until other
/// disks take their place or the side is complete again.
pub(super) fn note_stopped_sides(pool: &str, journal: &super::journal::Journal) -> Result<()> {
    if super::pool_busy(pool) {
        return Ok(());
    }
    let before = stopped_sides(pool, journal)?;
    let mut now = before.clone();
    // After a disk was away, md still has the old device of it as failed.
    let there = |map: &str, disks: &BTreeSet<String>| {
        disks.iter().all(|disk| {
            !crate::storage::silent::gone(format!("/dev/disk/by-partuuid/{disk}"))
                && still_on(map, disk)
        })
    };
    // A new side that fails is on record with its rebuild.
    let rebuilt = replacement_job(pool, journal)?.map(|job| job.home_id);
    for (_, fm) in live_mirrors().into_iter().filter(|(p, _)| p == pool) {
        let key = (pool.to_owned(), fm.home_id.clone());
        let since = FAILED_SIDES.lock().map_err(unavailable)?.remove(&key);
        let sides = [&fm.ssd_side, &fm.hdd_side];
        if (now.get(&fm.home_id)).is_some_and(|disks| !sides.contains(&disks)) {
            now.remove(&fm.home_id);
        }
        let md = fast_mirror_md_path(pool, &fm.home_id);
        let Some(dir) = super::telemetry::md_dir(&md) else {
            continue;
        };
        let degraded = std::fs::read_to_string(dir.join("degraded"));
        if degraded.is_ok_and(|n| n.trim() == "0") {
            now.remove(&fm.home_id);
            continue;
        }
        if rebuilt.as_ref() == Some(&fm.home_id) {
            continue;
        }
        let Some(side) = live_survivor(pool, &fm)?.map(other_side) else {
            continue;
        };
        let map = fast_mirror_integrity_name(pool, &fm.home_id, side);
        let map = format!("/dev/mapper/{map}");
        let disks = fm.side(side);
        if md_calls_faulty(&md, &map)? && there(&map, disks) {
            let since = since.filter(|(before, _)| before == disks);
            let since = since.map_or_else(std::time::Instant::now, |(_, at)| at);
            if since.elapsed() >= super::absence::UNPLUGGING {
                now.insert(fm.home_id.clone(), disks.clone());
            }
            let mut failed = FAILED_SIDES.lock().map_err(unavailable)?;
            failed.insert(key, (disks.clone(), since));
        }
    }
    if now != before {
        tracing::warn!(pool, sides = ?now, "disks of a Fast mirror stopped working");
        journal.replace(&stopped_sides_path(pool), &now)?;
    }
    Ok(())
}

/// Whether this device is on the connected disk with this partition. One that was
/// unplugged and is back is a new disk, and what is open still uses the old one.
pub(super) fn still_on(device: &str, partition: &str) -> bool {
    let disks = |path: &str| {
        let device = std::fs::canonicalize(path).unwrap_or_default();
        let name = device.file_name().unwrap_or_default();
        disks_below(Path::new("/sys/class/block"), name)
    };
    let part = format!("/dev/disk/by-partuuid/{partition}");
    !disks(device).is_disjoint(&disks(&part))
}

fn disks_below(sys: &Path, name: &std::ffi::OsStr) -> BTreeSet<String> {
    let mut todo = vec![name.to_owned()];
    let mut disks = BTreeSet::new();
    while let Some(name) = todo.pop() {
        let Some(dir) = (!name.is_empty()).then(|| std::fs::canonicalize(sys.join(name))) else {
            continue;
        };
        let Ok(dir) = dir else { continue };
        let below = std::fs::read_dir(dir.join("slaves")).into_iter().flatten();
        let below: Vec<_> = below.flatten().map(|e| e.file_name()).collect();
        if below.is_empty() {
            let part = dir.join("partition").exists();
            let disk = if part { dir.parent() } else { Some(&*dir) };
            disks.extend(disk.and_then(|d| Some(d.file_name()?.to_string_lossy().into_owned())));
        }
        todo.extend(below);
    }
    disks
}

#[test]
fn a_disk_that_was_unplugged_and_is_back_is_not_the_one_in_use() {
    use std::os::unix::fs::symlink;
    let tmp = tempfile::tempdir().unwrap();
    let (class, devices) = (tmp.path().join("class"), tmp.path().join("devices"));
    std::fs::create_dir(&class).unwrap();
    let add = |path: &str, below: &[&str]| {
        let dir = devices.join(path);
        std::fs::create_dir_all(dir.join("slaves")).unwrap();
        for name in below {
            symlink("gone", dir.join("slaves").join(name)).unwrap();
        }
        if path.contains('/') {
            std::fs::write(dir.join("partition"), "").unwrap();
        }
        symlink(&dir, class.join(dir.file_name().unwrap())).unwrap();
    };
    // Records and files of a disk are on different partitions.
    add("sdb/sdb2", &[]);
    add("sdb/sdb3", &[]);
    add("dm-0", &["sdb3"]);
    add("dm-1", &["dm-0"]);
    let on = |name: &str| disks_below(&class, name.as_ref());
    assert_eq!(on("dm-1"), ["sdb".to_owned()].into());
    assert_eq!(on("dm-1"), on("sdb2"));
    std::fs::remove_dir_all(devices.join("sdb")).unwrap();
    add("sdc/sdc2", &[]);
    assert_eq!(on("sdc2"), ["sdc".to_owned()].into());
    assert!(on("dm-1").is_empty());
}

/// What a lone side's superblock said. It can't change while it is offline.
static PEEKED: std::sync::LazyLock<std::sync::Mutex<BTreeMap<String, bool>>> =
    std::sync::LazyLock::new(Default::default);

/// The side on record as the only one that was written since they parted.
pub(super) fn newest_side(
    pool: &str,
    fm: &FastMirrorRecord,
    journal: &super::journal::Journal,
) -> Result<Option<String>> {
    let path = fast_mirror_authority_path(pool, &fm.home_id);
    if !journal.exists(&path)? {
        return Ok(None);
    }
    let auth: Option<FastMirrorAuthority> = journal.single(&path)?;
    Ok(auth
        .filter(|auth| !authority_superseded_by_layout(auth, fm))
        .map(|auth| auth.authoritative_side))
}

/// Which side of a mirror has to go although the other one isn't on record as
/// the newest. `outrun` are the disks that the pool can't keep, `different` all
/// that came back with older copies of some folder.
pub(super) fn side_to_leave(
    pool: &str,
    fm: &FastMirrorRecord,
    outrun: &BTreeSet<String>,
    different: &BTreeSet<String>,
    journal: &super::journal::Journal,
) -> Result<Option<&'static str>> {
    if fm.saves_on.is_some()
        || fm.first_pass.is_some()
        || fm.side("ssd").is_disjoint(different) && fm.side("hdd").is_disjoint(different)
        || replacement_job(pool, journal)?.is_some_and(|job| job.home_id == fm.home_id)
    {
        return Ok(None);
    }
    let only = |disks: &BTreeSet<String>| {
        ["ssd", "hdd"].into_iter().find(|side| {
            !fm.side(side).is_disjoint(disks) && fm.side(other_side(side)).is_disjoint(disks)
        })
    };
    let stuck = only(outrun);
    Ok(match newest_side(pool, fm, journal)? {
        Some(newest) => stuck.filter(|side| *side == newest),
        // Nothing says that the two differ. If they don't, either can go.
        None => stuck.or(only(different)).or(Some("hdd")),
    })
}

/// The copy of the newest files to the side that stays.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum NewestCopy {
    No,
    Runs,
    Done,
    Failed,
}

/// Only such a copy uses both sides while one is on record as the newest.
pub(super) fn newest_copy(
    pool: &str,
    fm: &FastMirrorRecord,
    journal: &super::journal::Journal,
) -> Result<NewestCopy> {
    let Some(newest) = newest_side(pool, fm, journal)? else {
        return Ok(NewestCopy::No);
    };
    if replacement_job(pool, journal)?.is_some_and(|job| job.home_id == fm.home_id) {
        return Ok(NewestCopy::No);
    }
    let name = fast_mirror_integrity_name(pool, &fm.home_id, other_side(&newest));
    let map = std::fs::canonicalize(format!("/dev/mapper/{name}"));
    let md = super::telemetry::md_dir(&fast_mirror_md_path(pool, &fm.home_id));
    let (Ok(map), Some(md)) = (map, md) else {
        return Ok(NewestCopy::No);
    };
    let to = format!("dev-{}", map.file_name().unwrap_or_default().display());
    Ok(copy_state(&md, &to))
}

fn copy_state(md: &Path, to: &str) -> NewestCopy {
    let read = |file: &Path| std::fs::read_to_string(file).map(|v| v.trim().to_owned());
    let Ok(state) = read(&md.join(to).join("state")) else {
        return NewestCopy::No;
    };
    let action = read(&md.join("sync_action")).unwrap_or_default();
    if state.split(',').any(|s| s == "faulty") {
        return NewestCopy::Failed;
    }
    if action != "idle" {
        return NewestCopy::Runs;
    }
    // md goes on after a part that it can't read, and only notes it here.
    let complete = read(&md.join("degraded")).is_ok_and(|n| n == "0")
        && std::fs::read_dir(md).is_ok_and(|dir| {
            dir.flatten()
                .filter(|e| e.file_name().to_string_lossy().starts_with("dev-"))
                .all(|e| {
                    ["bad_blocks", "unacknowledged_bad_blocks"]
                        .iter()
                        .all(|list| read(&e.path().join(list)).is_ok_and(|v| v.is_empty()))
                })
        });
    if complete {
        NewestCopy::Done
    } else {
        NewestCopy::Failed
    }
}

#[test]
fn a_copy_with_unreadable_parts_is_not_done() {
    let dir = tempfile::tempdir().unwrap();
    let put = |file: &str, text: &str| {
        let path = dir.path().join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    };
    let state = || copy_state(dir.path(), "dev-b");
    assert_eq!(state(), NewestCopy::No);
    for side in ["dev-a", "dev-b"] {
        put(&format!("{side}/state"), "in_sync\n");
        put(&format!("{side}/bad_blocks"), "");
        put(&format!("{side}/unacknowledged_bad_blocks"), "");
    }
    put("degraded", "1\n");
    put("sync_action", "recover\n");
    assert_eq!(state(), NewestCopy::Runs);
    put("sync_action", "idle\n");
    assert_eq!(state(), NewestCopy::Failed);
    put("degraded", "0\n");
    assert_eq!(state(), NewestCopy::Done);
    put("dev-a/bad_blocks", "4096 128\n");
    assert_eq!(state(), NewestCopy::Failed);
    put("dev-a/bad_blocks", "");
    put("dev-b/state", "faulty\n");
    assert_eq!(state(), NewestCopy::Failed);
}

/// Records which side has the newest files if nothing says it yet. If both have
/// them, that is the one that stays.
pub(super) fn find_newest(
    pool: &str,
    fm: &FastMirrorRecord,
    leaves: &str,
    members: &[super::Member],
    journal: &super::journal::Journal,
) -> Result<()> {
    let mut heads = BTreeMap::new();
    for side in ["ssd", "hdd"] {
        let name = fast_mirror_integrity_name(pool, &fm.home_id, side);
        let backing = side_backing(pool, fm, side, members)
            .ok_or_else(|| unavailable("a side of the Fast mirror is not connected"))?;
        heads.insert(side, examine_side_replayed(&backing, &name, &fm.md_uuid)?);
    }
    let (ssd, hdd) = (heads.get("ssd"), heads.get("hdd"));
    let side = match evaluate_p12_authority(ssd, hdd, &fm.md_uuid, None, false) {
        P12Verdict::DegradedSingleSide { side } if heads[side.as_str()].whole() => side,
        P12Verdict::HealthyMatch if heads.values().all(MdExamineInfo::whole) => {
            other_side(leaves).to_owned()
        }
        _ => return Err(invalid(SIDES_DISAGREE)),
    };
    close_fast_mirror(pool, &fm.home_id)?;
    record_fast_mirror_survivor(pool, fm, &side, journal).map(drop)
}

pub(super) const NEWEST_HAS_GAPS: &str = "the side with the newest files has parts that failed";

/// Reuse only the read-only source left by a previous copy. The next
/// copy still examines both sides and checks authority before adding a spare.
pub(super) fn reset_copy_target(
    pool: &str,
    fm: &FastMirrorRecord,
    from: &str,
    members: &[super::Member],
) -> Result<()> {
    let root = fast_mirror_mount_path(pool, &fm.home_id);
    let md = fast_mirror_md_path(pool, &fm.home_id);
    let name = |side| fast_mirror_integrity_name(pool, &fm.home_id, side);
    let backing =
        |side| side_backing(pool, fm, side, members).ok_or_else(|| invalid(SIDES_DISAGREE));
    require(
        live_survivor(pool, fm)? == Some(from)
            && md_uuid(&md)? == fm.md_uuid
            && super::readiness::verify_mount_backing_device_in_set(&root, &[&md])?
            && super::guard::verify_dm_identity(&name(from), None, Some(&backing(from)?))?,
        SIDES_DISAGREE,
    )?;
    let map = format!("/dev/mapper/{}", name(from));
    let head = super::linux::command("mdadm", &["--examine", &map])?;
    let info = parse_md_examine(&head)?;
    require(
        info.array_uuid == fm.md_uuid && info.whole() && !head.contains("Bad Block Log"),
        SIDES_DISAGREE,
    )?;
    let to = other_side(from);
    super::guard::verified_dm_close(&name(to), None, Some(&backing(to)?))
}

/// Starts to copy all files from the side that leaves to the other one, whose
/// older files are given up. The side that leaves stays the newest, and its
/// files are shown meanwhile.
pub(super) fn copy_newest(
    pool: &str,
    fm: &FastMirrorRecord,
    leaves: &str,
    members: &[super::Member],
    journal: &super::journal::Journal,
) -> Result<()> {
    let to = other_side(leaves);
    let mut heads = BTreeMap::new();
    for side in [leaves, to] {
        let name = fast_mirror_integrity_name(pool, &fm.home_id, side);
        let backing = side_backing(pool, fm, side, members)
            .ok_or_else(|| unavailable("a side of the Fast mirror is not connected"))?;
        match examine_side_replayed(&backing, &name, &fm.md_uuid) {
            Ok(head) => drop(heads.insert(side, head)),
            // A copy that stopped right after its start leaves a side without
            // a superblock.
            Err(e) => {
                tracing::warn!(pool, home = %fm.home_id, side, %e, "Fast mirror side not readable")
            }
        }
    }
    require(
        newest_side(pool, fm, journal)?.as_deref() == Some(leaves),
        SIDES_DISAGREE,
    )?;
    if let Some(other) = heads.get(to) {
        let newest = (heads.get(leaves)).ok_or_else(|| invalid("the newest side is unreadable"))?;
        require(may_copy_over(newest, other, to), SIDES_DISAGREE)?;
    }
    // md skips such parts, so a copy would miss them. Without the list, they
    // could be older than the rest.
    let name = fast_mirror_integrity_name(pool, &fm.home_id, leaves);
    let head = super::linux::command("mdadm", &["--examine", &format!("/dev/mapper/{name}")])?;
    require(!head.contains("bad blocks present"), NEWEST_HAS_GAPS)?;
    // Nothing is given up before the newest files are open.
    show_fast_mirror(pool, fm, members, journal, Some(leaves), true)?;
    std::fs::read_dir(fast_mirror_mount_path(pool, &fm.home_id))
        .and_then(|mut dir| dir.next().transpose())
        .map_err(unavailable)?;
    require(
        record_live_fast_mirror_authority(pool, fm, journal)?
            .is_some_and(|auth| auth.authoritative_side == leaves),
        "the side with the newest files did not open",
    )?;
    let name = fast_mirror_integrity_name(pool, &fm.home_id, to);
    let map = format!("/dev/mapper/{name}");
    // Showing the other side closed this one with all of its layers.
    let backing = side_backing(pool, fm, to, members)
        .ok_or_else(|| unavailable("a side of the Fast mirror is not connected"))?;
    open_side(&backing, &name)?;
    if heads.contains_key(to) {
        super::linux::command("mdadm", &["--zero-superblock", "--force", &map])?;
    }
    super::failpoint("newest-copy-side-cleared")?;
    // Unlike --add, this never trusts any of the old content.
    let md = fast_mirror_md_path(pool, &fm.home_id);
    let mut args = vec!["--manage", &md, "--add-spare"];
    if to == "hdd" {
        args.push("--write-mostly");
    }
    args.push(&map);
    super::linux::command("mdadm", &args)?;
    // After a read error md goes on behind it, and only this list tells.
    let head = super::linux::command("mdadm", &["--examine", &map])?;
    if !head.contains("Bad Block Log") {
        drop_newest_copy(pool, fm, leaves)?;
        return Err(invalid("the new side can't note what it misses"));
    }
    // md is idle for a moment before it starts to copy.
    for _ in 0..12 {
        if newest_copy(pool, fm, journal)? != NewestCopy::Failed {
            return Ok(());
        }
        std::thread::sleep(std::time::Duration::from_millis(250));
    }
    Err(unavailable("the copy did not start"))
}

/// Takes out the side that a failed copy leaves with gaps. md may have it as a
/// full one, which would then seem to go on alone if the newest one drops out.
pub(super) fn drop_newest_copy(pool: &str, fm: &FastMirrorRecord, leaves: &str) -> Result<()> {
    let md = fast_mirror_md_path(pool, &fm.home_id);
    let name = fast_mirror_integrity_name(pool, &fm.home_id, other_side(leaves));
    let map = format!("/dev/mapper/{name}");
    // After a read error of the last side, md reports this as failed even when
    // it did it. A side that is still in use can't be removed.
    if let Err(e) = super::linux::command("mdadm", &["--manage", &md, "--fail", &map]) {
        tracing::warn!(pool, home = %fm.home_id, %e, "the new side was not marked");
    }
    super::linux::command("mdadm", &["--manage", &md, "--remove", &map])?;
    super::linux::command("mdadm", &["--zero-superblock", "--force", &map]).map(drop)
}

/// Records the side that got everything as the newest. The mirror is closed.
pub(super) fn end_newest_copy(
    pool: &str,
    fm: &FastMirrorRecord,
    leaves: &str,
    members: &[super::Member],
    journal: &super::journal::Journal,
) -> Result<()> {
    let to = other_side(leaves);
    let mut heads = Vec::new();
    for side in [leaves, to] {
        let name = fast_mirror_integrity_name(pool, &fm.home_id, side);
        let backing = side_backing(pool, fm, side, members)
            .ok_or_else(|| unavailable("a side of the Fast mirror is not connected"))?;
        heads.push(examine_side_replayed(&backing, &name, &fm.md_uuid)?);
    }
    close_fast_mirror(pool, &fm.home_id)?;
    require(
        heads[0].events == heads[1].events && heads.iter().all(|h| h.whole() && h.ran_together()),
        "the sides of the Fast mirror still differ",
    )?;
    let path = fast_mirror_authority_path(pool, &fm.home_id);
    let before: Option<FastMirrorAuthority> = journal.single(&path)?;
    let next = FastMirrorAuthority {
        authoritative_side: to.into(),
        fenced_peer_members: fm.side(leaves).iter().cloned().collect(),
        degraded_writer_epoch: before
            .as_ref()
            .map_or(1, |a| a.degraded_writer_epoch.saturating_add(1)),
        md_uuid: fm.md_uuid.clone(),
        authoritative_members: fm.side(to).iter().cloned().collect(),
    };
    persist_fast_mirror_authority_durable(
        pool,
        &fm.home_id,
        &path,
        before.as_ref(),
        &next,
        journal,
    )?;
    let mut peeked = PEEKED.lock().map_err(unavailable)?;
    for side in ["ssd", "hdd"] {
        peeked.remove(&fast_mirror_integrity_name(pool, &fm.home_id, side));
    }
    Ok(())
}

pub(super) fn newest_copy_percent(pool: &str, fm: &FastMirrorRecord) -> Option<u64> {
    let md = super::telemetry::md_dir(&fast_mirror_md_path(pool, &fm.home_id))?;
    let done = std::fs::read_to_string(md.join("sync_completed")).ok()?;
    let (done, all) = done.trim().split_once(" / ")?;
    let (done, all): (u64, u64) = (done.parse().ok()?, all.parse().ok()?);
    done.checked_mul(100)?.checked_div(all)
}

/// Whether nothing speaks against the newest side: it is complete, and the
/// other one neither ran without it nor got further, or is only partly copied.
/// md writes the two one after the other, so a cut can leave one count between.
fn may_copy_over(newest: &MdExamineInfo, other: &MdExamineInfo, side: &str) -> bool {
    newest.whole()
        && (other.rebuilding
            || !other.ran_alone(side)
                && other.events <= newest.events + u64::from(other.ran_together()))
}

#[test]
fn only_a_side_that_never_ran_alone_is_copied_over() {
    let head = |events, array_state: &str, rebuilding| MdExamineInfo {
        array_uuid: "u".into(),
        events,
        state: "clean".into(),
        array_state: array_state.into(),
        device_role: "Active device 1".into(),
        updated: String::new(),
        rebuilding,
    };
    let newest = head(9, ".A", false);
    assert!(may_copy_over(&newest, &head(7, "AA", false), "ssd"));
    assert!(may_copy_over(&newest, &head(10, "AA", true), "ssd"));
    assert!(!may_copy_over(&newest, &head(7, "A.", false), "ssd"));
    assert!(!may_copy_over(&newest, &head(11, "AA", false), "ssd"));
    assert!(!may_copy_over(
        &head(9, ".A", true),
        &head(7, "AA", false),
        "ssd"
    ));
}

pub(super) const SIDE_BEHIND: &str =
    "not checked, one side of the Fast mirror is out of date. Rebuild it first";

/// Whether both sides of this home are connected but only one has the newest
/// files. Nothing can be compared until the other one is rebuilt.
pub(super) fn side_behind(
    pool: &str,
    layout: &super::Layout,
    area: &str,
    journal: &super::journal::Journal,
) -> Result<bool> {
    let mut mirrors = layout.fast_mirrors.iter();
    let Some(fm) = mirrors.find(|f| f.fs_uuid == area) else {
        return Ok(false);
    };
    Ok(layout.side_left(fm).is_none()
        && !layout.home_uses(area, |m| layout.local.missing.contains(m))
        && newest_side(pool, fm, journal)?.is_some())
}

/// The mirrors whose newest files are on one of these members.
pub(super) fn outdated_without(
    pool: &str,
    mirrors: &[FastMirrorRecord],
    missing: &BTreeSet<String>,
    journal: &super::journal::Journal,
) -> Result<BTreeSet<String>> {
    let mut found = BTreeSet::new();
    for fm in mirrors {
        let own = match newest_side(pool, fm, journal)?.as_deref() {
            Some("ssd") => &fm.ssd_side,
            Some("hdd") => &fm.hdd_side,
            _ => continue,
        };
        if !own.is_disjoint(missing) {
            found.insert(fm.fs_uuid.clone());
        }
    }
    Ok(found)
}

/// The mirror whose newest files may be only on this disk: the other side isn't
/// on record as the newest, or newer files are kept on this one.
pub(super) fn holds_newest<'a>(
    pool: &str,
    mirrors: &'a [FastMirrorRecord],
    members: &[super::Member],
    guid: &str,
    journal: &super::journal::Journal,
) -> Result<Option<&'a FastMirrorRecord>> {
    for fm in mirrors {
        if newer_copy(pool, &fm.home_id, members, journal)?
            .is_some_and(|copy| copy.disks.iter().any(|m| m.records_guid == guid))
        {
            return Ok(Some(fm));
        }
        let side = match (fm.ssd_side.contains(guid), fm.hdd_side.contains(guid)) {
            (true, _) => "ssd",
            (_, true) => "hdd",
            _ => continue,
        };
        if newest_side(pool, fm, journal)?.as_deref() != Some(other_side(side)) {
            return Ok(Some(fm));
        }
    }
    Ok(None)
}

/// Whether the side without these members has every file, because both sides are
/// the same now or it is on record as the newest.
pub(super) fn settled_without(
    pool: &str,
    fm: &FastMirrorRecord,
    members: &[super::Member],
    gone: &BTreeSet<String>,
    journal: &super::journal::Journal,
) -> Result<bool> {
    let kept = if fm.ssd_side.is_disjoint(gone) {
        "ssd"
    } else {
        "hdd"
    };
    let job = format!("pools/{pool}/fast-mirror-replace-job");
    let replaced = journal.exists(&job)?
        && journal
            .single::<Option<FastMirrorReplaceJob>>(&job)?
            .is_some_and(|job| job.home_id == fm.home_id);
    if replaced {
        return Ok(false);
    }
    if let Some(newest) = newest_side(pool, fm, journal)? {
        return Ok(newest == kept);
    }
    let status = probe_fast_mirror_status(pool, fm, members);
    Ok(status.mounted && !status.degraded && status.first_pass.is_none())
}

/// Whether going on with only these disks would leave an older copy.
pub(super) fn older_copy_without(
    pool: &str,
    fm: &FastMirrorRecord,
    kept: &[super::Member],
    journal: &super::journal::Journal,
) -> Result<Option<OlderCopy>> {
    let has = |guids: &BTreeSet<String>| {
        guids
            .iter()
            .all(|g| kept.iter().any(|m| &m.records_guid == g))
    };
    let side = match (has(&fm.ssd_side), has(&fm.hdd_side)) {
        (true, false) => "ssd",
        (false, true) => "hdd",
        _ => return Ok(None),
    };
    let older = |certain| {
        Some(OlderCopy {
            side: side.into(),
            certain,
        })
    };
    if let Some(newest) = newest_side(pool, fm, journal)? {
        return Ok((newest != side).then(|| older(true)).flatten());
    }
    // A side that is only shown while a disk is missing proves nothing.
    if super::linux::mounted(&fast_mirror_mount_path(pool, &fm.home_id), &fm.fs_uuid, 5)?
        && !shown_from_one_side(pool, &fm.home_id)
    {
        return Ok(None);
    }
    if !seen_together(pool, fm, journal)? {
        return Ok(older(false));
    }
    let name = fast_mirror_integrity_name(pool, &fm.home_id, side);
    let known = PEEKED.lock().map_err(unavailable)?.get(&name).copied();
    let newest = match (known, side_backing(pool, fm, side, kept)) {
        (Some(newest), _) => newest,
        (None, Some(dev)) => {
            let alone = if side == "ssd" { "A." } else { ".A" };
            let map = format!("/dev/mapper/{name}");
            // Nobody else may open this side meanwhile.
            let newest = journal.decide(|| {
                let info = if Path::new(&map).exists() {
                    examine_mapping(&map)
                } else {
                    examine_side_readonly(&dev, &format!("{name}-ro"))
                };
                let newest = info?.array_state == alone;
                PEEKED.lock().map_err(unavailable)?.insert(name, newest);
                Ok(newest)
            });
            newest.unwrap_or(false)
        }
        (None, None) => false,
    };
    Ok((!newest).then(|| older(false)).flatten())
}

/// The disks that hold or may hold newer files than the copy in use. It stays
/// on record after the mirror was rebuilt on other disks.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct NewerCopy {
    pub disks: Vec<super::Member>,
    pub folders: Vec<String>,
    pub md_uuid: String,
    pub certain: bool,
    pub opened: i64,
    /// Where the newer files were copied to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub copied: Option<String>,
}

pub(super) fn newer_copy_path(pool: &str, home_id: &str) -> String {
    format!("pools/{pool}/fast-mirror-newer-{home_id}")
}

/// The disks to keep because of newer files. A disk that serves this pool
/// again was erased for that.
pub(super) fn newer_copy(
    pool: &str,
    home_id: &str,
    members: &[super::Member],
    journal: &super::journal::Journal,
) -> Result<Option<NewerCopy>> {
    let path = newer_copy_path(pool, home_id);
    if !journal.exists(&path)? {
        return Ok(None);
    }
    let copy: Option<NewerCopy> = journal.single(&path)?;
    Ok(copy.and_then(|mut copy| {
        copy.disks
            .retain(|d| members.iter().all(|m| m.disk.serial != d.disk.serial));
        (!copy.disks.is_empty()).then_some(copy)
    }))
}

/// Makes the only connected copy the current one, as the owner decided. The
/// next activation opens it.
pub(super) fn open_older_copy(
    pool: &str,
    fm: &FastMirrorRecord,
    layout: &super::Layout,
    journal: &super::journal::Journal,
) -> Result<()> {
    let found = undecided(pool, &fm.home_id)
        .and_then(|found| found.older_copy())
        .ok_or_else(|| invalid("no older copy waits to be opened"))?;
    let (own, other) = if found.side == "ssd" {
        (&fm.ssd_side, &fm.hdd_side)
    } else {
        (&fm.hdd_side, &fm.ssd_side)
    };
    // One lost disk makes a side of several disks unreadable.
    let on_other = |m: &&super::Member| other.contains(&m.records_guid);
    require(
        layout.retired.iter().any(|m| on_other(&m)),
        "the disk with the newer files is still part of the pool",
    )?;
    let disks: Vec<_> = layout
        .retired
        .iter()
        .chain(&layout.members)
        .filter(on_other)
        .cloned()
        .collect();
    let auth_path = fast_mirror_authority_path(pool, &fm.home_id);
    let existing: Option<FastMirrorAuthority> = if journal.exists(&auth_path)? {
        journal.single(&auth_path)?
    } else {
        None
    };
    // The newer files are on record before the older copy can be written. A
    // power cut before the second record brings the question back.
    journal.replace(
        &newer_copy_path(pool, &fm.home_id),
        &Some(NewerCopy {
            disks,
            folders: layout
                .folders
                .iter()
                .filter(|f| f.area == fm.fs_uuid && f.retained_until.is_none())
                .map(|f| f.name.clone())
                .collect(),
            md_uuid: fm.md_uuid.clone(),
            certain: found.certain,
            opened: crate::storage::now(),
            copied: None,
        }),
    )?;
    super::failpoint("fast-mirror-older-before-authority")?;
    persist_fast_mirror_authority_durable(
        pool,
        &fm.home_id,
        &auth_path,
        existing.as_ref(),
        &FastMirrorAuthority {
            authoritative_side: found.side,
            fenced_peer_members: other.iter().cloned().collect(),
            degraded_writer_epoch: existing
                .as_ref()
                .map_or(1, |a| a.degraded_writer_epoch.saturating_add(1)),
            md_uuid: fm.md_uuid.clone(),
            authoritative_members: own.iter().cloned().collect(),
        },
        journal,
    )
}

/// Which SSD a running cache mirror goes on with after it lost the other one.
fn lone_cache_leg(pool: &str, ca: &CacheAttachmentRecord) -> Result<Option<usize>> {
    let leg = |i| format!("/dev/mapper/{}", cache_integrity_name(pool, &ca.home_id, i));
    detect_live_md_degraded_survivor(&cache_md_path(pool, &ca.home_id), &leg(0), &leg(1))
}

/// The SSD that a running cache mirror lost.
pub(super) fn broken_cache_ssd<'a>(pool: &str, ca: &'a CacheAttachmentRecord) -> Option<&'a str> {
    let works = lone_cache_leg(pool, ca).ok()??;
    let mut members = ca.cache_members.iter();
    (members.len() == 2).then(|| members.nth(1 - works).map(String::as_str))?
}

/// Whether a mirrored cache goes on without this SSD. Anything unclear counts
/// as no.
pub(super) fn other_cache_ssd_works(pool: &str, ca: &CacheAttachmentRecord, ssd: &str) -> bool {
    let md = super::telemetry::md_dir(&cache_md_path(pool, &ca.home_id));
    ca.cache_members.len() != 2
        || !ca.cache_members.contains(ssd)
        || super::telemetry::disks_missing(md.as_deref()) == Some(0)
        || broken_cache_ssd(pool, ca) == Some(ssd)
}

/// Whether this connected SSD can hold saves that the server can't prove to be
/// on the other one as well. Its mirror proves that only once it left this SSD
/// out, which it does if the SSD fails or is taken out.
pub(super) fn holds_cached_saves(
    ca: &CacheAttachmentRecord,
    ssd: &str,
    left_out: Option<&str>,
) -> bool {
    ca.cache_members.contains(ssd) && !ca.exclusively_write_through() && left_out != Some(ssd)
}

/// Whether a cache lost an SSD, by `gone` or by its mirror, and what is left
/// has every save. Anything unclear counts as no.
pub(super) fn complete_without(
    pool: &str,
    ca: &CacheAttachmentRecord,
    members: &[super::Member],
    gone: impl Fn(&str) -> bool,
    journal: &super::journal::Journal,
) -> Result<bool> {
    let lost: Vec<bool> = ca.cache_members.iter().map(|m| gone(m)).collect();
    let mut current = lone_cache_leg(pool, ca)?;
    if ca.exclusively_write_through() {
        return Ok(saves_complete(false, &lost, current));
    }
    if !mirrored_write_back(ca) {
        return Ok(false);
    }
    if current.is_none() {
        if Path::new(&cache_md_path(pool, &ca.home_id)).exists() {
            for (out, lost) in lost.iter().enumerate() {
                if *lost && only_one_pulled(pool, ca, members, out)? {
                    current = Some(1 - out);
                }
            }
        } else if let Some(auth) = recorded_authority(pool, ca, journal)? {
            let mut sides = ca.cache_members.iter();
            current = sides.position(|m| *m == auth.authoritative_member);
        }
    }
    if Path::new(&format!("/dev/mapper/{}", cache_dm_name(pool, &ca.home_id))).exists()
        && stopped_working(pool, ca)
    {
        return Ok(false);
    }
    let left = current.and_then(|i| ca.cache_members.iter().nth(i));
    let left = left.and_then(|id| members.iter().find(|m| m.records_guid == *id));
    Ok(saves_complete(true, &lost, current) && left.is_some_and(super::cache_ssd::reads_now))
}

/// `current` is the side that is proven to have everything the mirror had when
/// it lost the other one.
fn saves_complete(write_back: bool, lost: &[bool], current: Option<usize>) -> bool {
    if write_back {
        lost.len() == 2 && current.is_some_and(|i| !lost[i])
    } else {
        current.is_some() || lost.contains(&true)
    }
}

#[test]
fn a_lost_cache_ssd_is_harmless_only_if_nothing_is_lost_with_it() {
    for (write_back, lost, current, harmless) in [
        (false, vec![true], None, true),
        (false, vec![true, true], None, true),
        (false, vec![false, false], Some(1), true),
        (false, vec![false, false], None, false),
        (true, vec![true, false], Some(1), true),
        // The mirror noticed it before the disk is on record.
        (true, vec![false, false], Some(0), true),
        (true, vec![true, false], None, false),
        (true, vec![true, true], Some(1), false),
        (true, vec![false, true], Some(1), false),
        (true, vec![false, false], None, false),
        (true, vec![true], Some(0), false),
    ] {
        assert_eq!(
            saves_complete(write_back, &lost, current),
            harmless,
            "{write_back} {lost:?} {current:?}"
        );
    }
}

/// Whether the disk below a mapping was removed from the kernel. One that is
/// connected again is a new device there, even if it is the same disk.
fn lost_its_disk(map: &str) -> Result<bool> {
    let mut maps = vec![vec![map.to_owned()]];
    while let Some(map) = maps.pop() {
        let mut args = vec!["deps", "-o", "devno"];
        args.extend(map.iter().map(String::as_str));
        let out = super::linux::command("dmsetup", &args)?;
        for device in out.split('(').skip(1) {
            let (major, minor) = device
                .split_once(')')
                .and_then(|(numbers, _)| numbers.split_once(", "))
                .ok_or_else(|| invalid("unknown device below a mapping"))?;
            let sys = format!("/sys/dev/block/{major}:{minor}");
            if !Path::new(&sys).exists() || crate::storage::silent::given_up(Path::new(&sys)) {
                return Ok(true);
            }
            if Path::new(&sys).join("dm").exists() {
                maps.push(["-j", major, "-m", minor].map(str::to_owned).to_vec());
            }
            // A side of several disks is an array of its own.
            if Path::new(&sys).join("md").exists() {
                for part in std::fs::read_dir(format!("{sys}/slaves")).map_err(unavailable)? {
                    let part = part.map_err(unavailable)?.path().join("dm/name");
                    let name = std::fs::read_to_string(part).map_err(unavailable)?;
                    maps.push(vec![format!("/dev/mapper/{}", name.trim())]);
                }
            }
        }
    }
    Ok(false)
}

/// Whether one SSD of a mirror was pulled out while both held the same, and
/// the other one works.
fn only_one_pulled(
    pool: &str,
    ca: &CacheAttachmentRecord,
    members: &[super::Member],
    gone: usize,
) -> Result<bool> {
    let leg = |i| format!("/dev/mapper/{}", cache_integrity_name(pool, &ca.home_id, i));
    let left = ca.cache_members.iter().nth(1 - gone);
    let left = left.into_iter().cloned().collect();
    let md = cache_md_path(pool, &ca.home_id);
    only_leg_pulled(&md, &leg(gone), &leg(1 - gone), &left, members)
}

fn only_leg_pulled(
    md: &str,
    gone: &str,
    stays: &str,
    left: &BTreeSet<String>,
    members: &[super::Member],
) -> Result<bool> {
    let Ok(md) = std::fs::canonicalize(md) else {
        return Ok(false);
    };
    let sys = Path::new("/sys/block")
        .join(md.file_name().unwrap_or_default())
        .join("md");
    let reads = |file: &str, wanted: &[&str]| {
        std::fs::read_to_string(sys.join(file)).is_ok_and(|v| wanted.contains(&v.trim()))
    };
    let works = |id: &String| {
        let mut all = members.iter();
        all.find(|m| m.records_guid == *id)
            .is_some_and(|m| super::absence::attached(m) && super::cache_ssd::reads_now(m))
    };
    Ok(reads("degraded", &["0"])
        && reads("sync_action", &["idle"])
        && reads("resync_start", &["none"])
        && reads(
            "array_state",
            &["clean", "active", "active-idle", "write-pending"],
        )
        && lost_its_disk(gone)?
        && !lost_its_disk(stays)?
        && !left.is_empty()
        && left.iter().all(works))
}

/// Remembers that the side of a Fast mirror that stays has every save, because
/// the other one was pulled out while both held the same. The mirror can't show
/// that any more once it is closed. The pulled side stays valid until the pool
/// goes on without it.
pub(super) fn remember_pulled_side(
    pool: &str,
    fm: &FastMirrorRecord,
    members: &[super::Member],
    missing: &BTreeSet<String>,
    journal: &super::journal::Journal,
) -> Result<()> {
    let gone = match (
        fm.ssd_side.is_disjoint(missing),
        fm.hdd_side.is_disjoint(missing),
    ) {
        (false, true) => "ssd",
        (true, false) => "hdd",
        _ => return Ok(()),
    };
    let stays = other_side(gone);
    let map = |side| {
        format!(
            "/dev/mapper/{}",
            fast_mirror_integrity_name(pool, &fm.home_id, side)
        )
    };
    let md = fast_mirror_md_path(pool, &fm.home_id);
    let pulled = || only_leg_pulled(&md, &map(gone), &map(stays), fm.side(stays), members);
    let name = fast_mirror_integrity_name(pool, &fm.home_id, stays);
    let known = PEEKED.lock().map_err(unavailable)?.get(&name) == Some(&true);
    let replaced = replacement_job(pool, journal)?.is_some_and(|j| j.home_id == fm.home_id);
    if known || replaced || newest_side(pool, fm, journal)?.is_some() || !pulled()? {
        return Ok(());
    }
    std::thread::sleep(std::time::Duration::from_secs(3));
    journal.decide(|| {
        if pulled()? {
            tracing::warn!(pool, home = %fm.home_id, gone, "a side of a Fast mirror was pulled out, the other one has every save");
            PEEKED.lock().map_err(unavailable)?.insert(name, true);
        }
        Ok(())
    })
}

/// Records the side that is left as the newest, if it is known to have every
/// save, before the pool goes on without the other one.
pub(super) fn go_on_with_side(
    pool: &str,
    fm: &FastMirrorRecord,
    gone: &BTreeSet<String>,
    journal: &super::journal::Journal,
) -> Result<()> {
    let stays = match (fm.ssd_side.is_disjoint(gone), fm.hdd_side.is_disjoint(gone)) {
        (false, true) => "hdd",
        (true, false) => "ssd",
        _ => return Ok(()),
    };
    let name = fast_mirror_integrity_name(pool, &fm.home_id, stays);
    let whole = PEEKED.lock().map_err(unavailable)?.get(&name) == Some(&true);
    if whole && newest_side(pool, fm, journal)?.is_none() {
        record_fast_mirror_survivor(pool, fm, stays, journal)?;
    }
    Ok(())
}

/// While nothing is saved, a running mirror doesn't notice that an SSD was
/// pulled out. The record comes first, so that no start can use the pulled SSD
/// after the other one has gone on alone.
fn leave_out_pulled(
    pool: &str,
    ca: &CacheAttachmentRecord,
    members: &[super::Member],
    gone: &str,
    journal: &super::journal::Journal,
) -> Result<()> {
    let Some(gone) = ca.cache_members.iter().position(|m| m == gone) else {
        return Ok(());
    };
    if !only_one_pulled(pool, ca, members, gone)? {
        return Ok(());
    }
    std::thread::sleep(std::time::Duration::from_secs(3));
    journal.decide(|| {
        if !only_one_pulled(pool, ca, members, gone)? {
            return Ok(());
        }
        record_cache_survivor(pool, ca, 1 - gone, journal)?;
        let leg = format!(
            "/dev/mapper/{}",
            cache_integrity_name(pool, &ca.home_id, gone)
        );
        tracing::warn!(pool, home = %ca.home_id, "cache SSD pulled out, its mirror goes on with the other one");
        super::linux::command(
            "mdadm",
            &[
                "--manage",
                &cache_md_path(pool, &ca.home_id),
                "--fail",
                &leg,
            ],
        )
        .map(drop)
    })
}

/// Both SSDs of a cache mirror held the same when the server last stopped. The
/// cache can only be opened once this note is used up.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct ClosedMirror {
    revision: String,
    attachment_generation: u64,
    array_uuid: String,
    events: BTreeMap<String, u64>,
}

impl ClosedMirror {
    /// The shutdown itself counts twice at most: when the cache writes its last
    /// bookkeeping and when the mirror stops. A bigger step means that something
    /// else used this SSD since.
    fn proves(
        &self,
        ca: &CacheAttachmentRecord,
        revision: &str,
        member: &str,
        now: &MdExamineInfo,
    ) -> bool {
        self.revision == revision
            && self.attachment_generation == ca.attachment_generation
            && self.array_uuid == now.array_uuid
            && self
                .events
                .get(member)
                .is_some_and(|then| (*then..=then.saturating_add(2)).contains(&now.events))
    }
}

fn closed_mirror_path(pool: &str, home_id: &str) -> String {
    format!("pools/{pool}/cache-closed-{home_id}")
}

/// Has to succeed before anything can write to this cache again.
pub(super) fn use_up_closed_mirror(
    pool: &str,
    home_id: &str,
    journal: &super::journal::Journal,
) -> Result<()> {
    journal
        .consume(&closed_mirror_path(pool, home_id))
        .map(drop)
}

/// After a restart of the service, a cache that is still set up can be opened
/// for writing without being assembled again.
pub(super) fn use_up_loaded_mirrors(
    pool: &str,
    layout: &super::Layout,
    journal: &super::journal::Journal,
) -> Result<()> {
    for ca in &layout.cache_attachments {
        if Path::new(&cache_md_path(pool, &ca.home_id)).exists() {
            use_up_closed_mirror(pool, &ca.home_id, journal)?;
        }
    }
    Ok(())
}

fn mirrored_write_back(ca: &CacheAttachmentRecord) -> bool {
    ca.cache_members.len() == 2
        && !ca.exclusively_write_through()
        && matches!(ca.ownership, CacheOwnership::Attached { .. })
}

/// Closes the mirrored caches of a pool when the server stops. The next start
/// can then go on with either SSD.
pub(super) fn close_mirrors(pool: &str, journal: &super::journal::Journal) {
    let Some(snapshot) = super::store::get_cached_layout_snapshot(pool) else {
        return;
    };
    let layout = &snapshot.layout;
    for ca in layout
        .cache_attachments
        .iter()
        .filter(|c| mirrored_write_back(c))
    {
        if let Err(e) = close_mirror(pool, ca, layout, &snapshot.revision.digest, journal) {
            tracing::warn!(pool, home = %ca.home_id, %e, "the next start needs both SSDs of this cache");
        }
    }
}

fn close_mirror(
    pool: &str,
    ca: &CacheAttachmentRecord,
    layout: &super::Layout,
    revision: &str,
    journal: &super::journal::Journal,
) -> Result<()> {
    require(
        recorded_authority(pool, ca, journal)?.is_none(),
        "one of the SSDs is out of date",
    )?;
    let (_, _, dir) = resolve_cache_origin(pool, &ca.home_id, layout)?;
    if !super::activation::option(&dir, "ro")? {
        // Parity homes are closed before this, if they can be.
        require(
            layout.parity_sets.iter().all(|p| p.home_id != ca.home_id),
            "home still open",
        )?;
        super::linux::command("mount", &["-o", "remount,ro", &dir])?;
        require(super::activation::option(&dir, "ro")?, "home still open")?;
    }
    hold_write_back(pool, &ca.home_id, true)?;
    let md = std::fs::canonicalize(cache_md_path(pool, &ca.home_id)).map_err(unavailable)?;
    let sys = Path::new("/sys/block")
        .join(md.file_name().unwrap_or_default())
        .join("md");
    let reads = |name: &str, want: &str| {
        std::fs::read_to_string(sys.join(name)).is_ok_and(|v| v.trim() == want)
    };
    let clean = (0..30).any(|_| {
        reads("array_state", "clean") || {
            std::thread::sleep(std::time::Duration::from_millis(100));
            false
        }
    });
    require(
        clean && reads("degraded", "0") && reads("sync_action", "idle"),
        "cache mirror not in sync",
    )?;
    let mut events = BTreeMap::new();
    for (idx, member) in ca.cache_members.iter().enumerate() {
        let name = cache_integrity_name(pool, &ca.home_id, idx);
        verify_dm_integrity_zero_mismatches(&name)?;
        let map = format!("/dev/mapper/{name}");
        let side = parse_md_examine(&super::linux::command("mdadm", &["--examine", &map])?)?;
        require(
            in_use(&side) && ca.cache_array_uuid.as_ref() == Some(&side.array_uuid),
            "cache mirror side not in use",
        )?;
        events.insert(member.clone(), side.events);
    }
    let note = ClosedMirror {
        revision: revision.to_owned(),
        attachment_generation: ca.attachment_generation,
        array_uuid: ca.cache_array_uuid.clone().unwrap_or_default(),
        events,
    };
    journal.replace(&closed_mirror_path(pool, &ca.home_id), &note)
}

/// Whether a side of a mirror believes that it is up to date.
fn in_use(side: &MdExamineInfo) -> bool {
    let role = side.device_role.strip_prefix("Active device ");
    let role = role.and_then(|r| r.trim().parse::<usize>().ok());
    let own = role.and_then(|r| side.array_state.as_bytes().get(r));
    !side.rebuilding && own.is_some_and(|c| c.eq_ignore_ascii_case(&b'a'))
}

fn recorded_authority(
    pool: &str,
    ca: &CacheAttachmentRecord,
    journal: &super::journal::Journal,
) -> Result<Option<CacheMirrorAuthority>> {
    let path = cache_authority_path(pool, &ca.home_id);
    if !journal.exists(&path)? {
        return Ok(None);
    }
    let auth: Option<CacheMirrorAuthority> = journal.single(&path)?;
    Ok(auth.filter(|a| a.attachment_generation == ca.attachment_generation))
}

/// What the SSD that is left of a mirrored write-back cache holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum OneLeft {
    /// Everything. The mirror had already left the other one out.
    Recorded,
    /// Everything, because the server closed both before it stopped.
    Closed,
    /// The other one may have newer files.
    Unproven,
}

/// None if this cache lost both SSDs or none, or if the missing one is known
/// to have newer files.
pub(super) fn one_left(
    pool: &str,
    ca: &CacheAttachmentRecord,
    layout: &super::Layout,
    revision: &str,
    missing: &BTreeSet<String>,
    journal: &super::journal::Journal,
) -> Option<OneLeft> {
    let gone: Vec<&String> = ca.cache_members.intersection(missing).collect();
    if !mirrored_write_back(ca) || gone.len() != 1 {
        return None;
    }
    let found = (|| {
        // The running mirror knows it now, and nothing does once it is stopped.
        leave_out_pulled(pool, ca, &layout.members, gone[0], journal)?;
        record_live_cache_mirror_authority(pool, ca, journal)?;
        if let Some(auth) = recorded_authority(pool, ca, journal)? {
            return Ok((auth.fenced_peer_member == *gone[0]).then_some(OneLeft::Recorded));
        }
        let path = closed_mirror_path(pool, &ca.home_id);
        if !journal.exists(&path)? || Path::new(&cache_md_path(pool, &ca.home_id)).exists() {
            return Ok(Some(OneLeft::Unproven));
        }
        let note: ClosedMirror = journal.single(&path)?;
        let (left, side) = examine_other_side(pool, ca, layout, gone[0], journal)?;
        let closed = in_use(&side) && note.proves(ca, revision, &left, &side);
        if !closed {
            tracing::warn!(pool, home = %ca.home_id, ?note, ?side, revision, "SSD left of a cache changed since the last stop");
        }
        Ok(Some(if closed {
            OneLeft::Closed
        } else {
            OneLeft::Unproven
        }))
    })();
    found.unwrap_or_else(|e: super::super::super::operation::Refusal| {
        tracing::warn!(pool, home = %ca.home_id, %e, "SSD left of a cache not recognized");
        Some(OneLeft::Unproven)
    })
}

fn examine_other_side(
    pool: &str,
    ca: &CacheAttachmentRecord,
    layout: &super::Layout,
    gone: &str,
    journal: &super::journal::Journal,
) -> Result<(String, MdExamineInfo)> {
    let mut sides = ca.cache_members.iter().enumerate();
    let (idx, m) = sides
        .find(|(_, id)| *id != gone)
        .and_then(|(i, id)| Some((i, layout.members.iter().find(|m| m.records_guid == *id)?)))
        .ok_or_else(|| unavailable("cache SSD not in this pool"))?;
    let name = cache_integrity_name(pool, &ca.home_id, idx);
    let map = format!("/dev/mapper/{name}");
    if !Path::new(&map).exists() {
        let lv = format!(
            "/dev/{}/{}",
            super::provision::vg(pool, m),
            cache_lv_name(&ca.home_id)
        );
        journal.decide(|| super::checksums::open(&lv, &name))?;
    }
    let side = parse_md_examine(&super::linux::command("mdadm", &["--examine", &map])?)?;
    Ok((m.records_guid.clone(), side))
}

/// The pool goes on without these members for good. The SSD that is left of a
/// cache closed at the last stop is then the only one with the newest files.
pub(super) fn go_on_with_one(
    pool: &str,
    ca: &CacheAttachmentRecord,
    layout: &super::Layout,
    revision: &str,
    gone: &BTreeSet<String>,
    journal: &super::journal::Journal,
) -> Result<()> {
    match one_left(pool, ca, layout, revision, gone, journal) {
        Some(OneLeft::Closed) => {}
        Some(OneLeft::Unproven) => {
            return Err(unavailable("the SSD left of a cache isn't proven current"));
        }
        _ => return Ok(()),
    }
    let left = ca.cache_members.iter().position(|m| !gone.contains(m));
    let left = left.ok_or_else(|| unavailable("both cache SSDs are gone"))?;
    record_cache_survivor(pool, ca, left, journal).map(drop)
}

pub(super) fn record_live_cache_mirror_authority(
    pool: &str,
    ca: &CacheAttachmentRecord,
    journal: &super::journal::Journal,
) -> Result<Option<CacheMirrorAuthority>> {
    if ca.cache_members.len() != 2 {
        return Ok(None);
    }
    let lone = || lone_cache_leg(pool, ca);
    let Some(left) = lone()? else {
        return Ok(None);
    };
    if let Some(known) = recorded_authority(pool, ca, journal)?
        && ca.cache_members.iter().nth(left) == Some(&known.authoritative_member)
    {
        return Ok(Some(known));
    }
    journal.decide(|| {
        lone()?
            .map(|survivor| record_cache_survivor(pool, ca, survivor, journal))
            .transpose()
    })
}

fn record_cache_survivor(
    pool: &str,
    ca: &CacheAttachmentRecord,
    surv_idx: usize,
    journal: &super::journal::Journal,
) -> Result<CacheMirrorAuthority> {
    let members_vec: Vec<&String> = ca.cache_members.iter().collect();
    let (auth_guid, fenced_guid) = if surv_idx == 0 {
        (members_vec[0].clone(), members_vec[1].clone())
    } else {
        (members_vec[1].clone(), members_vec[0].clone())
    };
    let auth_path = cache_authority_path(pool, &ca.home_id);
    let existing: Option<CacheMirrorAuthority> = if journal.exists(&auth_path)? {
        journal.single(&auth_path)?
    } else {
        None
    };
    if let Some(ex) = existing
        && ex.attachment_generation == ca.attachment_generation
    {
        require(
            ex.authoritative_member == auth_guid && ex.fenced_peer_member == fenced_guid,
            &format!(
                "CACHE_MIRROR_AUTHORITY_CONFLICT: refusing to overwrite authoritative_member='{}' with '{}'",
                ex.authoritative_member, auth_guid
            ),
        )?;
        return Ok(ex);
    }
    let new_auth = CacheMirrorAuthority {
        attachment_generation: ca.attachment_generation,
        authoritative_member: auth_guid,
        fenced_peer_member: fenced_guid,
        degraded_writer_epoch: 1,
    };
    journal.replace(&auth_path, &Some(&new_auth))?;
    Ok(new_auth)
}

/// How many blocks failed their checksum since the mapping was opened.
pub(super) fn dm_integrity_mismatches(dm_name: &str) -> Result<u64> {
    let out = super::linux::command("dmsetup", &["status", dm_name])?;
    // Format: `<start> <len> integrity <number_of_mismatches> ...`
    let mut parts = out.split_whitespace().skip(2);
    let target = parts.next();
    let mismatches = parts.next().and_then(|v| v.parse().ok());
    mismatches
        .filter(|_| target == Some("integrity"))
        .ok_or_else(|| unavailable(format!("unexpected dmsetup status for {dm_name}: {out}")))
}

pub(super) fn verify_dm_integrity_zero_mismatches(dm_name: &str) -> Result<()> {
    let n = dm_integrity_mismatches(dm_name)?;
    require(
        n == 0,
        &format!("dm-integrity {dm_name} has {n} mismatches"),
    )
}

/// Whether the copy to a new side is done and only its record is left. Writers
/// that opened during the copy have to close before that. Fails unless both
/// sides pass what the record itself asks for.
pub(super) fn new_side_complete(
    pool: &str,
    fm: &FastMirrorRecord,
    journal: &super::journal::Journal,
) -> Result<bool> {
    let Some(job) = replacement_job(pool, journal)?
        .filter(|job| job.home_id == fm.home_id && job.phase == FastMirrorReplacePhase::Rebuilding)
    else {
        return Ok(false);
    };
    if !fast_mirror_rebuilt(pool, &fm.home_id) {
        return Ok(false);
    }
    let authority = verify_live_mirror(pool, fm, &job.side, journal)?;
    agrees(fm, authority.as_ref())?;
    super::linux::no_device_errors(&fast_mirror_mount_path(pool, &fm.home_id))?;
    Ok(true)
}

/// Whether md writes every save to both sides. It also does while it compares
/// them, and while it copies one to the other after the creation or a power cut.
fn both_take_saves(degraded: u64, sync_action: &str) -> bool {
    degraded == 0 && matches!(sync_action, "idle" | "check" | "resync")
}

pub(super) fn validate_fast_mirror_for_smb(
    pool: &str,
    fm: &FastMirrorRecord,
    journal: &super::journal::Journal,
) -> Result<String> {
    let mount_dir = fast_mirror_mount_path(pool, &fm.home_id);
    let md_path = fast_mirror_md_path(pool, &fm.home_id);
    require(
        super::linux::mounted(&mount_dir, &fm.fs_uuid, 5)?
            && super::readiness::verify_mount_backing_device_in_set(
                &mount_dir,
                &[md_path.as_str()],
            )?,
        "FastMirror root mount or backing device mismatch",
    )?;
    let canon = std::fs::canonicalize(&md_path).map_err(unavailable)?;
    let md_kname = canon
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| unavailable("invalid FastMirror md device"))?;
    let degraded: u64 = std::fs::read_to_string(format!("/sys/block/{md_kname}/md/degraded"))
        .map_err(unavailable)?
        .trim()
        .parse()
        .map_err(invalid)?;
    let sync_action = std::fs::read_to_string(format!("/sys/block/{md_kname}/md/sync_action"))
        .map_err(unavailable)?
        .trim()
        .to_owned();
    let ssd_int = fast_mirror_integrity_name(pool, &fm.home_id, "ssd");
    let hdd_int = fast_mirror_integrity_name(pool, &fm.home_id, "hdd");
    let fmrjob_path = format!("pools/{pool}/fast-mirror-replace-job");
    let active_replace: Option<FastMirrorReplaceJob> = if journal.exists(&fmrjob_path)? {
        journal.single(&fmrjob_path)?
    } else {
        None
    };
    if let Some(ref job) = active_replace
        && job.home_id == fm.home_id
    {
        require(
            job.phase != FastMirrorReplacePhase::ReadyToCommit,
            "FastMirror replacement is cutting over; SMB writes blocked",
        )?;
    }
    if both_take_saves(degraded, &sync_action)
        && active_replace
            .as_ref()
            .is_none_or(|j| j.home_id != fm.home_id)
    {
        let auth_path = fast_mirror_authority_path(pool, &fm.home_id);
        let leftover: Option<FastMirrorAuthority> = if journal.exists(&auth_path)? {
            journal.single(&auth_path)?
        } else {
            None
        };
        require(
            leftover.is_none(),
            "unexpected FastMirrorAuthority present on healthy mirror; refusing SMB write",
        )?;
        let uncertain = FM_AUTHORITY_DURABLE
            .lock()
            .map_err(|_| unavailable("FastMirror authority latch unavailable"))?
            .get(&(pool.to_owned(), fm.home_id.clone()))
            .is_some_and(|st| matches!(st, AuthorityDurability::Uncertain));
        require(
            !uncertain,
            "uncertain FastMirrorAuthority durability latch active; refusing SMB write",
        )?;
        verify_dm_integrity_zero_mismatches(&ssd_int)?;
        verify_dm_integrity_zero_mismatches(&hdd_int)?;
    } else {
        let auth = record_live_fast_mirror_authority(pool, fm, journal)?.ok_or_else(|| {
            unavailable("FastMirror degraded/rebuilding without provable single in_sync survivor")
        })?;
        agrees(fm, Some(&auth))?;
        let surv_int = if auth.authoritative_side == "ssd" {
            &ssd_int
        } else {
            &hdd_int
        };
        verify_dm_integrity_zero_mismatches(surv_int)?;
    }
    super::linux::no_device_errors(&mount_dir)?;
    Ok(mount_dir)
}

#[allow(clippy::too_many_arguments)]
pub fn check_fast_mirror_cutover_evidence(
    expected_md_uuid: &str,
    observed_md_uuid: &str,
    degraded: u64,
    sync_action: &str,
    active_devices: usize,
    failed_devices: usize,
    replacing_side: &str,
    existing_auth: Option<&FastMirrorAuthority>,
) -> Result<()> {
    require(
        observed_md_uuid == expected_md_uuid
            && degraded == 0
            && sync_action == "idle"
            && active_devices == 2
            && failed_devices == 0,
        &format!(
            "FAST_MIRROR_CUTOVER_ABORT: md state unhealthy at ReadyToCommit (uuid={observed_md_uuid}, degraded={degraded}, sync={sync_action}, active={active_devices}, failed={failed_devices})"
        ),
    )?;
    if let Some(auth) = existing_auth {
        let expected_surv = if replacing_side == "ssd" {
            "hdd"
        } else {
            "ssd"
        };
        let uuid_ok = auth.md_uuid.is_empty() || auth.md_uuid == expected_md_uuid;
        require(
            uuid_ok && auth.authoritative_side == expected_surv,
            "FAST_MIRROR_CUTOVER_ABORT: existing FastMirrorAuthority does not match this replacement",
        )?;
    }
    Ok(())
}

// Verify under Store after draining writers because either leg may have failed during the unlocked wait.
pub(super) fn verify_fast_mirror_cutover(
    pool: &str,
    fm: &FastMirrorRecord,
    job: &FastMirrorReplaceJob,
    journal: &super::journal::Journal,
) -> Result<Option<FastMirrorAuthority>> {
    super::failpoint("fast-mirror-replace-before-cutover-verify")?;
    let found = verify_live_mirror(pool, fm, &job.side, journal)?;
    require(
        ask_side(pool, &fm.home_id, other_side(&job.side)) == Some(true),
        "the side that was copied can't be read any more",
    )?;
    // Both sides hold the same now. Only a check can settle errors, and it
    // needs the new side on record.
    let root = fast_mirror_mount_path(pool, &fm.home_id);
    if super::damage::note_stopped(journal, pool, &root, &fm.fs_uuid)?
        || super::linux::no_device_errors(&root).is_err()
    {
        super::damage::report(journal, pool, &fm.fs_uuid)?;
    }
    Ok(found)
}

/// Whether the integrity layer of a side still reads. Once it failed to write
/// its journal, it refuses everything until it is opened again. None if there
/// is no answer yet.
fn ask_side(pool: &str, home_id: &str, side: &str) -> Option<bool> {
    let name = fast_mirror_integrity_name(pool, home_id, side);
    let dev = format!("/dev/mapper/{name}");
    super::media::in_time(&name, super::media::AWAKE, move || {
        use std::os::unix::fs::OpenOptionsExt;
        std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECT)
            .open(dev)
            .is_ok_and(|f| super::media::read_block(&f, 0).is_ok())
    })
}

/// Why the rebuild of a side doesn't go on by itself.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Stuck {
    /// The home was opened without any writes, so md refuses the new side.
    ReadOnly,
    /// An error of the side that is copied ended it.
    Failed,
    /// The home could not be opened.
    Closed,
}

pub(super) fn rebuild_stuck(
    pool: &str,
    fm: &FastMirrorRecord,
    job: &FastMirrorReplaceJob,
) -> Option<Stuck> {
    // Nothing may be copied to a side that has everything.
    if new_side_whole(pool, job) {
        return None;
    }
    let Some(dir) = super::telemetry::md_dir(&fast_mirror_md_path(pool, &fm.home_id)) else {
        return Some(Stuck::Closed);
    };
    let is = |what: &str, wanted: &str| {
        std::fs::read_to_string(dir.join(what)).is_ok_and(|v| v.trim() == wanted)
    };
    if only_shown(&dir) {
        return Some(Stuck::ReadOnly);
    }
    if !ask_side(pool, &fm.home_id, other_side(&job.side))? {
        return Some(Stuck::Failed);
    }
    // A new side is idle for a moment before md starts to copy.
    for _ in 0..12 {
        let idle = is("sync_action", "idle") && !is("degraded", "0");
        if !idle || !replacement_joined_to_parent_md(pool, job) {
            return None;
        }
        std::thread::sleep(std::time::Duration::from_millis(250));
    }
    Some(Stuck::Failed)
}

/// Whether md copies to the new side of this home now.
pub(super) fn fast_mirror_copies(pool: &str, home_id: &str) -> bool {
    super::telemetry::filling(
        super::telemetry::md_dir(&fast_mirror_md_path(pool, home_id)).as_deref(),
    )
}

/// The identity of a running array, without reading its disks. One that hangs
/// would hold up everything that waits for the store.
fn md_uuid(md_path: &str) -> Result<String> {
    use std::os::unix::fs::MetadataExt;
    let dev = std::fs::metadata(md_path).map_err(unavailable)?.rdev();
    let known = format!("/run/udev/data/b{}:{}", libc::major(dev), libc::minor(dev));
    std::fs::read_to_string(known)
        .map_err(unavailable)?
        .lines()
        .find_map(|l| l.strip_prefix("E:MD_UUID="))
        .map(str::to_owned)
        .ok_or_else(|| unavailable("the identity of the Fast mirror is unknown"))
}

/// Asks only the kernel, because this runs while others wait for the store.
fn verify_live_mirror(
    pool: &str,
    fm: &FastMirrorRecord,
    side: &str,
    journal: &super::journal::Journal,
) -> Result<Option<FastMirrorAuthority>> {
    let md_path = fast_mirror_md_path(pool, &fm.home_id);
    let mount_dir = fast_mirror_mount_path(pool, &fm.home_id);
    require(
        super::linux::mounted(&mount_dir, &fm.fs_uuid, 5)?
            && super::readiness::verify_mount_backing_device_in_set(
                &mount_dir,
                &[md_path.as_str()],
            )?,
        "FastMirror root mount or backing device mismatch at cutover",
    )?;
    let canon = std::fs::canonicalize(&md_path).map_err(unavailable)?;
    let md_kname = canon
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| unavailable("invalid FastMirror md device at cutover"))?;
    let degraded: u64 = std::fs::read_to_string(format!("/sys/block/{md_kname}/md/degraded"))
        .map_err(unavailable)?
        .trim()
        .parse()
        .map_err(invalid)?;
    let sync_action = std::fs::read_to_string(format!("/sys/block/{md_kname}/md/sync_action"))
        .map_err(unavailable)?
        .trim()
        .to_owned();
    let members = read_md_members(md_kname)?;
    let is = |m: &MdMemberSysfs, what: &str| m.state.split(',').any(|s| s.trim() == what);
    let active: Vec<&str> = members
        .iter()
        .filter(|m| matches!(m.slot.as_str(), "0" | "1") && is(m, "in_sync") && !is(m, "faulty"))
        .map(|m| m.kname.as_str())
        .collect();
    let failed = members.iter().filter(|m| is(m, "faulty")).count();
    let observed_uuid = md_uuid(&md_path)?;
    let auth_path = fast_mirror_authority_path(pool, &fm.home_id);
    let existing_auth: Option<FastMirrorAuthority> = if journal.exists(&auth_path)? {
        journal.single(&auth_path)?
    } else {
        None
    };
    check_fast_mirror_cutover_evidence(
        &fm.md_uuid,
        &observed_uuid,
        degraded,
        &sync_action,
        active.len(),
        failed,
        side,
        existing_auth.as_ref(),
    )?;
    let ssd_int = fast_mirror_integrity_name(pool, &fm.home_id, "ssd");
    let hdd_int = fast_mirror_integrity_name(pool, &fm.home_id, "hdd");
    let ssd_map = format!("/dev/mapper/{ssd_int}");
    let hdd_map = format!("/dev/mapper/{hdd_int}");
    let in_use = |map: &str| {
        std::fs::canonicalize(map).is_ok_and(|dev| {
            dev.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| active.contains(&name))
        })
    };
    require(
        in_use(&ssd_map) && in_use(&hdd_map),
        "FAST_MIRROR_CUTOVER_ABORT: both exact dm-integrity members must be active sync",
    )?;
    verify_dm_integrity_zero_mismatches(&ssd_int)?;
    verify_dm_integrity_zero_mismatches(&hdd_int)?;
    Ok(existing_auth)
}

/// Compares both sides of a mirror and reads every file block. md alone would
/// only read the SSD side. Earlier errors don't matter, because this read
/// decides about them, but it must not find new ones. A home that goes on
/// without one side has nothing to compare. Returns the errors counted so far.
pub(super) fn check_fast_mirror(
    pool: &str,
    fm: &FastMirrorRecord,
    layout: &super::Layout,
    journal: &super::journal::Journal,
    planned: bool,
) -> Result<super::writers::recent::ErrorCounts> {
    const MISSING: &str = "not checked, one side of the Fast mirror is missing";
    require(
        !side_behind(pool, layout, &fm.fs_uuid, journal)?,
        SIDE_BEHIND,
    )?;
    require(
        !super::first_pass::running(pool, fm),
        "not checked, the first full pass over its disks is still running. Check again when it is done",
    )?;
    let alone = layout
        .side_left(fm)
        .filter(|_| !layout.home_uses(&fm.fs_uuid, |m| layout.local.missing.contains(m)));
    let healthy = || {
        let Some(side) = alone else {
            return verify_live_mirror(pool, fm, "", journal)?
                .map_or(Ok(()), |_| Err(invalid(MISSING)));
        };
        let live = record_live_fast_mirror_authority(pool, fm, journal)?;
        require(live.is_some_and(|a| a.authoritative_side == side), MISSING)?;
        verify_dm_integrity_zero_mismatches(&fast_mirror_integrity_name(pool, &fm.home_id, side))
    };
    healthy()?;
    if alone.is_none() {
        let md =
            std::fs::canonicalize(fast_mirror_md_path(pool, &fm.home_id)).map_err(unavailable)?;
        let kname = md
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| unavailable("invalid FastMirror md device"))?;
        let proof = super::parity::observe_md_check(kname, planned.then_some(pool))?;
        require(
            proof.mismatch_cnt == 0,
            &format!(
                "the SSD and HDD copies differ in {} sectors",
                proof.mismatch_cnt
            ),
        )?;
        super::parity::verify_scrub_completion(&proof)?;
    }
    let dir = fast_mirror_mount_path(pool, &fm.home_id);
    let closed = super::damage::under_check(pool, &fm.fs_uuid);
    let mut before = super::writers::recent::errors_of(&dir)?;
    let status = if closed {
        super::damage::read_closed(journal, pool, &fm.fs_uuid, &dir)?
    } else {
        let _pace = super::scrub_pace::watch(pool, &dir, &fm.fs_uuid).ok();
        super::linux::scrub_status(&dir, true)?
    };
    if !super::linux::clean_scrub(&status) {
        return Err(invalid(super::damage::unreadable_files(
            &dir,
            layout,
            &fm.fs_uuid,
            &status,
        )));
    }
    let counts = super::writers::recent::errors_of(&dir)?;
    if closed {
        // Damaged blocks were repaired, and the last read was clean.
        for (devid, now) in &counts {
            before.entry(*devid).or_default()[3..].copy_from_slice(&now[3..]);
        }
    }
    require(counts == before, "a disk reported errors during the check")?;
    healthy()?;
    super::one_side::checked(journal, pool, fm)?;
    Ok(counts)
}

/// A mirrored cache can go on with one SSD. Before anything is saved on it
/// alone, `journal` has to know which one that is.
pub(super) fn validate_cache_for_smb(
    pool: &str,
    ca: &CacheAttachmentRecord,
    origin_dev: &str,
    mount_dir: &str,
    journal: Option<&super::journal::Journal>,
) -> Result<()> {
    require(
        matches!(ca.ownership, CacheOwnership::Attached { .. }),
        "Stage D cache is not in Attached ownership state",
    )?;
    let dm_name = cache_dm_name(pool, &ca.home_id);
    let dm_path = format!("/dev/mapper/{dm_name}");
    verify_live_cache_table(pool, ca, origin_dev)?;
    let st_out = super::linux::command("dmsetup", &["status", "--noflush", &dm_name])?;
    let st = parse_dm_cache_status(&st_out)?;
    st.verify_active_mode(ca.mode)?;
    require(
        super::readiness::verify_mount_backing_device_in_set(mount_dir, &[dm_path.as_str()])?,
        "cached home root backing device does not match /dev/mapper/ezc-*",
    )?;
    if ca.cache_members.len() == 2 {
        let md_path = cache_md_path(pool, &ca.home_id);
        let canon = std::fs::canonicalize(&md_path).map_err(unavailable)?;
        let md_kname = canon
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or_else(|| unavailable("invalid cache mirror md device"))?;
        let degraded: u64 = std::fs::read_to_string(format!("/sys/block/{md_kname}/md/degraded"))
            .map_err(unavailable)?
            .trim()
            .parse()
            .map_err(invalid)?;
        let sync_action = std::fs::read_to_string(format!("/sys/block/{md_kname}/md/sync_action"))
            .map_err(unavailable)?
            .trim()
            .to_owned();
        require(
            both_take_saves(degraded, &sync_action) || degraded == 1 && sync_action == "idle",
            "2-SSD cache mirror is offline or rebuilding; SMB writes fenced",
        )?;
        if degraded == 0 {
            verify_dm_integrity_zero_mismatches(&cache_integrity_name(pool, &ca.home_id, 0))?;
            verify_dm_integrity_zero_mismatches(&cache_integrity_name(pool, &ca.home_id, 1))?;
        } else {
            let survivor = lone_cache_leg(pool, ca)?
                .ok_or_else(|| unavailable("no SSD of the cache mirror is in sync"))?;
            verify_dm_integrity_zero_mismatches(&cache_integrity_name(
                pool,
                &ca.home_id,
                survivor,
            ))?;
            if let Some(journal) = journal {
                record_live_cache_mirror_authority(pool, ca, journal)?;
            }
        }
    }
    super::linux::no_device_errors(mount_dir)?;
    Ok(())
}

/// The device below a side's integrity layer, when all of its disks are here.
fn connected_backing(
    pool: &str,
    fm: &FastMirrorRecord,
    side: &str,
    members: &[super::Member],
) -> Result<Option<String>> {
    if fm
        .side(side)
        .iter()
        .any(|g| !members.iter().any(|m| &m.records_guid == g))
    {
        return Ok(None);
    }
    let lv_name = fast_mirror_lv_name(&fm.home_id);
    let mut lvs = Vec::new();
    for g in fm.side(side) {
        let m = members
            .iter()
            .find(|m| &m.records_guid == g)
            .ok_or_else(|| invalid("missing member"))?;
        let path = format!("/dev/{}/{lv_name}", super::provision::vg(pool, m));
        require(
            Path::new(&path).try_exists().map_err(unavailable)?,
            "Fast mirror volume missing",
        )?;
        lvs.push(path);
    }
    if lvs.len() < 2 {
        return Ok(lvs.pop());
    }
    let r0 = fast_mirror_side_md_path(pool, &fm.home_id, &side[..1]);
    if !Path::new(&r0).try_exists().map_err(unavailable)? {
        let mut args = vec!["--assemble", "--run", &r0];
        args.extend(lvs.iter().map(String::as_str));
        super::linux::command("mdadm", &args)?;
        require(
            Path::new(&r0).try_exists().map_err(unavailable)?,
            "Fast mirror stripe missing",
        )?;
    }
    Ok(Some(r0))
}

fn side_backing(
    pool: &str,
    fm: &FastMirrorRecord,
    side: &str,
    members: &[super::Member],
) -> Option<String> {
    connected_backing(pool, fm, side, members).ok().flatten()
}

/// Integrity mappings opened to compare the sides. Those that don't end up in
/// the mirror are closed again.
#[derive(Default)]
struct OpenedSides(Vec<String>);

impl Drop for OpenedSides {
    fn drop(&mut self) {
        for name in &self.0 {
            if let Err(e) = super::guard::verified_dm_close(name, None, None) {
                tracing::warn!(name, %e, "side of a Fast mirror not closed");
            }
        }
    }
}

/// Unmount a home and stop its array and integrity mappings.
pub(super) fn unmount_fast_mirror(pool: &str, fm: &FastMirrorRecord) -> Result<()> {
    let dir = fast_mirror_mount_path(pool, &fm.home_id);
    super::guard::verified_unmount_opt(&dir, Some(&fm.fs_uuid), None)?;
    close_fast_mirror(pool, &fm.home_id)
}

/// Show the files of a home while the disk of one side is missing. Nothing is
/// written, so both sides can still be compared when it is back.
pub(super) fn hold_fast_mirror(
    pool: &str,
    fm: &FastMirrorRecord,
    present: &[super::Member],
    journal: &super::journal::Journal,
) -> Result<()> {
    show_fast_mirror(pool, fm, present, journal, None, false)
}

/// Whether a home is read-only for more than its missing side, so that it has
/// to be opened again before a new side can join.
pub(super) fn held_for_check(pool: &str, fm: &FastMirrorRecord, layout: &super::Layout) -> bool {
    let dir = fast_mirror_mount_path(pool, &fm.home_id);
    let held = layout.home_held(&fm.fs_uuid)
        || super::activation::option(&dir, "rescue=nologreplay").unwrap_or(false);
    held && undecided(pool, &fm.home_id).is_none()
}

/// Whether a home still only shows its files although it may be saved to: both
/// sides hold the same, or the owner chose the one that is used. The kernel
/// refuses to open such a mount for writing, as it left a log behind.
pub(super) fn left_readonly(
    pool: &str,
    fm: &FastMirrorRecord,
    journal: &super::journal::Journal,
) -> Result<bool> {
    let dir = fast_mirror_mount_path(pool, &fm.home_id);
    if !super::linux::mounted(&dir, &fm.fs_uuid, 5)?
        || !super::activation::option(&dir, "rescue=nologreplay")?
        || undecided(pool, &fm.home_id).is_some()
        || replacement_job(pool, journal)?.is_some_and(|job| job.home_id == fm.home_id)
    {
        return Ok(false);
    }
    Ok(fm.saves_on.is_some()
        || newest_side(pool, fm, journal)?.is_none()
            && (shown_from_one_side(pool, &fm.home_id)
                || verify_live_mirror(pool, fm, "", journal)?.is_none()))
}

/// Whether a home shows only one side because it waits for a check, while both
/// sides hold the same.
pub(super) fn held_whole(
    pool: &str,
    fm: &FastMirrorRecord,
    journal: &super::journal::Journal,
) -> bool {
    super::damage::recorded(journal, pool).is_ok_and(|homes| homes.contains(&fm.fs_uuid))
        && fm.saves_on.is_none()
        && shown_from_one_side(pool, &fm.home_id)
        && matches!(newest_side(pool, fm, journal), Ok(None))
}

/// Opens a closed home on the side that is left, so that md accepts a new one.
/// The files stay read-only. After an error md and the integrity layer refuse
/// all work until they are opened anew.
pub(super) fn open_for_rebuild(
    pool: &str,
    fm: &FastMirrorRecord,
    side: &str,
    layout: &super::Layout,
    journal: &super::journal::Journal,
) -> Result<()> {
    require(
        newest_side(pool, fm, journal)?.as_deref() == Some(side)
            || layout.side_left(fm) == Some(side),
        "it isn't known which side has the newest files. Check the pool first",
    )?;
    show_fast_mirror(pool, fm, &layout.members, journal, Some(side), false)?;
    record_live_fast_mirror_authority(pool, fm, journal)?
        .map(drop)
        .ok_or_else(|| unavailable("the side that is left did not open"))
}

fn show_fast_mirror(
    pool: &str,
    fm: &FastMirrorRecord,
    present: &[super::Member],
    journal: &super::journal::Journal,
    rebuild_from: Option<&str>,
    copies: bool,
) -> Result<()> {
    let dir = fast_mirror_mount_path(pool, &fm.home_id);
    if super::linux::mounted(&dir, &fm.fs_uuid, 5)? {
        return super::activation::protect(&dir, &fm.fs_uuid);
    }
    if !fast_mirror_closed(pool, &fm.home_id) {
        close_fast_mirror(pool, &fm.home_id)?;
    }
    let newest = newest_side(pool, fm, journal)?;
    let recorded = fm.saves_on.as_ref().map(|on| on.side.clone());
    require(
        newest.is_none() || recorded.is_none() || newest == recorded,
        SIDES_DISAGREE,
    )?;
    let newest = newest.or(recorded);
    let (side, backing) = ["ssd", "hdd"]
        .into_iter()
        .filter(|side| newest.as_deref().is_none_or(|newest| newest == *side))
        .filter(|side| rebuild_from.is_none_or(|from| from == *side))
        .find_map(|side| {
            connected_backing(pool, fm, side, present)
                .transpose()
                .map(|b| b.map(|b| (side, b)))
        })
        .transpose()?
        .ok_or_else(|| invalid("the FastMirror side with the newest files is missing"))?;
    let name = fast_mirror_integrity_name(pool, &fm.home_id, side);
    let info = examine_side_readonly(&backing, &format!("{name}-ro"))?;
    require(!info.rebuilding, "this side is only partly rebuilt")?;
    open_side_alone(fm, side, &backing, &name)?;
    let md = fast_mirror_md_path(pool, &fm.home_id);
    let (uuid, map) = (
        format!("--uuid={}", fm.md_uuid),
        format!("/dev/mapper/{name}"),
    );
    let mut args = vec!["--assemble", "--run", &uuid, &md, &map];
    if rebuild_from.is_none() {
        args.insert(2, "--readonly");
    }
    if copies {
        // md would note a part that it can't read once as bad for good, and
        // no later attempt would read it again. A list from before stays.
        args.insert(2, "--update=no-bbl");
    }
    let result = super::linux::command("mdadm", &args)
        .and_then(|_| {
            super::activation::mount_point(&dir)?;
            super::linux::command(
                "mount",
                &[
                    "-t",
                    "btrfs",
                    "-o",
                    "ro,rescue=nologreplay,nodev,nosuid,noexec",
                    &md,
                    &dir,
                ],
            )
        })
        .and_then(|_| {
            require(
                super::linux::mounted(&dir, &fm.fs_uuid, 5)?
                    && super::activation::option(&dir, "ro")?,
                "unexpected FastMirror mount",
            )
        });
    if result.is_err() {
        unmount_fast_mirror(pool, fm)?;
    }
    result
}

const SIDES_DISAGREE: &str =
    "this server and the disks of the Fast mirror name different sides as the newest";

fn agrees(fm: &FastMirrorRecord, authority: Option<&FastMirrorAuthority>) -> Result<()> {
    let ok = fm
        .saves_on
        .as_ref()
        .zip(authority)
        .is_none_or(|(on, a)| on.side == a.authoritative_side);
    require(ok, SIDES_DISAGREE)
}

/// Opens a home as its layout allows. One that waits for a new disk stays
/// read-only. Returns whether a side is missing.
pub(super) fn open_fast_mirror(
    pool: &str,
    fm: &FastMirrorRecord,
    layout: &super::Layout,
    present: &[super::Member],
    journal: &super::journal::Journal,
) -> Result<bool> {
    let dir = fast_mirror_mount_path(pool, &fm.home_id);
    let waits = layout.home_waits(&fm.fs_uuid);
    if waits && super::linux::mounted(&dir, &fm.fs_uuid, 5)? {
        super::activation::protect(&dir, &fm.fs_uuid)?;
        record_live_fast_mirror_authority(pool, fm, journal)?;
        return Ok(true);
    }
    let degraded = assemble_fast_mirror_home(pool, fm, present, journal, None)?;
    if waits {
        super::activation::protect(&dir, &fm.fs_uuid)?;
    }
    Ok(degraded)
}

/// Assemble and mount a committed FastMirror home during pool activation/boot.
/// Strictly enforces freshness & durable writer-epoch authority before writable assembly:
/// - Never silently assembles a stale or returning fenced side.
/// - Persists `FastMirrorAuthority` before degraded RW assembly to prevent alternating-side split-brain.
///
/// `keep` is the side the owner chose when the two can't be told apart.
///
/// Returns `Ok(true)` if assembled degraded, `Ok(false)` if healthy.
pub(super) fn assemble_fast_mirror_home(
    pool: &str,
    fm: &FastMirrorRecord,
    members: &[super::Member],
    journal: &super::journal::Journal,
    keep: Option<&str>,
) -> Result<bool> {
    let degraded = assemble_sides(pool, fm, members, journal, keep)?;
    super::checksums::not_postponed(pool, &fm.home_id);
    heads().remove(&(pool.to_owned(), fm.home_id.clone()));
    follow_fast_mirror(pool, fm, journal, !degraded)?;
    Ok(degraded)
}

fn assemble_sides(
    pool: &str,
    fm: &FastMirrorRecord,
    members: &[super::Member],
    journal: &super::journal::Journal,
    keep: Option<&str>,
) -> Result<bool> {
    let mount_dir = fast_mirror_mount_path(pool, &fm.home_id);
    if super::linux::mounted_rw(&mount_dir, &fm.fs_uuid).unwrap_or(false) {
        // Persist authority immediately if the already-mounted FastMirror degraded live before restart.
        let _ = record_live_fast_mirror_authority(pool, fm, journal)?;
        let st = probe_fast_mirror_status(pool, fm, members);
        return Ok(st.degraded);
    }
    // A daemon restart can leave both integrity mappings and the exact md
    // array assembled under a protected read-only mount. Opening a second
    // integrity mapping would fail with EBUSY. Only resume a healthy pair
    // with no outstanding survivor authority or replacement.
    if super::linux::mounted(&mount_dir, &fm.fs_uuid, 5)? {
        require(
            super::activation::option(&mount_dir, "ro")?,
            "unexpected FastMirror mount state",
        )?;
        require(
            fm.saves_on.is_some() || verify_live_mirror(pool, fm, "", journal)?.is_none(),
            "FastMirror survivor requires recovery",
        )?;
        validate_fast_mirror_for_smb(pool, fm, journal)?;
        super::linux::command(
            "mount",
            &["-o", "remount,rw,nodev,nosuid,noexec", &mount_dir],
        )?;
        require(
            super::linux::mounted_rw(&mount_dir, &fm.fs_uuid)?,
            "FastMirror remains offline",
        )?;
        return Ok(fm.saves_on.is_some());
    }
    let ssd_backing = connected_backing(pool, fm, "ssd", members)?;
    let hdd_backing = connected_backing(pool, fm, "hdd", members)?;
    require(
        ssd_backing.is_some() || hdd_backing.is_some(),
        "both FastMirror sides are missing; keeping offline",
    )?;

    let auth_path = fast_mirror_authority_path(pool, &fm.home_id);
    let mut authority: Option<FastMirrorAuthority> = if journal.exists(&auth_path)? {
        journal.single(&auth_path)?
    } else {
        None
    };
    // Retire stale authority if its fenced peer GUIDs were already replaced in the committed layout.
    if let Some(ref auth) = authority
        && authority_superseded_by_layout(auth, fm)
    {
        journal.replace(&auth_path, &None::<FastMirrorAuthority>)?;
        authority = None;
    }
    agrees(fm, authority.as_ref())?;
    // Another server may have made this choice. Its disks say which side is
    // current, so this one never has to guess.
    if let (Some(on), None) = (&fm.saves_on, &authority) {
        let other = other_side(&on.side);
        let known = FastMirrorAuthority {
            authoritative_side: on.side.clone(),
            fenced_peer_members: fm.side(other).iter().cloned().collect(),
            degraded_writer_epoch: 1,
            md_uuid: fm.md_uuid.clone(),
            authoritative_members: fm.side(&on.side).iter().cloned().collect(),
        };
        persist_fast_mirror_authority_durable(
            pool,
            &fm.home_id,
            &auth_path,
            None,
            &known,
            journal,
        )?;
        authority = Some(known);
    }

    let ssd_int = fast_mirror_integrity_name(pool, &fm.home_id, "ssd");
    let hdd_int = fast_mirror_integrity_name(pool, &fm.home_id, "hdd");
    const UNREAD: &str = "what was saved before the power cut was not read yet";
    require(
        super::checksums::read_already(pool, &fm.home_id) != Some(false),
        if keep.is_some() {
            "The server is trying to read this folder's disks again. Try again in a few minutes."
        } else {
            UNREAD
        },
    )?;
    let read = (survivors().remove(&(pool.to_owned(), fm.home_id.clone())))
        .filter(|s| s.disks == connected(fm, members));
    let given_up = super::checksums::given_up(pool, &fm.home_id).filter(|_| keep.is_none());
    let survivor = if let Some(survivor) = read {
        survivor.side.filter(|_| authority.is_none())
    } else if given_up.is_some() {
        None
    } else {
        let newest = authority.as_ref().map(|a| &*a.authoritative_side);
        match sides_to_read(pool, fm, members, journal, keep.or(newest))? {
            Some(sides) => {
                // That takes too long here.
                if let Some(mount) = journal.intents().filter(|_| keep.is_none()) {
                    read_sides_later(mount, pool, fm, members)?;
                    return Err(unavailable(UNREAD));
                }
                let mut notes = notes(pool, &fm.home_id, journal)?;
                let save = &mut |notes: &Notes| save_notes(pool, &fm.home_id, journal, notes);
                match sides.read(&mut notes, save)? {
                    Compared::Ready(side) => side,
                    Compared::FailedWrite(_) => return Err(unavailable(UNREAD)),
                }
            }
            None => None,
        }
    };
    let keep = keep.or(survivor);
    let marks = super::checksums::mirror_marks(fm).filter(|_| {
        authority.is_none() && keep.is_none() && ssd_backing.is_some() && hdd_backing.is_some()
    });
    // Compare the sides only after replaying their integrity journals: a power
    // cut can leave the newest superblock of either side in its journal.
    let wanted = |side: &str| {
        keep.or(authority.as_ref().map(|a| a.authoritative_side.as_str()))
            .is_none_or(|only| only == side)
    };
    let mut sides = OpenedSides::default();
    let mut examine = |side: &str, backing: &Option<String>, name: &str| {
        let backing = backing.as_ref()?;
        if given_up.as_ref().is_some_and(|sides| sides.contains(&side)) {
            return None;
        }
        let info = if wanted(side) {
            sides.0.push(name.to_owned());
            examine_side_opened(backing, name, &fm.md_uuid, marks)
        } else {
            examine_side_readonly(backing, &format!("{name}-ro"))
        };
        info.inspect_err(
            |e| tracing::warn!(pool, home = %fm.home_id, side, %e, "FastMirror side not readable"),
        )
        .ok()
    };
    let ssd_info = examine("ssd", &ssd_backing, &ssd_int);
    let hdd_info = examine("hdd", &hdd_backing, &hdd_int);
    let both = ssd_backing.is_some() && hdd_backing.is_some();
    if both
        && (ssd_info.is_none() || hdd_info.is_none())
        && given_up.is_none()
        && keep.is_none()
        && authority.is_none()
        && let Some(mount) = journal.intents()
    {
        read_sides_later(mount, pool, fm, members)?;
        return Err(unavailable(UNREAD));
    }
    let found = Some(Undecided {
        lone: !both,
        ssd: ssd_info.clone(),
        hdd: hdd_info.clone(),
        writer: authority.as_ref().map(|auth| {
            let side = auth.authoritative_side.clone();
            let guids = if side == "ssd" {
                &fm.ssd_side
            } else {
                &fm.hdd_side
            };
            let disks: Vec<String> = members
                .iter()
                .filter(|m| guids.contains(&m.records_guid))
                .map(|m| format!("{} {}", m.disk.model, m.disk.serial))
                .collect();
            (side, disks.join(", "))
        }),
        heads: heads()
            .get(&(pool.to_owned(), fm.home_id.clone()))
            .cloned()
            .unwrap_or_default(),
    });
    set_undecided(pool, &fm.home_id, None);

    let unreadable = |side: &str| P12Verdict::Ambiguous {
        reason: format!("the {side} side of the FastMirror could not be read"),
    };
    let verdict = match (keep, &authority) {
        (Some(side), _) => {
            let info = if side == "ssd" { &ssd_info } else { &hdd_info };
            match info {
                Some(_) => P12Verdict::DegradedSingleSide { side: side.into() },
                None => unreadable(side),
            }
        }
        // Without a recorded writer an unreadable side counts as unknown, not
        // as missing: it may hold newer data.
        (None, None) if both && ssd_info.is_none() => unreadable("ssd"),
        (None, None) if both && hdd_info.is_none() => unreadable("hdd"),
        _ => evaluate_p12_authority(
            ssd_info.as_ref(),
            hdd_info.as_ref(),
            &fm.md_uuid,
            authority.as_ref(),
            seen_together(pool, fm, journal)?,
        ),
    };
    let verdict = match verdict {
        P12Verdict::DegradedSingleSide { side }
            if (if side == "ssd" { &ssd_info } else { &hdd_info })
                .as_ref()
                .is_some_and(|info| info.rebuilding) =>
        {
            P12Verdict::Ambiguous {
                reason: format!("the {side} side of the FastMirror is only partly rebuilt"),
            }
        }
        verdict => verdict,
    };
    let (selected_sides, degraded) = match verdict {
        P12Verdict::HealthyMatch => (
            vec![(&ssd_backing, &ssd_int), (&hdd_backing, &hdd_int)],
            false,
        ),
        P12Verdict::DegradedSingleSide { ref side } => {
            // Persist authoritative side & fence peer BEFORE degraded writable assembly!
            let next_epoch = authority
                .as_ref()
                .map_or(1, |a| a.degraded_writer_epoch.saturating_add(1));
            let (auth_members, fenced_peer): (Vec<String>, Vec<String>) = if side == "ssd" {
                (
                    fm.ssd_side.iter().cloned().collect(),
                    fm.hdd_side.iter().cloned().collect(),
                )
            } else {
                (
                    fm.hdd_side.iter().cloned().collect(),
                    fm.ssd_side.iter().cloned().collect(),
                )
            };
            let new_auth = FastMirrorAuthority {
                authoritative_side: side.clone(),
                fenced_peer_members: fenced_peer,
                degraded_writer_epoch: next_epoch,
                md_uuid: fm.md_uuid.clone(),
                authoritative_members: auth_members,
            };
            persist_fast_mirror_authority_durable(
                pool,
                &fm.home_id,
                &auth_path,
                authority.as_ref(),
                &new_auth,
                journal,
            )?;
            if side == "ssd" {
                (vec![(&ssd_backing, &ssd_int)], true)
            } else {
                (vec![(&hdd_backing, &hdd_int)], true)
            }
        }
        P12Verdict::StaleSide { reason, .. }
        | P12Verdict::FencedPeer { reason, .. }
        | P12Verdict::Ambiguous { reason } => {
            set_undecided(pool, &fm.home_id, found);
            return Err(invalid(reason));
        }
    };

    let mut assembled_maps = Vec::new();
    for (backing_opt, name) in selected_sides {
        if let Some(backing) = backing_opt {
            if degraded {
                let side = if name == &ssd_int { "ssd" } else { "hdd" };
                if marks.is_some() {
                    super::guard::verified_dm_close(name, None, Some(backing))?;
                }
                open_side_alone(fm, side, backing, name)?;
            } else if !Path::new(&format!("/dev/mapper/{name}")).exists() {
                super::checksums::open_marked(backing, name, marks)?;
            }
            sides.0.retain(|n| n != name);
            assembled_maps.push(format!("/dev/mapper/{name}"));
        }
    }
    drop(sides);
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
    if !degraded {
        let missing = std::fs::read_to_string(format!("/sys/block/{md_kname}/md/degraded"))
            .map_err(unavailable)?;
        if missing.trim() != "0" {
            super::linux::command("mdadm", &["--stop", &md_path])?;
            set_undecided(pool, &fm.home_id, found);
            return Err(invalid("md did not accept both sides of the FastMirror"));
        }
    }
    let wb = std::fs::read_to_string(format!("/sys/block/{md_kname}/md/bitmap/backlog"))
        .map_err(unavailable)?;
    require(
        wb.trim() == "0",
        &format!(
            "FastMirror write_behind backlog must be 0 on boot (got '{}')",
            wb.trim()
        ),
    )?;
    super::activation::mount_point(&mount_dir)?;
    super::linux::command(
        "mount",
        &[
            "-t",
            "btrfs",
            "-o",
            "nodev,nosuid,noexec",
            &md_path,
            &mount_dir,
        ],
    )?;
    if let Err(e) = read_doubtful_soon(pool, fm, journal) {
        tracing::warn!(pool, home = %fm.home_id, %e, "doubtful blocks are read later");
    }
    Ok(degraded)
}

/// Wait for an active FastMirror md rebuild to finish, as long as it makes progress, and strictly
/// verify exact device, active slot, `in_sync`, `write_mostly`, `degraded == 0`,
/// `sync_action == "idle"`, and `bitmap/backlog == 0`.
pub fn wait_and_verify_fast_mirror_rebuild(
    pool: &str,
    fm: &FastMirrorRecord,
    job: &FastMirrorReplaceJob,
) -> Result<()> {
    let md_path = fast_mirror_md_path(pool, &fm.home_id);
    let real_md = std::fs::canonicalize(&md_path).map_err(unavailable)?;
    let md_kname = real_md
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| unavailable("unreadable FastMirror md device name"))?;
    let int_name = fast_mirror_integrity_name(pool, &fm.home_id, &job.side);
    let map = format!("/dev/mapper/{int_name}");
    let target_dm_kname = std::fs::canonicalize(&map)
        .map_err(unavailable)?
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| unavailable("unreadable replacement dm-integrity kname"))?
        .to_owned();

    let mut last = String::new();
    let mut changed = std::time::Instant::now();
    loop {
        let read = |key: &str| {
            std::fs::read_to_string(format!("/sys/block/{md_kname}/md/{key}")).unwrap_or_default()
        };
        let deg = read("degraded");
        let action = read("sync_action").trim().to_owned();
        let now = super::parity::progress(&md_path)?;
        if deg.trim() == "0" && action == "idle" {
            break;
        }
        if now != last {
            last = now;
            changed = std::time::Instant::now();
        }
        if matches!(action.as_str(), "recover" | "resync") {
            require(
                changed.elapsed() < super::parity::STALL_TIMEOUT,
                "FastMirror side replacement rebuild stalled",
            )?;
        } else {
            // Brief window right after `mdadm --add` before kernel transitions idle -> recover
            require(
                changed.elapsed() < std::time::Duration::from_secs(30),
                &format!(
                    "FastMirror side replacement did not enter recovery (degraded='{}', sync_action='{action}')",
                    deg.trim()
                ),
            )?;
        }
        std::thread::sleep(std::time::Duration::from_millis(250));
    }

    let deg = std::fs::read_to_string(format!("/sys/block/{md_kname}/md/degraded"))
        .map_err(unavailable)?;
    let sa = std::fs::read_to_string(format!("/sys/block/{md_kname}/md/sync_action"))
        .map_err(unavailable)?;
    let wb = std::fs::read_to_string(format!("/sys/block/{md_kname}/md/bitmap/backlog"))
        .map_err(unavailable)?;
    let md_members = read_md_members(md_kname)?;
    verify_rebuilt_member(
        &deg,
        &sa,
        &wb,
        &md_members,
        &target_dm_kname,
        job.side == "hdd",
    )?;
    let mount_dir = fast_mirror_mount_path(pool, &fm.home_id);
    // A read-only home has nothing to write, and after an error btrfs refuses.
    if super::linux::mounted(&mount_dir, &fm.fs_uuid, 5).unwrap_or(false)
        && super::activation::option(&mount_dir, "rw")?
        && !super::damage::stopped(&mount_dir)?
    {
        super::linux::command("btrfs", &["filesystem", "sync", &mount_dir])?;
    }
    Ok(())
}

/// Checks an interrupted job before any device is opened: it belongs to this
/// history, and the recorded authority agrees with the side that is left. The
/// revision may be newer than the job, as folders open and close meanwhile.
pub fn validate_replace_resume_authority(
    job: &FastMirrorReplaceJob,
    authority: Option<&FastMirrorAuthority>,
    tip_generation: u64,
) -> Result<String> {
    require(
        job.side == "ssd" || job.side == "hdd",
        "FastMirror replacement side must be 'ssd' or 'hdd'",
    )?;
    require(
        !job.base_txid.is_empty() && job.base_generation > 0,
        "FastMirrorReplaceJob must record a non-empty base_txid and positive base_generation",
    )?;
    require(
        job.base_generation <= tip_generation,
        "FastMirrorReplaceJob is newer than the current pool tip",
    )?;
    let surv_side = if job.side == "ssd" { "hdd" } else { "ssd" };
    if let Some(auth) = authority {
        require(
            auth.authoritative_side == surv_side,
            &format!(
                "FastMirrorAuthority writer '{}' conflicts with replace job survivor '{surv_side}'",
                auth.authoritative_side
            ),
        )?;
    }
    Ok(surv_side.to_owned())
}

/// Joins the new side of an interrupted replacement to its mirror again, so
/// that the rebuild goes on. `false` when that side is too small to join.
/// `anew` copies everything again, as an error can have left gaps.
pub(super) fn join_fast_mirror_replacement(
    pool: &str,
    fm: &FastMirrorRecord,
    job: &FastMirrorReplaceJob,
    layout: &super::Layout,
    journal: &super::journal::Journal,
    tip_generation: u64,
    anew: bool,
) -> Result<bool> {
    let auth_path = fast_mirror_authority_path(pool, &fm.home_id);
    let authority: Option<FastMirrorAuthority> = if journal.exists(&auth_path)? {
        journal.single(&auth_path)?
    } else {
        None
    };
    let surv_side = validate_replace_resume_authority(job, authority.as_ref(), tip_generation)?;
    let open = Path::new(&fast_mirror_md_path(pool, &fm.home_id)).exists();
    let found = if open {
        NewSide::Partial
    } else {
        judge_new_side(pool, fm, job, &layout.members)?
    };
    require(
        found != NewSide::Newest,
        "the new side of the Fast mirror has the newest files",
    )?;
    let anew = anew || found == NewSide::Older;

    let lv_name = fast_mirror_lv_name(&fm.home_id);
    // 1. Independently reconstruct & open the verified surviving side (never blocked by old fenced LV).
    let surv_guids = if surv_side == "ssd" {
        &fm.ssd_side
    } else {
        &fm.hdd_side
    };
    let mut surv_lvs = Vec::with_capacity(surv_guids.len());
    for g in surv_guids {
        let m = layout
            .members
            .iter()
            .find(|m| &m.records_guid == g)
            .ok_or_else(|| {
                invalid(format!(
                    "unknown surviving member {g} during rebuild resume"
                ))
            })?;
        let p = format!("/dev/{}/{lv_name}", super::provision::vg(pool, m));
        require(
            Path::new(&p).try_exists().unwrap_or(false),
            &format!("surviving LV {p} missing during rebuild resume"),
        )?;
        surv_lvs.push(p);
    }
    let surv_tag = if surv_side == "ssd" { "s" } else { "h" };
    let surv_backing = if surv_lvs.len() == 1 {
        surv_lvs[0].clone()
    } else {
        let r0 = fast_mirror_side_md_path(pool, &fm.home_id, surv_tag);
        if !Path::new(&r0).try_exists().unwrap_or(false) {
            let mut args = vec!["--assemble".into(), "--run".into(), r0.clone()];
            args.extend(surv_lvs);
            let refs: Vec<&str> = args.iter().map(String::as_str).collect();
            super::linux::command("mdadm", &refs)?;
        }
        r0
    };
    let surv_int_name = fast_mirror_integrity_name(pool, &fm.home_id, &surv_side);
    let surv_map = format!("/dev/mapper/{surv_int_name}");
    if !Path::new(&surv_map).try_exists().unwrap_or(false) {
        open_side_alone(fm, &surv_side, &surv_backing, &surv_int_name)?;
    }

    let mut rep_lvs = Vec::with_capacity(job.replacement_members.len());
    for g in &job.replacement_members {
        let m = layout
            .members
            .iter()
            .find(|m| &m.records_guid == g)
            .ok_or_else(|| {
                invalid(format!(
                    "unknown replacement member {g} during rebuild resume"
                ))
            })?;
        let p = format!("/dev/{}/{lv_name}", super::provision::vg(pool, m));
        require(
            Path::new(&p).try_exists().unwrap_or(false),
            &format!("replacement LV {p} missing during rebuild resume"),
        )?;
        rep_lvs.push(p);
    }
    let side_tag = if job.side == "ssd" { "s" } else { "h" };
    let backing = if rep_lvs.len() == 1 {
        rep_lvs[0].clone()
    } else {
        let r0 = fast_mirror_side_md_path(pool, &fm.home_id, side_tag);
        if !Path::new(&r0).try_exists().unwrap_or(false) {
            let mut args = vec!["--assemble".into(), "--run".into(), r0.clone()];
            args.extend(rep_lvs);
            let refs: Vec<&str> = args.iter().map(String::as_str).collect();
            super::linux::command("mdadm", &refs)?;
        }
        r0
    };
    let int_name = fast_mirror_integrity_name(pool, &fm.home_id, &job.side);
    let map = format!("/dev/mapper/{int_name}");
    if !Path::new(&map).try_exists().unwrap_or(false) {
        open_integrity(&backing, &int_name, false)?;
    }

    if !job.in_place && !job.decided && mapping_sectors(&map)? < fm.exported_sectors {
        return Ok(false);
    }

    let md_path = fast_mirror_md_path(pool, &fm.home_id);
    if !Path::new(&md_path).try_exists().unwrap_or(false) {
        let both = || {
            super::linux::command(
                "mdadm",
                &[
                    "--assemble",
                    "--run",
                    &format!("--uuid={}", fm.md_uuid),
                    &md_path,
                    &surv_map,
                    &map,
                ],
            )
        };
        if found == NewSide::Equal {
            both()?;
        } else if anew || both().is_err() {
            super::linux::command(
                "mdadm",
                &[
                    "--assemble",
                    "--run",
                    &format!("--uuid={}", fm.md_uuid),
                    &md_path,
                    &surv_map,
                ],
            )?;
            clear_partial_side(&map, &surv_map, &job.side, anew)?;
            let add_args = build_fast_mirror_replace_args(&md_path, &map, job.side == "hdd", true)?;
            let add_refs: Vec<&str> = add_args.iter().map(String::as_str).collect();
            super::linux::command("mdadm", &add_refs)?;
        }
    } else {
        // If parent md is running degraded without the replacement device yet, re-add it.
        let real_md = std::fs::canonicalize(&md_path).map_err(unavailable)?;
        let md_kname = real_md
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or_else(|| unavailable("unreadable FastMirror md device name"))?;
        let target_dm_kname = std::fs::canonicalize(&map)
            .map_err(unavailable)?
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or_else(|| unavailable("unreadable replacement dm-integrity kname"))?
            .to_owned();
        let md_members = read_md_members(md_kname)?;
        if !md_members.iter().any(|m| m.kname == target_dm_kname) {
            clear_partial_side(&map, &surv_map, &job.side, anew)?;
            let add_args = build_fast_mirror_replace_args(&md_path, &map, job.side == "hdd", true)?;
            let add_refs: Vec<&str> = add_args.iter().map(String::as_str).collect();
            super::linux::command("mdadm", &add_refs)?;
        }
    }
    let mount_dir = fast_mirror_mount_path(pool, &fm.home_id);
    if !super::linux::mounted(&mount_dir, &fm.fs_uuid, 5)? {
        let options = if layout.home_held(&fm.fs_uuid) {
            "ro,rescue=nologreplay,nodev,nosuid,noexec"
        } else {
            "nodev,nosuid,noexec"
        };
        super::activation::mount_point(&mount_dir)?;
        super::linux::command(
            "mount",
            &["-t", "btrfs", "-o", options, &md_path, &mount_dir],
        )?;
        if layout.home_waits(&fm.fs_uuid) {
            super::activation::protect(&mount_dir, &fm.fs_uuid)?;
        }
    }
    Ok(true)
}

/// Prepares a new side to be copied by the mirror that runs without it. A side
/// that is complete stays as it is, unless the running one is newer.
fn clear_partial_side(map: &str, running: &str, side: &str, anew: bool) -> Result<()> {
    let Ok(new) = examine_mapping(map) else {
        return Ok(());
    };
    if new.whole() {
        let found = compare_new_side(side, Some(&new), Some(&examine_mapping(running)?))?;
        require(
            found == NewSide::Older,
            "the new side of the Fast mirror is complete",
        )?;
    } else if !anew {
        return Ok(());
    }
    super::linux::command("mdadm", &["--zero-superblock", "--force", map]).map(drop)
}

/// Makes a side again that a server before the size check made too small, and
/// that md then refused each time. It holds nothing yet.
pub(super) fn remake_replacement_side(
    pool: &str,
    fm: &FastMirrorRecord,
    job: &mut FastMirrorReplaceJob,
    layout: &super::Layout,
    save: &mut dyn FnMut(&FastMirrorReplaceJob) -> Result<()>,
) -> Result<()> {
    require(
        !replacement_joined_to_parent_md(pool, job),
        "the new Fast mirror side is in use",
    )?;
    tracing::warn!(pool, home = %fm.home_id, "making a Fast mirror side again that is too small");
    job.side_bytes = replacement_side_bytes(pool, fm, &job.side, job.journal_mib, &layout.members)?;
    job.phase = FastMirrorReplacePhase::Allocating;
    save(job)?;
    teardown_aborted_fast_mirror_replace(pool, job, layout)?;
    rebuild_fast_mirror_side(pool, fm, job, &layout.members, save)
}

/// Whether the new side of a replacement can't be finished: the pool goes on
/// without one of its disks, or the mirror has given it up. md also blames the
/// new side when the one it copies from fails.
pub(super) fn replacement_lost(
    pool: &str,
    job: &FastMirrorReplaceJob,
    layout: &super::Layout,
) -> bool {
    let gone = |g: &String| !layout.members.iter().any(|m| &m.records_guid == g);
    !job.committed(layout)
        && (job.replacement_members.iter().any(gone)
            || replacement_in_md(pool, job)
                .is_some_and(|m| m.state.split(',').any(|s| s.trim() == "faulty"))
                && ask_side(pool, &job.home_id, other_side(&job.side)) == Some(true))
}

/// Takes the new side out again, so that another disk can replace the lost
/// one. The side that is left has all files.
pub(super) fn give_up_replacement(
    pool: &str,
    job: &mut FastMirrorReplaceJob,
    layout: &super::Layout,
    save: &mut dyn FnMut(&FastMirrorReplaceJob) -> Result<()>,
) -> Result<()> {
    require(
        !new_side_whole(pool, job),
        "the new side of the Fast mirror is complete",
    )?;
    let map = format!(
        "/dev/mapper/{}",
        fast_mirror_integrity_name(pool, &job.home_id, &job.side)
    );
    if replacement_in_md(pool, job).is_some() {
        let md = fast_mirror_md_path(pool, &job.home_id);
        let _ = super::linux::command("mdadm", &[&md, "--fail", &map]);
        super::linux::command("mdadm", &[&md, "--remove", &map])?;
    }
    job.phase = FastMirrorReplacePhase::Allocating;
    save(job)?;
    teardown_aborted_fast_mirror_replace(pool, job, layout)?;
    // What the kernel still holds of a disk that is gone.
    for g in &job.replacement_members {
        if !layout.members.iter().any(|m| &m.records_guid == g) {
            let lv = fast_mirror_lv_name(&job.home_id);
            let dev = format!("/dev/ez{pool}d{}/{lv}", g.replace('-', ""));
            if let Some(name) = super::absence::mapping(&dev)? {
                super::linux::command("dmsetup", &["remove", &name])?;
            }
        }
    }
    Ok(())
}

/// Whether md has copied everything to the new side.
pub(super) fn fast_mirror_rebuilt(pool: &str, home_id: &str) -> bool {
    md_rebuilt(&fast_mirror_md_path(pool, home_id))
}

pub(super) fn md_rebuilt(path: &str) -> bool {
    let Some(name) = std::fs::canonicalize(path)
        .ok()
        .and_then(|p| Some(p.file_name()?.to_str()?.to_owned()))
    else {
        return false;
    };
    let is = |what: &str, wanted: &str| {
        std::fs::read_to_string(format!("/sys/block/{name}/md/{what}"))
            .is_ok_and(|v| v.trim() == wanted)
    };
    is("degraded", "0") && is("sync_action", "idle")
}

/// What the side to make has to take of its disks: at least as much as the one
/// that is left, and the checksums, 4 bytes for each 4096, and the journal.
pub(super) fn replacement_side_bytes(
    pool: &str,
    fm: &FastMirrorRecord,
    side: &str,
    journal_mib: u32,
    members: &[super::Member],
) -> Result<u64> {
    let data = fm.exported_sectors.saturating_mul(512);
    let needed = data
        .saturating_add(data / 1024)
        .saturating_add((u64::from(journal_mib) << 20) + (32 << 20));
    let left = side_backing(pool, fm, other_side(side), members)
        .ok_or_else(|| invalid("the side that is left is not connected"))?;
    let left: u64 = super::linux::command("blockdev", &["--getsize64", &left])?
        .trim()
        .parse()
        .map_err(|_| invalid(format!("unreadable size of {left}")))?;
    Ok(needed.max(left))
}

fn mapping_sectors(map: &str) -> Result<u64> {
    super::linux::command("blockdev", &["--getsz", map])?
        .trim()
        .parse()
        .map_err(|_| invalid(format!("unreadable size of {map}")))
}

/// How much of the new side is erased and read back. Both go over all of it.
fn prepared_percent(
    pool: &str,
    fm: &FastMirrorRecord,
    job: &FastMirrorReplaceJob,
    members: &[super::Member],
) -> Option<u64> {
    let device = match job.replacement_members.as_slice() {
        [one] => {
            let m = members.iter().find(|m| m.records_guid == *one)?;
            let vg = super::provision::vg(pool, m);
            format!("/dev/{vg}/{}", fast_mirror_lv_name(&fm.home_id))
        }
        _ => fast_mirror_side_md_path(pool, &fm.home_id, &job.side[..1]),
    };
    let device = std::fs::canonicalize(device).ok()?;
    let dir = Path::new("/sys/block").join(device.file_name()?);
    let read = |name| std::fs::read_to_string(dir.join(name)).ok();
    let size: u64 = read("size")?.trim().parse().ok()?;
    let stat = read("stat")?;
    let sectors = |column| stat.split_whitespace().nth(column)?.parse::<u64>().ok();
    let done = sectors(2)?.checked_add(sectors(6)?)?;
    Some((done.checked_mul(50)?.checked_div(size)?).min(99))
}

fn replacement_error(e: crate::operation::Refusal) -> crate::operation::Refusal {
    if e.0 == "smart-provider-failed"
        && (e.1.contains("insufficient free space")
            || e.1.contains("Insufficient suitable allocatable extents"))
    {
        tracing::warn!(%e, "no room for the replacement side");
        return crate::operation::Refusal(e.0, "No disk has enough free room. Add a disk.".into());
    }
    e
}

fn format_integrity(backing: &str, journal_mib: u32, wipe: bool) -> Result<()> {
    let journal = (u64::from(journal_mib) << 20).to_string();
    let interleave = super::parity::INTERLEAVE_SECTORS.to_string();
    let mut args = vec!["format", "--batch-mode"];
    if !wipe {
        args.push("--no-wipe");
    }
    args.extend(["--integrity", "crc32c", "--sector-size", "4096"]);
    args.extend(["--journal-size", &journal]);
    args.extend(["--interleave-sectors", &interleave, backing]);
    super::linux::command("integritysetup", &args)?;
    super::linux::command("blockdev", &["--flushbufs", backing]).map(drop)
}

pub(super) fn check_replacement_targets(
    pool: &str,
    job: &FastMirrorReplaceJob,
    members: &[super::Member],
) -> Result<()> {
    let name = fast_mirror_lv_name(&job.home_id);
    for guid in &job.replacement_members {
        let m = members
            .iter()
            .find(|m| &m.records_guid == guid)
            .ok_or_else(|| invalid("unknown replacement disk"))?;
        let vg = super::provision::vg(pool, m);
        let out = super::linux::lvm_on(m, "lvs", &["--all", "--noheadings", "-o", "lv_name", &vg])?;
        require(
            !out.lines().any(|line| line.trim() == name),
            &format!(
                "On {}, the volume name for this folder is already in use by an older part. Choose another disk.",
                super::backend::disk_name(m)
            ),
        )?;
    }
    Ok(())
}

/// Makes the new side on its disks and returns its integrity mapping, which
/// isn't part of the mirror yet.
fn make_replacement_side(
    pool: &str,
    fm: &FastMirrorRecord,
    job: &mut FastMirrorReplaceJob,
    save: &mut dyn FnMut(&FastMirrorReplaceJob) -> Result<()>,
    members: &[super::Member],
) -> Result<String> {
    let lv_name = fast_mirror_lv_name(&fm.home_id);
    let align = super::placement::EXTENT;
    let disks = job.replacement_members.len() as u64;
    let mut leg_bytes = job.side_bytes.div_ceil(disks).div_ceil(align) * align;
    if disks > 1 {
        leg_bytes += super::preview::FAST_MIRROR_RAID0_DATA_OFFSET_BYTES;
    }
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
        )
        .map_err(replacement_error)?;
        let uuid = super::linux::lvm_on(
            m,
            "lvs",
            &[
                "--noheadings",
                "-o",
                "lv_uuid",
                &format!("{vg_name}/{lv_name}"),
            ],
        )?;
        require(
            uuid.split_whitespace().count() == 1,
            "missing replacement volume ID",
        )?;
        job.lv_uuids.insert(g.clone(), uuid.trim().to_owned());
        save(job)?;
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
            // As when the side was first made: with mdadm's own choice, the
            // new side can be smaller than the old one, and is refused.
            "--data-offset=4096K".into(),
        ];
        args.extend(new_lvs.iter().cloned());
        let refs: Vec<&str> = args.iter().map(String::as_str).collect();
        super::linux::command("mdadm", &refs)?;
        r0
    };

    let int_name = fast_mirror_integrity_name(pool, &fm.home_id, &job.side);
    let _ = super::linux::command("integritysetup", &["close", &int_name]);
    prepare_copy(pool, fm, job, &backing, &int_name)
}

/// Checks that a side can be replaced, with the mirror open on the other one.
pub(super) fn check_fast_mirror_replace(
    pool: &str,
    fm: &FastMirrorRecord,
    job: &FastMirrorReplaceJob,
    members: &[super::Member],
    journal: &super::journal::Journal,
    lose_newer: bool,
) -> Result<()> {
    require(
        job.side == "ssd" || job.side == "hdd",
        "FastMirror replacement side must be 'ssd' or 'hdd'",
    )?;
    require(
        !job.replacement_members.is_empty(),
        "FastMirror replacement requires at least 1 replacement disk",
    )?;
    verify_degraded_fast_mirror_for_replace(pool, fm, &job.side, lose_newer)?;
    if undecided(pool, &fm.home_id).is_some() {
        assemble_fast_mirror_home(pool, fm, members, journal, Some(other_side(&job.side)))?;
        verify_degraded_fast_mirror_for_replace(pool, fm, &job.side, lose_newer)?;
    }
    Ok(())
}

/// Makes the new side and starts its rebuild. Wiping and reading the side
/// back takes hours on large disks, so this runs without the Store.
///
/// `Rebuilding` is saved before the side joins the mirror, so that a crash
/// resumes it instead of removing a live member.
pub(super) fn rebuild_fast_mirror_side(
    pool: &str,
    fm: &FastMirrorRecord,
    job: &mut FastMirrorReplaceJob,
    members: &[super::Member],
    save: &mut dyn FnMut(&FastMirrorReplaceJob) -> Result<()>,
) -> Result<()> {
    take_out_failed(pool, fm, &job.side)?;
    let map = if job.in_place {
        clear_stale_side(pool, fm, job, members)?
    } else {
        make_replacement_side(pool, fm, job, save, members)?
    };
    job.phase = FastMirrorReplacePhase::Rebuilding;
    save(job)?;
    // As a new member, never with --assume-clean.
    let md_path = fast_mirror_md_path(pool, &fm.home_id);
    let add = build_fast_mirror_replace_args(&md_path, &map, job.side == "hdd", true)?;
    let add: Vec<&str> = add.iter().map(String::as_str).collect();
    super::linux::command("mdadm", &add)?;
    super::failpoint("fast-mirror-replace-mid-rebuild")
}

/// md keeps a side that failed while it was connected until it is told to let
/// go of it.
fn take_out_failed(pool: &str, fm: &FastMirrorRecord, side: &str) -> Result<()> {
    let md = fast_mirror_md_path(pool, &fm.home_id);
    let map = format!(
        "/dev/mapper/{}",
        fast_mirror_integrity_name(pool, &fm.home_id, side)
    );
    if md_calls_faulty(&md, &map)? {
        super::linux::command("mdadm", &["--manage", &md, "--remove", &map])?;
    }
    Ok(())
}

fn md_calls_faulty(md: &str, map: &str) -> Result<bool> {
    let name = |path: &str| {
        let path = std::fs::canonicalize(path).ok()?;
        Some(path.file_name()?.to_str()?.to_owned())
    };
    let (Some(md), Some(dev)) = (name(md), name(map)) else {
        return Ok(false);
    };
    Ok(read_md_members(&md)?
        .iter()
        .any(|m| m.kname == dev && m.state.split(',').any(|flag| flag.trim() == "faulty")))
}

/// Makes the checksums of a stale side that is rebuilt where it is anew, so md
/// copies everything instead of trusting any of the old content. The kernel
/// would refuse the old ones for a single sector that can't be read.
fn clear_stale_side(
    pool: &str,
    fm: &FastMirrorRecord,
    job: &FastMirrorReplaceJob,
    members: &[super::Member],
) -> Result<String> {
    let backing = side_backing(pool, fm, &job.side, members)
        .ok_or_else(|| invalid("the side to rebuild is not connected"))?;
    let name = fast_mirror_integrity_name(pool, &fm.home_id, &job.side);
    super::guard::verified_dm_close(&name, None, Some(&backing))?;
    super::checksums::erase_header(&backing)?;
    prepare_copy(pool, fm, job, &backing, &name)
}

fn copy_sectors(pool: &str, fm: &FastMirrorRecord, side: &str) -> Option<u64> {
    let path = fast_mirror_md_path(pool, &fm.home_id);
    let md = super::telemetry::md_dir(&path)?;
    let read = |key: &str| {
        std::fs::read_to_string(md.join(key))
            .ok()
            .map(|v| v.trim().to_owned())
    };
    let sectors = mapping_sectors(&path).ok()?;
    let name = fast_mirror_integrity_name(pool, &fm.home_id, other_side(side));
    let dev = std::fs::canonicalize(format!("/dev/mapper/{name}")).ok()?;
    let from = format!("dev-{}", dev.file_name()?.to_str()?);
    (read("level")? == "raid1"
        && read("metadata_version")? == "1.2"
        && read("raid_disks")? == "2"
        && read("degraded")? == "1"
        && read("sync_action")? == "idle"
        && read("component_size")?
            .parse::<u64>()
            .ok()?
            .checked_mul(2)?
            == sectors
        && sectors > 0
        && sectors.is_multiple_of(8)
        && sectors <= fm.exported_sectors
        && read(&format!("{from}/state"))?
            .split(',')
            .any(|s| s == "in_sync")
        && super::first_pass::no_gaps(&md, &from)
        && md_uuid(&path).ok()? == fm.md_uuid)
        .then_some(sectors)
}

fn prepare_copy(
    pool: &str,
    fm: &FastMirrorRecord,
    job: &FastMirrorReplaceJob,
    backing: &str,
    name: &str,
) -> Result<String> {
    let copy = copy_sectors(pool, fm, &job.side);
    format_integrity(backing, job.journal_mib, copy.is_none())?;
    super::checksums::open(backing, name)?;
    let map = format!("/dev/mapper/{name}");
    // md refuses a smaller one, and after the join the job can't be given up.
    let size = mapping_sectors(&map)?;
    require(
        size >= fm.exported_sectors,
        "the new Fast mirror side is smaller than the one that is left",
    )?;
    if let Some(copy) = copy {
        super::first_pass::erase_edges(&map, size - copy)?;
        // Probes before the ends were written count until the mapping closes.
        let _ = super::linux::command("udevadm", &["settle", "--timeout=10"]);
        super::guard::verified_dm_close(name, None, Some(backing))?;
        super::checksums::open(backing, name)?;
        require(
            mapping_sectors(&map)? == size,
            "the Fast mirror side changed size",
        )?;
    } else {
        verify_zero_readback_o_direct(&map)?;
    }
    Ok(map)
}

pub(super) fn finish_fast_mirror_replace_rebuild(
    pool: &str,
    fm: &FastMirrorRecord,
    job: &FastMirrorReplaceJob,
) -> Result<()> {
    wait_and_verify_fast_mirror_rebuild(pool, fm, job)
}

/// Returns true if the replacement dm-integrity mapping is currently joined to the parent RAID1.
pub fn replacement_joined_to_parent_md(pool: &str, job: &FastMirrorReplaceJob) -> bool {
    replacement_in_md(pool, job).is_some()
}

fn replacement_in_md(pool: &str, job: &FastMirrorReplaceJob) -> Option<MdMemberSysfs> {
    let md_path = fast_mirror_md_path(pool, &job.home_id);
    let int_name = fast_mirror_integrity_name(pool, &job.home_id, &job.side);
    let map = format!("/dev/mapper/{int_name}");
    let real_md = std::fs::canonicalize(&md_path).ok()?;
    let md_kname = real_md.file_name()?.to_str()?;
    let real_map = std::fs::canonicalize(&map).ok()?;
    let dm_kname = real_map.file_name()?.to_str()?;
    read_md_members(md_kname)
        .ok()?
        .into_iter()
        .find(|m| m.kname == dm_kname)
}

/// Guard-backed teardown of an aborted (pre-join, `Allocating` phase) FastMirrorReplaceJob.
/// Refuses to tear down if already decided, in `Rebuilding`/`ReadyToCommit`, or if the
/// replacement mapping is currently joined to the parent FastMirror md array.
pub fn teardown_aborted_fast_mirror_replace(
    pool: &str,
    job: &FastMirrorReplaceJob,
    committed_layout: &super::Layout,
) -> Result<()> {
    require(
        !job.decided,
        "refusing to tear down an already-decided FastMirrorReplaceJob",
    )?;
    require(
        job.phase == FastMirrorReplacePhase::Allocating,
        "refusing to tear down a FastMirrorReplaceJob in Rebuilding/ReadyToCommit phase; resume rebuild instead",
    )?;
    require(
        !replacement_joined_to_parent_md(pool, job),
        "refusing to tear down a replacement device already joined to the parent FastMirror md array",
    )?;
    let int_name = fast_mirror_integrity_name(pool, &job.home_id, &job.side);
    if Path::new(&format!("/dev/mapper/{int_name}"))
        .try_exists()
        .unwrap_or(false)
    {
        super::linux::command("integritysetup", &["close", &int_name])?;
    }
    if job.in_place {
        return Ok(());
    }
    let side_tag = if job.side == "ssd" { "s" } else { "h" };
    let r0 = fast_mirror_side_md_path(pool, &job.home_id, side_tag);
    if Path::new(&r0).try_exists().unwrap_or(false) {
        super::linux::command("mdadm", &["--stop", &r0])?;
    }
    let lv_name = fast_mirror_lv_name(&job.home_id);
    let allowed: BTreeSet<String> = job.replacement_members.iter().cloned().collect();
    // Before the UUID is saved, only a tag unique to this attempt proves
    // ownership. Older jobs reused the same tag for the whole mirror.
    let unique = job.pool == pool && super::linux::replacement_attempt(&job.lv_tag, &lv_name[2..]);
    let mut discovered = Vec::new();
    for m in &committed_layout.members {
        let uuid = job.lv_uuids.get(&m.records_guid);
        if uuid.is_none() && !(unique && allowed.contains(&m.records_guid)) {
            continue;
        }
        let vg = super::provision::vg(pool, m);
        let rows = super::guard::query_lvs_select(&format!("vg_name={vg} && lv_name={lv_name}"))?;
        discovered.extend(rows.into_iter().filter(|row| match uuid {
            Some(id) => row.lv_uuid == *id,
            None => {
                row.lv_tags.len() == 2
                    && row.lv_tags.iter().any(|tag| tag == "enz_lv")
                    && row.lv_tags.contains(&job.lv_tag)
            }
        }));
    }
    let plan = super::guard::validate_lv_removal_batch(
        pool,
        &committed_layout.members,
        &allowed,
        &lv_name,
        Some(&job.lv_tag),
        &job.lv_uuids,
        &discovered,
        Some(committed_layout),
        None,
    )?;
    for item in plan {
        let m = committed_layout
            .members
            .iter()
            .find(|m| m.records_guid == item.disk_guid)
            .ok_or_else(|| {
                invalid("missing member for guarded FastMirror replacement LV removal")
            })?;
        let target = format!("{}/{}", item.vg_name, item.lv_name);
        super::linux::mutate_pv(m, "lvremove", &["-y", &target])?;
    }
    Ok(())
}

/// A cache sits on one device. A set with several groups has one per group.
pub fn check_cacheable(layout: &super::Layout, home_id: &str) -> Result<()> {
    require(
        !layout
            .parity_sets
            .iter()
            .any(|p| p.home_id == home_id && p.is_spanned()),
        "This Parity folder was grown onto more disks, so it can't use an SSD cache",
    )
}

/// Resolve `(origin_dev, origin_uuid, mount_dir)` for a cached `home_id`.
/// Supports ParitySet origins (`/dev/md/ezp-...`) and single-leg Area origins (`/dev/{vg}/a{fs_uuid}`).
pub fn resolve_cache_origin(
    pool: &str,
    home_id: &str,
    layout: &super::Layout,
) -> Result<(String, String, String)> {
    if let Some(ps) = layout.parity_sets.iter().find(|p| p.home_id == home_id) {
        let p8: String = pool.chars().take(8).collect();
        let h8: String = ps.home_id.chars().take(8).collect();
        return Ok((
            format!("/dev/md/ezp-{p8}-{h8}"),
            ps.fs_uuid.clone(),
            super::parity::mount_path(pool, &ps.home_id),
        ));
    }
    if let Some(area) = layout
        .areas
        .iter()
        .find(|a| a.fs_uuid.replace('-', "") == home_id || a.fs_uuid == home_id)
    {
        require(
            area.legs.len() == 1,
            "SSD cache applies only to Parity or single-disk (1-leg) areas",
        )?;
        let leg = &area.legs[0];
        let m = layout
            .members
            .iter()
            .find(|m| &m.records_guid == leg)
            .ok_or_else(|| invalid("missing member for cached single-disk area"))?;
        let vg = super::provision::vg(pool, m);
        return Ok((
            format!("/dev/{vg}/a{}", area.fs_uuid),
            area.fs_uuid.clone(),
            super::activation::path(pool, &area.fs_uuid),
        ));
    }
    Err(invalid(format!(
        "unknown Stage D cache origin home '{home_id}' (must be a Parity set or 1-leg area)"
    )))
}

fn device_maj_min(dev: &str) -> Result<String> {
    let out = super::linux::command("lsblk", &["-dn", "-o", "MAJ:MIN", dev])?;
    let mm = out.trim().to_owned();
    require(
        mm.contains(':'),
        &format!("unreadable MAJ:MIN for block device '{dev}': '{mm}'"),
    )?;
    Ok(mm)
}

pub fn verify_dm_zero_holders(dm_name: &str) -> Result<()> {
    let dm_path = format!("/dev/mapper/{dm_name}");
    if !Path::new(&dm_path).try_exists().unwrap_or(false) {
        return Ok(());
    }
    let real = std::fs::canonicalize(&dm_path).map_err(unavailable)?;
    let kname = real
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| unavailable(format!("unreadable kernel dm name for {dm_path}")))?;
    let holders_dir = format!("/sys/block/{kname}/holders");
    let entries: Vec<String> = std::fs::read_dir(&holders_dir)
        .map_err(unavailable)?
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    require(
        entries.is_empty(),
        &format!("dm target {dm_name} still has active holders: {entries:?}"),
    )?;
    Ok(())
}

pub fn dm_target_is_suspended(dm_name: &str) -> Result<bool> {
    let dm_path = format!("/dev/mapper/{dm_name}");
    if !Path::new(&dm_path).try_exists().unwrap_or(false) {
        return Ok(false);
    }
    let out = super::linux::command(
        "dmsetup",
        &["info", "-c", "--noheadings", "-o", "attr", dm_name],
    )?;
    Ok(out.trim().contains('s'))
}

/// Verify the origin block device exists, matches expected sector count, and flushes buffers.
pub fn verify_origin_healthy(origin_dev: &str, expected_sectors: u64) -> Result<()> {
    require(
        Path::new(origin_dev).try_exists().unwrap_or(false),
        &format!("origin device '{origin_dev}' does not exist"),
    )?;
    let sectors: u64 = super::linux::command("blockdev", &["--getsz", origin_dev])?
        .trim()
        .parse()
        .map_err(invalid)?;
    require(
        sectors == expected_sectors,
        &format!(
            "origin device '{origin_dev}' sector count mismatch (got {sectors}, expected {expected_sectors})"
        ),
    )?;
    super::linux::command("blockdev", &["--flushbufs", origin_dev])?;
    Ok(())
}

/// Verify that a live `dm-cache` target's kernel table binds the exact expected
/// `origin_sectors`, `meta_dm`, `data_dm`, and `origin_dev` major:minor identities.
pub fn verify_live_cache_table(
    pool: &str,
    ca: &CacheAttachmentRecord,
    origin_dev: &str,
) -> Result<()> {
    let dm_name = cache_dm_name(pool, &ca.home_id);
    let meta_dm = format!("/dev/mapper/{}", cache_meta_linear_name(pool, &ca.home_id));
    let data_dm = format!("/dev/mapper/{}", cache_data_linear_name(pool, &ca.home_id));
    let want_meta = device_maj_min(&meta_dm)?;
    let want_data = device_maj_min(&data_dm)?;
    let want_orig = device_maj_min(origin_dev)?;
    let table = super::linux::command("dmsetup", &["table", &dm_name])?;
    let line = table
        .lines()
        .next()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .ok_or_else(|| unavailable(format!("empty dmsetup table for {dm_name}")))?;
    let parts: Vec<&str> = line.split_whitespace().collect();
    require(
        parts.len() >= 6 && parts[0] == "0" && parts[2] == "cache",
        &format!("unexpected dm-cache table for {dm_name}: {line}"),
    )?;
    let live_sectors: u64 = parts[1].parse().map_err(invalid)?;
    require(
        live_sectors == ca.origin_sectors,
        &format!(
            "dm-cache {dm_name} sector count mismatch (live={live_sectors}, expected={})",
            ca.origin_sectors
        ),
    )?;
    require(
        parts[3] == want_meta && parts[4] == want_data && parts[5] == want_orig,
        &format!(
            "dm-cache {dm_name} table binding mismatch: live=({},{},{}) expected=({},{},{})",
            parts[3], parts[4], parts[5], want_meta, want_data, want_orig
        ),
    )?;
    Ok(())
}

/// Return true ONLY if `mount_dir` is mounted specifically from `expected_dev` (comparing MAJ:MIN).
pub fn verify_mount_source(mount_dir: &str, expected_dev: &str) -> Result<bool> {
    let out = match super::linux::command(
        "findmnt",
        &["-rn", "-o", "SOURCE", "--mountpoint", mount_dir],
    ) {
        Ok(o) => o,
        Err(_) => return Ok(false),
    };
    let src = out.trim();
    if src.is_empty() {
        return Ok(false);
    }
    let src_mm = match device_maj_min(src) {
        Ok(m) => m,
        Err(_) => return Ok(false),
    };
    let exp_mm = match device_maj_min(expected_dev) {
        Ok(m) => m,
        Err(_) => return Ok(false),
    };
    Ok(src_mm == exp_mm)
}

/// Verify `mdadm --examine` on each cache mirror integrity member before assembly:
/// exact Array UUID match and non-faulty state (prevents assembling a stale/foreign leg).
fn verify_cache_md_members(expected_uuid: &str, int_maps: &[String]) -> Result<()> {
    require(
        !int_maps.is_empty(),
        "no integrity mappings available for mirrored cache assembly",
    )?;
    for map in int_maps {
        let ex = super::linux::command("mdadm", &["--examine", map])?;
        let uuid_line = ex
            .lines()
            .find(|l| l.trim_start().starts_with("Array UUID"))
            .and_then(|l| l.split_once(':').map(|(_, v)| v.trim()))
            .ok_or_else(|| {
                unavailable(format!("missing Array UUID on cache mirror member {map}"))
            })?;
        require(
            uuid_line == expected_uuid,
            &format!(
                "cache mirror member {map} Array UUID mismatch (got {uuid_line}, expected {expected_uuid})"
            ),
        )?;
        let faulty = ex.lines().any(|l| {
            let t = l.trim();
            t.starts_with("Device Role") && t.to_ascii_lowercase().contains("faulty")
        });
        require(
            !faulty,
            &format!(
                "cache mirror member {map} is marked faulty in md superblock; refusing stale leg"
            ),
        )?;
    }
    Ok(())
}

/// Partition a cache backing device into `-meta` (16 MiB, zeroed only if nothing in it is needed)
/// and `-data` linear dm-targets. Refuses to zero an existing metadata mapping.
fn create_cache_linear_slices(
    pool: &str,
    home_id: &str,
    backing: &str,
    meta_sectors: u64,
    data_offset_sectors: u64,
    data_sectors: u64,
    zero_meta: bool,
) -> Result<(String, String)> {
    let meta_name = cache_meta_linear_name(pool, home_id);
    let data_name = cache_data_linear_name(pool, home_id);
    let meta_dm = format!("/dev/mapper/{meta_name}");
    let data_dm = format!("/dev/mapper/{data_name}");
    let meta_exists = Path::new(&meta_dm).try_exists().unwrap_or(false);
    let data_exists = Path::new(&data_dm).try_exists().unwrap_or(false);
    if zero_meta {
        require(
            !meta_exists && !data_exists,
            &format!("refusing to zero existing cache linear mappings ({meta_name}/{data_name})"),
        )?;
    }
    if !meta_exists {
        let table = format!("0 {meta_sectors} linear {backing} 0");
        super::linux::command("dmsetup", &["create", &meta_name, "--table", &table])?;
    }
    if zero_meta {
        let mib = (meta_sectors / 2048).max(1).to_string();
        super::linux::command(
            "dd",
            &[
                "if=/dev/zero",
                &format!("of={meta_dm}"),
                "bs=1M",
                &format!("count={mib}"),
                "conv=fsync",
                "status=none",
            ],
        )?;
        super::linux::command("blockdev", &["--flushbufs", &meta_dm])?;
    }
    if !data_exists {
        let table = format!("0 {data_sectors} linear {backing} {data_offset_sectors}");
        super::linux::command("dmsetup", &["create", &data_name, "--table", &table])?;
    }
    Ok((meta_dm, data_dm))
}

/// Provisions cache LVs, optional 2-SSD mirror, and `dm-cache` offline; caller must commit `Finish` durably before mounting.
pub(super) fn provision_and_attach_cache(
    store: &mut super::Store,
    job: &CacheAttachJob,
    origin_dev: &str,
    origin_uuid: &str,
    mount_dir: &str,
    members: &[super::Member],
) -> Result<CacheAttachmentRecord> {
    let pool = job.pool.as_str();
    require(
        !job.cache_members.is_empty() && job.cache_members.len() <= 2,
        "Stage D SSD cache requires 1 or 2 cache SSDs",
    )?;
    require(
        job.attachment_generation > 0,
        "Stage D cache attachment_generation must be strictly positive",
    )?;
    if job.mode == CacheMode::WriteBack {
        require(
            writeback_cache_enabled(),
            "WriteBack dm-cache is gated off until qualification passes",
        )?;
        require(
            job.cache_members.len() == 2,
            "WriteBack SSD cache strictly requires 2 mirrored SSDs",
        )?;
    }
    require(
        Path::new(origin_dev).try_exists().unwrap_or(false),
        &format!("Stage D cache origin device {origin_dev} does not exist"),
    )?;
    // Propagate mount probe errors (stacked mounts / failed findmnt / unexpected identity) and prove offline!
    if super::linux::mounted(mount_dir, origin_uuid, 5)? {
        let _ = super::linux::command("btrfs", &["filesystem", "sync", mount_dir]);
        super::linux::command("umount", &[mount_dir])?;
        require(
            !super::linux::mounted(mount_dir, origin_uuid, 5)?,
            &format!("origin mount {mount_dir} remained mounted after umount"),
        )?;
    }
    let origin_sectors: u64 = super::linux::command("blockdev", &["--getsz", origin_dev])?
        .trim()
        .parse()
        .map_err(invalid)?;
    require(origin_sectors > 0, "origin device has 0 sectors")?;

    let lv_name = cache_lv_name(&job.home_id);
    let align = super::placement::EXTENT;
    let leg_bytes = job.cache_bytes.max(64 << 20).div_ceil(align) * align;
    let mut lvs = Vec::with_capacity(job.cache_members.len());
    let mut cache_lv_uuids = std::collections::BTreeMap::new();
    for g in &job.cache_members {
        let m = members
            .iter()
            .find(|m| &m.records_guid == g)
            .ok_or_else(|| invalid(format!("unknown cache SSD member {g}")))?;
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
        let lv_uuid = super::linux::command(
            "lvs",
            &[
                "--noheadings",
                "-o",
                "lv_uuid",
                &format!("{vg_name}/{lv_name}"),
            ],
        )?
        .trim()
        .to_owned();
        require(!lv_uuid.is_empty(), "created cache LV has empty UUID")?;
        cache_lv_uuids.insert(g.clone(), lv_uuid);
        lvs.push(format!("/dev/{vg_name}/{lv_name}"));
    }

    let (backing, cache_array_uuid) = if lvs.len() == 1 {
        (lvs[0].clone(), None)
    } else {
        // Only the new cache volumes are written here. Keep the pool lease
        // while other folders finish saves against the unchanged layout.
        let int_maps = store.unlocked(|_| {
            let j_bytes = (u64::from(job.journal_mib) << 20).to_string();
            let mut int_maps = Vec::with_capacity(2);
            for (idx, lv) in lvs.iter().enumerate() {
                let iname = cache_integrity_name(pool, &job.home_id, idx);
                if Path::new(&format!("/dev/mapper/{iname}"))
                    .try_exists()
                    .unwrap_or(false)
                {
                    super::linux::command("integritysetup", &["close", &iname])?;
                }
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
                        lv,
                    ],
                )?;
                super::linux::command("blockdev", &["--flushbufs", lv])?;
                super::checksums::open(lv, &iname)?;
                let map = format!("/dev/mapper/{iname}");
                let _ = verify_zero_readback_o_direct(&map)?;
                int_maps.push(map);
            }
            Ok(int_maps)
        })?;
        let history = store.history(pool)?;
        let pending: Option<CacheAttachJob> = store
            .journal
            .single(&format!("pools/{pool}/cache-attach-job"))?;
        require(
            history.settled()
                && !history.destroyed
                && history.tip().is_some_and(|r| {
                    r.txid == job.base_txid && r.generation == job.base_generation
                })
                && pending.as_ref() == Some(job),
            "cache preparation changed",
        )?;
        store.check_loss(pool)?;
        let layout = store.verified_layout(pool)?;
        let (device, uuid, dir) = resolve_cache_origin(pool, &job.home_id, &layout)?;
        require(
            device == origin_dev
                && uuid == origin_uuid
                && dir == mount_dir
                && !super::linux::mounted(mount_dir, origin_uuid, 5)?,
            "cache origin changed",
        )?;
        let md_path = cache_md_path(pool, &job.home_id);
        if Path::new(&md_path).try_exists().unwrap_or(false) {
            super::linux::command("mdadm", &["--stop", &md_path])?;
        }
        super::linux::command(
            "mdadm",
            &[
                "--create",
                &md_path,
                "--run",
                "--metadata=1.2",
                "--level=1",
                "--raid-devices=2",
                "--bitmap=internal",
                "--assume-clean",
                &int_maps[0],
                &int_maps[1],
            ],
        )?;
        let export = super::linux::command("mdadm", &["--detail", "--export", &md_path])?;
        let md_uuid = export
            .lines()
            .find_map(|l| l.strip_prefix("MD_UUID="))
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| unavailable("unreadable cache RAID1 MD_UUID"))?
            .to_owned();
        (md_path, Some(md_uuid))
    };

    let total_sectors: u64 = super::linux::command("blockdev", &["--getsz", &backing])?
        .trim()
        .parse()
        .map_err(invalid)?;
    let block_size_sectors = (job.block_size_bytes / 512).max(128);
    let meta_sectors: u64 = 32_768; // 16 MiB
    require(
        total_sectors > meta_sectors + u64::from(block_size_sectors) * 4,
        "cache backing device too small for metadata + data slices",
    )?;
    let data_offset_sectors = meta_sectors;
    let raw_data = total_sectors - data_offset_sectors;
    let data_sectors = (raw_data / u64::from(block_size_sectors)) * u64::from(block_size_sectors);
    let (meta_dm, data_dm) = create_cache_linear_slices(
        pool,
        &job.home_id,
        &backing,
        meta_sectors,
        data_offset_sectors,
        data_sectors,
        true,
    )?;

    let dm_name = cache_dm_name(pool, &job.home_id);
    let table = build_dm_cache_table(
        origin_sectors,
        &meta_dm,
        &data_dm,
        origin_dev,
        job.block_size_bytes,
        job.mode,
        "smq",
        false,
    )?;
    super::linux::command("dmsetup", &["create", &dm_name, "--table", &table])?;
    let status_out = super::linux::command("dmsetup", &["status", &dm_name])?;
    let parsed = parse_dm_cache_status(&status_out)?;
    parsed.verify_active_mode(job.mode)?;

    let rec = CacheAttachmentRecord {
        home_id: job.home_id.clone(),
        origin_uuid: origin_uuid.to_owned(),
        origin_sectors,
        cache_members: job.cache_members.iter().cloned().collect(),
        cache_array_uuid,
        meta_offset_sectors: 0,
        meta_sectors,
        data_offset_sectors,
        data_sectors,
        block_size_sectors,
        metadata_version: 2,
        mode: job.mode,
        attachment_generation: job.attachment_generation,
        ownership: CacheOwnership::Attached {
            attachment_generation: job.attachment_generation,
            mode: job.mode,
            exclusively_writethrough: job.mode == CacheMode::WriteThrough,
        },
        // Caller sets finish_durable=true inside the canonical Finish commit and mounts ONLY AFTER!
        finish_durable: true,
        lv_tag: job.lv_tag.clone(),
        cache_lv_uuids,
    };
    verify_live_cache_table(pool, &rec, origin_dev)?;
    Ok(rec)
}

fn mount_home(dev: &str, dir: &str, read_only: bool) -> Result<()> {
    let area = super::activation::area_at(dir);
    let mut opts = "nodev,nosuid,noexec".to_owned();
    if read_only {
        opts.push_str(",ro");
    }
    // Clearing that a power cut interrupted must not go on by itself. In Parity
    // folders it does, because a change of their disks has to.
    if area.is_some() {
        opts.push_str(",skip_balance");
    }
    super::linux::command("mount", &["-t", "btrfs", "-o", &opts, dev, dir])?;
    if let Some(area) = area.filter(|_| !read_only)
        && let Err(e) = super::compact::forget_interrupted(dir, area)
    {
        tracing::warn!(area, %e, "interrupted clearing not stopped yet");
    }
    Ok(())
}

/// Mounts through a committed `dm-cache` target; never call before canonical `Finish` is durable on required members.
pub fn mount_cache_home(
    pool: &str,
    ca: &CacheAttachmentRecord,
    origin_dev: &str,
    mount_dir: &str,
    read_only: bool,
) -> Result<()> {
    let dm_name = cache_dm_name(pool, &ca.home_id);
    let dm_path = format!("/dev/mapper/{dm_name}");
    verify_live_cache_table(pool, ca, origin_dev)?;
    let status_out = super::linux::command("dmsetup", &["status", "--noflush", &dm_name])?;
    let parsed = parse_dm_cache_status(&status_out)?;
    parsed.verify_active_mode(ca.mode)?;
    super::activation::mount_point(mount_dir)?;
    if (super::parity::session::unread(pool, &ca.home_id)
        || read_only && super::linux::command("blockdev", &["--getro", origin_dev])?.trim() == "1")
        && super::activation::unreplayed(std::slice::from_ref(&dm_path))
    {
        require(read_only, "the last save has to be read first")?;
        super::parity::mount_unreplayed(&dm_path, mount_dir)?;
    } else {
        mount_home(&dm_path, mount_dir, read_only)?;
    }
    require(
        verify_mount_source(mount_dir, &dm_path)?,
        &format!("mount verification failed: {mount_dir} is not backed by {dm_path}"),
    )?;
    Ok(())
}

/// The kernel says Error instead of a status when it can't read what the cache
/// knows about its blocks.
fn status_gave_up(status: &str, ca: &CacheAttachmentRecord) -> bool {
    let fail = status.trim().strip_suffix(" cache Error");
    let fail = fail.map(|range| format!("{range} cache Fail"));
    parse_dm_cache_status(fail.as_deref().unwrap_or(status)).is_ok_and(|s| s.gave_up(ca))
}

/// Whether this home has to go on without its cache. Asked without a flush,
/// which a failing SSD may never finish.
pub(super) fn gave_up(pool: &str, ca: &CacheAttachmentRecord) -> bool {
    let name = cache_dm_name(pool, &ca.home_id);
    Path::new(&format!("/dev/mapper/{name}")).exists()
        && !dm_target_is_suspended(&name).unwrap_or(true)
        && super::linux::command("dmsetup", &["status", "--noflush", &name])
            .is_ok_and(|status| status_gave_up(&status, ca))
}

/// Whether the kernel gave a cache up, or never got it to work.
pub(super) fn stopped_working(pool: &str, ca: &CacheAttachmentRecord) -> bool {
    if ca.exclusively_write_through() {
        return gave_up(pool, ca);
    }
    let name = cache_dm_name(pool, &ca.home_id);
    let working = super::linux::command("dmsetup", &["status", "--noflush", &name])
        .and_then(|status| parse_dm_cache_status(&status))
        .is_ok_and(|status| {
            matches!(status, DmCacheStatus::Active { mode, needs_check, .. } if mode == "rw" && !needs_check)
        });
    matches!(ca.ownership, CacheOwnership::Attached { .. }) && !working
}

/// Keep the cache from writing its saves to the disks, or let it go on. Once
/// this returns, nothing is on its way to the disks any more.
pub(super) fn hold_write_back(pool: &str, home_id: &str, hold: bool) -> Result<()> {
    let name = cache_dm_name(pool, home_id);
    if !Path::new(&format!("/dev/mapper/{name}"))
        .try_exists()
        .map_err(unavailable)?
    {
        return Ok(());
    }
    let status = super::linux::command("dmsetup", &["status", &name])?;
    if status.contains(" migration_threshold 0 ") != hold {
        let sectors = if hold { "0" } else { "2048" };
        super::linux::command(
            "dmsetup",
            &["message", &name, "0", "migration_threshold", sectors],
        )?;
    }
    if hold {
        // Suspending waits for the blocks that are being moved.
        super::linux::command("dmsetup", &["suspend", &name])?;
        super::linux::command("dmsetup", &["resume", &name])?;
    }
    Ok(())
}

/// Resume a suspended cache whose hold was cut off. Nothing else suspends a
/// cache that may not write to the disks.
pub(super) fn resume_held(pool: &str, ca: &CacheAttachmentRecord) -> Result<()> {
    let name = cache_dm_name(pool, &ca.home_id);
    if matches!(ca.ownership, CacheOwnership::Attached { .. })
        && dm_target_is_suspended(&name)?
        && super::linux::command("dmsetup", &["status", &name])?.contains(" migration_threshold 0 ")
    {
        super::linux::command("dmsetup", &["resume", &name])?;
    }
    Ok(())
}

/// Fail-closed removal of cache kernel stack (dm-cache, linear slices, md RAID1, dm-integrity).
/// Propagates any error when an existing target refuses to stop/close and verifies zero residuals.
pub fn stop_cache_kernel_stack_strict(pool: &str, home_id: &str) -> Result<()> {
    let dm_name = cache_dm_name(pool, home_id);
    let data_name = cache_data_linear_name(pool, home_id);
    let meta_name = cache_meta_linear_name(pool, home_id);
    let md_path = cache_md_path(pool, home_id);

    for name in [&dm_name, &data_name, &meta_name] {
        let p = format!("/dev/mapper/{name}");
        if Path::new(&p).try_exists().unwrap_or(false) {
            verify_dm_zero_holders(name)?;
            super::linux::command("dmsetup", &["remove", "--retry", name])?;
            require(
                !Path::new(&p).try_exists().unwrap_or(false),
                &format!("residual dm target {p} survived dmsetup remove"),
            )?;
        }
    }
    if Path::new(&md_path).try_exists().unwrap_or(false) {
        super::linux::command("mdadm", &["--stop", &md_path])?;
        require(
            !Path::new(&md_path).try_exists().unwrap_or(false),
            &format!("residual md array {md_path} survived mdadm --stop"),
        )?;
    }
    for idx in 0..2 {
        let iname = cache_integrity_name(pool, home_id, idx);
        let p = format!("/dev/mapper/{iname}");
        if Path::new(&p).try_exists().unwrap_or(false) {
            super::linux::command("integritysetup", &["close", &iname])?;
            require(
                !Path::new(&p).try_exists().unwrap_or(false),
                &format!("residual integrity target {p} survived integritysetup close"),
            )?;
        }
    }
    Ok(())
}

/// Guard-backed teardown of an aborted (pre-commit, never-mounted) `CacheAttachJob`,
/// restoring the untouched bare origin mount.
pub fn teardown_aborted_cache_attach(
    pool: &str,
    job: &CacheAttachJob,
    origin_dev: &str,
    mount_dir: &str,
    committed_layout: &super::Layout,
) -> Result<()> {
    require(
        !job.decided,
        "refusing to tear down an already-decided CacheAttachJob",
    )?;
    require(
        !committed_layout
            .cache_attachments
            .iter()
            .any(|c| c.home_id == job.home_id),
        "refusing to tear down a CacheAttachJob already committed in layout",
    )?;
    let dm_path = format!("/dev/mapper/{}", cache_dm_name(pool, &job.home_id));
    if verify_mount_source(mount_dir, &dm_path).unwrap_or(false) {
        super::linux::command("umount", &[mount_dir])?;
    }
    stop_cache_kernel_stack_strict(pool, &job.home_id)?;
    let allowed: BTreeSet<String> = job.cache_members.iter().cloned().collect();
    reclaim_cache_lvs_guarded(
        pool,
        &job.home_id,
        &job.lv_tag,
        &allowed,
        &job.cache_lv_uuids,
        committed_layout,
    )?;
    if Path::new(origin_dev).try_exists().unwrap_or(false)
        && !verify_mount_source(mount_dir, origin_dev).unwrap_or(false)
    {
        super::activation::mount_point(mount_dir)?;
        mount_home(origin_dev, mount_dir, false)?;
    }
    Ok(())
}

// Reconstructs `dm-cache` offline while enforcing degraded-mirror authority, LV/md UUIDs, and live table binding.
fn reconstruct_cache_offline(
    pool: &str,
    ca: &CacheAttachmentRecord,
    origin_dev: &str,
    layout: &super::Layout,
    journal: &super::journal::Journal,
) -> Result<usize> {
    let dm_name = cache_dm_name(pool, &ca.home_id);
    let dm_path = format!("/dev/mapper/{dm_name}");
    let lv_name = cache_lv_name(&ca.home_id);
    let retired_set: BTreeSet<String> = layout
        .retired
        .iter()
        .map(|r| r.records_guid.clone())
        .collect();
    let mut fenced = None;
    if ca.cache_members.len() == 2 {
        // Record live degradation immediately if the 2-SSD md array is already running degraded!
        let _ = record_live_cache_mirror_authority(pool, ca, journal);
        let auth_path = cache_authority_path(pool, &ca.home_id);
        if journal.exists(&auth_path)? {
            fenced = journal
                .single::<Option<CacheMirrorAuthority>>(&auth_path)?
                .filter(|auth| auth.attachment_generation == ca.attachment_generation)
                .map(|auth| auth.fenced_peer_member);
        }
    }
    let mut present_lvs: Vec<(usize, String, String)> = Vec::new();
    for (idx, g) in ca.cache_members.iter().enumerate() {
        // An SSD that stopped working is out of date, even if it answers again.
        if fenced.as_ref() == Some(g) {
            continue;
        }
        if let Some(m) = layout.members.iter().find(|m| &m.records_guid == g) {
            let p = format!("/dev/{}/{lv_name}", super::provision::vg(pool, m));
            if Path::new(&p).try_exists().unwrap_or(false) {
                if let Some(want_uuid) = ca.cache_lv_uuids.get(g) {
                    let got_uuid =
                        super::linux::lvm_on(m, "lvs", &["--noheadings", "-o", "lv_uuid", &p])?
                            .trim()
                            .to_owned();
                    require(
                        &got_uuid == want_uuid,
                        &format!(
                            "cache LV {p} UUID mismatch (got {got_uuid}, expected {want_uuid}); refusing stale device"
                        ),
                    )?;
                }
                present_lvs.push((idx, g.clone(), p));
            }
        }
    }
    require(
        !present_lvs.is_empty(),
        "no verified cache SSD LVs present for cache reconstruction",
    )?;
    // Enforce and persist degraded-mirror authority for a 1-of-2 cache SSD even if a live target exists.
    if ca.cache_members.len() == 2 && present_lvs.len() == 1 {
        let (idx, ref surv_guid, ref surv_lv) = present_lvs[0];
        let iname = cache_integrity_name(pool, &ca.home_id, idx);
        let map = format!("/dev/mapper/{iname}");
        if !Path::new(&map).try_exists().unwrap_or(false) {
            super::checksums::open(surv_lv, &iname)?;
        }
        let ex_out = super::linux::command("mdadm", &["--examine", &map])?;
        let ex_info = parse_md_examine(&ex_out)?;
        let auth_path = cache_authority_path(pool, &ca.home_id);
        let existing_auth = if journal.exists(&auth_path)? {
            journal.single::<Option<CacheMirrorAuthority>>(&auth_path)?
        } else {
            None
        };
        if let Some(new_auth) = validate_cache_mirror_survivor(
            ca,
            surv_guid,
            &ex_info,
            existing_auth.as_ref(),
            &retired_set,
        )? {
            journal.replace(&auth_path, &Some(&new_auth))?;
        }
    }
    use_up_closed_mirror(pool, &ca.home_id, journal)?;
    // Verify lower md mirror UUID even when a live dm-cache target already exists.
    if ca.cache_members.len() == 2 {
        let md_path = cache_md_path(pool, &ca.home_id);
        let want_uuid = ca
            .cache_array_uuid
            .as_deref()
            .ok_or_else(|| unavailable("missing cache_array_uuid for 2-SSD mirrored cache"))?;
        if Path::new(&md_path).try_exists().unwrap_or(false) {
            let export = super::linux::command("mdadm", &["--detail", "--export", &md_path])?;
            let got_uuid = export
                .lines()
                .find_map(|l| l.strip_prefix("MD_UUID="))
                .map(str::trim)
                .unwrap_or("");
            require(
                got_uuid == want_uuid,
                &format!(
                    "existing {md_path} MD_UUID mismatch (got {got_uuid}, expected {want_uuid})"
                ),
            )?;
        }
    }
    if Path::new(&dm_path).try_exists().unwrap_or(false) {
        verify_live_cache_table(pool, ca, origin_dev)?;
        return Ok(present_lvs.len());
    }
    // A write that failed can have left an older copy on the SSD, and nothing
    // shows that any more. The disks hold everything, so it starts empty.
    let empty = ca.exclusively_write_through();
    if empty {
        stop_cache_kernel_stack_strict(pool, &ca.home_id)?;
    }
    let backing = if ca.cache_members.len() == 1 {
        present_lvs[0].2.clone()
    } else {
        let mut int_maps = Vec::new();
        for (idx, _g, lv) in &present_lvs {
            let iname = cache_integrity_name(pool, &ca.home_id, *idx);
            let map = format!("/dev/mapper/{iname}");
            if !Path::new(&map).try_exists().unwrap_or(false) {
                super::checksums::open(lv, &iname)?;
            }
            int_maps.push(map);
        }
        let md_path = cache_md_path(pool, &ca.home_id);
        let want_uuid = ca
            .cache_array_uuid
            .as_deref()
            .ok_or_else(|| unavailable("missing cache_array_uuid for 2-SSD mirrored cache"))?;
        if !Path::new(&md_path).try_exists().unwrap_or(false) {
            verify_cache_md_members(want_uuid, &int_maps)?;
            let mut args = vec![
                "--assemble".into(),
                "--run".into(),
                format!("--uuid={want_uuid}"),
                md_path.clone(),
            ];
            args.extend(int_maps);
            let refs: Vec<&str> = args.iter().map(String::as_str).collect();
            super::linux::command("mdadm", &refs)?;
        }
        md_path
    };
    let (meta_dm, data_dm) = create_cache_linear_slices(
        pool,
        &ca.home_id,
        &backing,
        ca.meta_sectors,
        ca.data_offset_sectors,
        ca.data_sectors,
        empty,
    )?;
    let block_bytes = ca.block_size_sectors.saturating_mul(512);
    let table = build_dm_cache_table(
        ca.origin_sectors,
        &meta_dm,
        &data_dm,
        origin_dev,
        block_bytes,
        ca.mode,
        "smq",
        true,
    )?;
    super::linux::command("dmsetup", &["create", &dm_name, "--table", &table])?;
    verify_live_cache_table(pool, ca, origin_dev)?;
    Ok(present_lvs.len())
}

// Drains with `cleaner`, suspends, and verifies clean-handoff barrier + zero holders; leaves target suspended until `CleanHandoff` is durable.
pub(super) fn drain_and_suspend_cache(
    pool: &str,
    ca: &CacheAttachmentRecord,
    origin_dev: &str,
    mount_dir: &str,
    layout: &super::Layout,
    journal: &super::journal::Journal,
) -> Result<()> {
    if matches!(
        ca.ownership,
        CacheOwnership::CleanHandoff { .. } | CacheOwnership::Bypassed { .. }
    ) {
        return Ok(());
    }
    let dm_name = cache_dm_name(pool, &ca.home_id);
    // Always validate authority, lower-stack bindings, and live table even if target exists.
    reconstruct_cache_offline(pool, ca, origin_dev, layout, journal)?;
    verify_live_cache_table(pool, ca, origin_dev)?;
    // Propagate mount probe errors and prove mount_dir is unmounted before draining!
    if super::linux::mounted(mount_dir, &ca.origin_uuid, 5)? {
        let _ = super::linux::command("btrfs", &["filesystem", "sync", mount_dir]);
        super::linux::command("umount", &[mount_dir])?;
        require(
            !super::linux::mounted(mount_dir, &ca.origin_uuid, 5)?,
            &format!("cache mount {mount_dir} remained mounted after umount"),
        )?;
    }
    verify_dm_zero_holders(&dm_name)?;

    // If already suspended after an interrupted drain, check whether it already satisfies the clean barrier.
    let already_clean_suspended = if dm_target_is_suspended(&dm_name)? {
        let st_out = super::linux::command("dmsetup", &["status", &dm_name])?;
        parse_dm_cache_status(&st_out)
            .and_then(|st| st.verify_clean_handoff_barrier(ca.mode))
            .is_ok()
    } else {
        false
    };

    if !already_clean_suspended {
        let meta_dm = format!("/dev/mapper/{}", cache_meta_linear_name(pool, &ca.home_id));
        let data_dm = format!("/dev/mapper/{}", cache_data_linear_name(pool, &ca.home_id));
        let block_bytes = ca.block_size_sectors.saturating_mul(512);
        let cleaner_table = build_dm_cache_table(
            ca.origin_sectors,
            &meta_dm,
            &data_dm,
            origin_dev,
            block_bytes,
            ca.mode,
            "cleaner",
            true,
        )?;
        super::linux::command("dmsetup", &["reload", &dm_name, "--table", &cleaner_table])?;
        super::linux::command("dmsetup", &["resume", &dm_name])?;

        // Poll until nr_dirty == 0; abort on Fail mode or stall (NEVER drop dirty blocks!).
        let mut last_dirty = u64::MAX;
        let mut stalled_ticks: u32 = 0;
        loop {
            let st_out = super::linux::command("dmsetup", &["status", &dm_name])?;
            let DmCacheStatus::Active { nr_dirty, .. } = parse_dm_cache_status(&st_out)? else {
                return Err(unavailable(
                    "dm-cache entered Fail mode during cleaner drain (origin I/O error); refusing to drop dirty blocks",
                ));
            };
            if nr_dirty == 0 {
                break;
            }
            if nr_dirty < last_dirty {
                last_dirty = nr_dirty;
                stalled_ticks = 0;
            } else {
                stalled_ticks += 1;
                require(
                    stalled_ticks < 120,
                    &format!(
                        "dm-cache cleaner drain stalled at nr_dirty={nr_dirty} (possible origin fault); keeping cache attached"
                    ),
                )?;
            }
            std::thread::sleep(std::time::Duration::from_millis(250));
        }

        // Suspend the drained target (NEVER resume after this point!).
        super::linux::command("dmsetup", &["suspend", &dm_name])?;
    }

    // Post-suspend verification barrier:
    require(
        dm_target_is_suspended(&dm_name)?,
        &format!("dm-cache target {dm_name} is not suspended at CleanHandoff barrier"),
    )?;
    let post_out = super::linux::command("dmsetup", &["status", &dm_name])?;
    let post_status = parse_dm_cache_status(&post_out)?;
    post_status.verify_clean_handoff_barrier(ca.mode)?;
    verify_dm_zero_holders(&dm_name)?;
    verify_origin_healthy(origin_dev, ca.origin_sectors)?;
    Ok(())
}

/// Removes the suspended cache target (never `dmsetup resume`) and stops the stack; call only after `CleanHandoff`/`Bypassed` is durable.
pub fn stop_cache_after_handoff(
    pool: &str,
    ca: &CacheAttachmentRecord,
    origin_dev: &str,
) -> Result<()> {
    let dm_name = cache_dm_name(pool, &ca.home_id);
    let dm_path = format!("/dev/mapper/{dm_name}");
    let target_present = Path::new(&dm_path).try_exists().unwrap_or(false);
    let zero_holders = verify_dm_zero_holders(&dm_name).is_ok();
    require(
        zero_holders,
        &format!("cannot stop {dm_name}: upper holders still present"),
    )?;
    match &ca.ownership {
        CacheOwnership::CleanHandoff {
            attachment_generation,
            ..
        } => {
            let suspended_or_removed = !target_present || dm_target_is_suspended(&dm_name)?;
            let auth = authorize_cache_teardown(
                ca,
                &TeardownPath::CommittedWriteBackHandoff {
                    handoff_generation: *attachment_generation,
                    target_suspended_or_removed: suspended_or_removed,
                    zero_holders,
                },
            )?;
            require(
                auth.allow_kernel_stop && auth.resume_before_remove_forbidden,
                "Path B CleanHandoff teardown authorization failed",
            )?;
        }
        CacheOwnership::Bypassed { .. } => {
            // Stop any residual target first so target_removed is truthfully verified.
            if target_present {
                super::linux::command("dmsetup", &["remove", &dm_name])?;
            }
            // The parity set can be offline; mounting it checks it again.
            if Path::new(origin_dev).try_exists().unwrap_or(true) {
                verify_origin_healthy(origin_dev, ca.origin_sectors)?;
            }
        }
        _ => {
            return Err(invalid(
                "refusing to stop/remove cache kernel stack before durable CleanHandoff or Bypassed commit",
            ));
        }
    }
    stop_cache_kernel_stack_strict(pool, &ca.home_id)?;
    Ok(())
}

/// Guarded cache LV reclaim; call only after `ca` is removed from `committed_layout.cache_attachments`.
pub fn reclaim_cache_lvs_guarded(
    pool: &str,
    home_id: &str,
    lv_tag: &str,
    cache_members: &BTreeSet<String>,
    expected_uuids: &std::collections::BTreeMap<String, String>,
    committed_layout: &super::Layout,
) -> Result<()> {
    require(
        !committed_layout
            .cache_attachments
            .iter()
            .any(|c| c.home_id == home_id),
        "refusing to reclaim cache LVs while attachment is still committed in layout",
    )?;
    stop_cache_kernel_stack_strict(pool, home_id)?;
    let lv_name = cache_lv_name(home_id);
    let mut discovered = Vec::new();
    for m in &committed_layout.members {
        if !cache_members.contains(&m.records_guid) {
            continue;
        }
        let vg_name = super::provision::vg(pool, m);
        let out = match super::linux::lvm_on(
            m,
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
            Ok(o) => o,
            Err(e) if e.to_string().contains("Failed to find logical volume") => continue,
            Err(e) if !super::cache_ssd::answers(m) => {
                tracing::warn!(pool, home_id, %e, "cache left on an SSD that doesn't answer");
                continue;
            }
            Err(e) => return Err(e),
        };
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
    if discovered.is_empty() {
        return Ok(());
    }
    let req_tag = if lv_tag.is_empty() {
        None
    } else {
        Some(lv_tag)
    };
    let plan = super::guard::validate_lv_removal_batch(
        pool,
        &committed_layout.members,
        cache_members,
        &lv_name,
        req_tag,
        expected_uuids,
        &discovered,
        Some(committed_layout),
        None,
    )?;
    for (idx, item) in plan.iter().enumerate() {
        let m = committed_layout
            .members
            .iter()
            .find(|m| m.records_guid == item.disk_guid)
            .ok_or_else(|| invalid("missing member for guarded Cache LV reclaim"))?;
        let target = format!("{}/{}", item.vg_name, item.lv_name);
        if let Err(e) = super::linux::mutate_pv(m, "lvremove", &["-y", &target]) {
            if super::cache_ssd::answers(m) {
                return Err(e);
            }
            tracing::warn!(pool, home_id, %e, "cache left on an SSD that doesn't answer");
        }
        if idx == 0 && plan.len() > 1 {
            super::failpoint("cache-detach-between-lvremoves")?;
        }
    }
    Ok(())
}

pub(super) const MOUNT_WITHDRAWAL_FAILED_PREFIX: &str = "MOUNT_WITHDRAWAL_FAILED:";

const WITHDRAWAL: &str = "smart-mount-withdrawal-failed";

pub(super) fn withdrawal_error(err: impl std::fmt::Display) -> crate::operation::Refusal {
    crate::operation::Refusal(WITHDRAWAL, err.to_string())
}

pub(super) fn is_mount_withdrawal_error(err: &crate::operation::Refusal) -> bool {
    err.0 == WITHDRAWAL
}

/// Verified outcome of enforcing read-only or withdrawing an existing writable mount.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MountWithdrawalOutcome {
    /// Mount is verified read-only (`ro`).
    ReadOnly,
    /// Mount could not be remounted `ro`, was unmounted, AND absence was positively verified in `/proc/self/mountinfo`.
    Withdrawn,
    /// Mount could not be verified `ro` and could not be proven absent (busy writer, failed `umount`, or unreadable mount probe).
    StillWritableOrUnknown(String),
}

pub fn mountpoint_present_in_mountinfo(mountinfo: &str, mount_dir: &str) -> bool {
    let target = mount_dir.trim_end_matches('/');
    mountinfo.lines().any(|line| {
        let mut fields = line.split(' ');
        let Some(mp) = fields.nth(4) else {
            return false;
        };
        let unescaped = mp
            .replace("\\040", " ")
            .replace("\\011", "\t")
            .replace("\\012", "\n")
            .replace("\\134", "\\");
        unescaped.trim_end_matches('/') == target
    })
}

/// Pure classifier for enforcing `ro` or proving mount withdrawal:
/// - Never exits before attempting withdrawal on an initial `OPTIONS` probe error.
/// - Never treats a post-`umount` probe error as mount absence (`mountinfo_after = None` -> `StillWritableOrUnknown`).
pub fn classify_mount_withdrawal(
    initial_options: Option<&str>,
    remount_ro_ok: bool,
    options_after_remount: Option<&str>,
    umount_ok: bool,
    mountinfo_after_umount: Option<&str>,
    mount_dir: &str,
) -> MountWithdrawalOutcome {
    let has_ro = |opts: Option<&str>| opts.is_some_and(|o| o.trim().split(',').any(|k| k == "ro"));
    if has_ro(initial_options) {
        return MountWithdrawalOutcome::ReadOnly;
    }
    if remount_ro_ok && has_ro(options_after_remount) {
        return MountWithdrawalOutcome::ReadOnly;
    }
    if !umount_ok {
        return MountWithdrawalOutcome::StillWritableOrUnknown(format!(
            "{MOUNT_WITHDRAWAL_FAILED_PREFIX} failed to remount {mount_dir} ro and umount failed (mount remains live/busy)"
        ));
    }
    match mountinfo_after_umount {
        Some(mi) if !mountpoint_present_in_mountinfo(mi, mount_dir) => {
            MountWithdrawalOutcome::Withdrawn
        }
        Some(_) => MountWithdrawalOutcome::StillWritableOrUnknown(format!(
            "{MOUNT_WITHDRAWAL_FAILED_PREFIX} {mount_dir} still present in /proc/self/mountinfo after umount"
        )),
        None => MountWithdrawalOutcome::StillWritableOrUnknown(format!(
            "{MOUNT_WITHDRAWAL_FAILED_PREFIX} could not read /proc/self/mountinfo to verify withdrawal of {mount_dir}"
        )),
    }
}

/// Closes the folders of the home mounted here, and those of the whole pool if
/// it can't be told which home that is.
fn close_folders_at(pool: &str, mount_dir: &str) {
    let args = ["-rn", "-o", "UUID", "--mountpoint", mount_dir];
    let mounted = super::linux::command("findmnt", &args)
        .ok()
        .and_then(|out| Some(out.lines().next()?.trim().to_owned()))
        .filter(|area| super::records::guid(area));
    let home = mounted.or_else(|| {
        // A mount that just went away has no answer.
        let layout = super::store::get_cached_layout_snapshot(pool)?.layout;
        let here = |home: &&str| {
            super::writers::home_mount_path(pool, &layout, home).is_ok_and(|p| p == mount_dir)
        };
        layout.homes().find(here).map(str::to_owned)
    });
    let closed = match home {
        // One without a readable export record is still found by its share.
        Some(area) => super::readiness::withdraw_home(pool, &area)
            .or_else(|e| super::readiness::stop_area_folders(pool, &area).and(Err(e))),
        None => {
            tracing::warn!(pool, mount_dir, "closing every folder of the pool");
            super::readiness::stop_pool(pool)
        }
    };
    if let Err(e) = closed {
        tracing::warn!(pool, mount_dir, %e, "folders not closed");
    }
}

/// Withdraw an existing mount at `mount_dir` if present, proving absence via `/proc/self/mountinfo`.
/// Fails closed with `MOUNT_WITHDRAWAL_FAILED:` if `/proc/self/mountinfo` is unreadable or `umount` fails.
pub(super) fn withdraw_mount_if_present(pool: &str, mount_dir: &str) -> Result<()> {
    let mi = std::fs::read_to_string("/proc/self/mountinfo").map_err(|e| {
        withdrawal_error(format!(
            "{MOUNT_WITHDRAWAL_FAILED_PREFIX} cannot read /proc/self/mountinfo for {mount_dir}: {e}"
        ))
    })?;
    if !mountpoint_present_in_mountinfo(&mi, mount_dir) {
        return Ok(());
    }
    close_folders_at(pool, mount_dir);
    let umount_ok = super::linux::command("umount", &[mount_dir]).is_ok();
    let mi_after = std::fs::read_to_string("/proc/self/mountinfo").ok();
    match classify_mount_withdrawal(None, false, None, umount_ok, mi_after.as_deref(), mount_dir) {
        MountWithdrawalOutcome::Withdrawn => Ok(()),
        MountWithdrawalOutcome::StillWritableOrUnknown(msg) => Err(withdrawal_error(msg)),
        MountWithdrawalOutcome::ReadOnly => Ok(()),
    }
}

// Enforces `ro` or withdraws via `umount` and verifies absence in `/proc/self/mountinfo`; returns `MOUNT_WITHDRAWAL_FAILED:` if unknown.
fn enforce_mount_readonly_or_withdraw(pool: &str, mount_dir: &str) -> Result<()> {
    let initial_opts = super::linux::command(
        "findmnt",
        &["-rn", "-o", "OPTIONS", "--mountpoint", mount_dir],
    )
    .ok();
    if initial_opts
        .as_deref()
        .is_some_and(|o| o.trim().split(',').any(|k| k == "ro"))
    {
        return Ok(());
    }
    let remount_ok = super::linux::command("mount", &["-o", "remount,ro", mount_dir]).is_ok();
    let opts_after = if remount_ok {
        super::linux::command(
            "findmnt",
            &["-rn", "-o", "OPTIONS", "--mountpoint", mount_dir],
        )
        .ok()
    } else {
        None
    };
    if remount_ok
        && opts_after
            .as_deref()
            .is_some_and(|o| o.trim().split(',').any(|k| k == "ro"))
    {
        return Ok(());
    }
    // Remount failed or probe did not confirm ro: stop its writers & withdraw mount completely!
    close_folders_at(pool, mount_dir);
    let umount_ok = super::linux::command("umount", &[mount_dir]).is_ok();
    let mi_after = std::fs::read_to_string("/proc/self/mountinfo").ok();
    match classify_mount_withdrawal(
        initial_opts.as_deref(),
        remount_ok,
        opts_after.as_deref(),
        umount_ok,
        mi_after.as_deref(),
        mount_dir,
    ) {
        MountWithdrawalOutcome::ReadOnly => Ok(()),
        MountWithdrawalOutcome::Withdrawn => Err(unavailable(format!(
            "failed to remount {mount_dir} read-only; verified mount withdrawn"
        ))),
        MountWithdrawalOutcome::StillWritableOrUnknown(msg) => Err(withdrawal_error(msg)),
    }
}

/// Mount bare origin after durable CleanHandoff or Bypassed commit, enforcing `read_only`
/// even when the bare origin is already mounted, and verifying actual source + mount mode!
pub fn mount_bare_origin(
    pool: &str,
    origin_dev: &str,
    origin_sectors: u64,
    mount_dir: &str,
    read_only: bool,
) -> Result<()> {
    verify_origin_healthy(origin_dev, origin_sectors)?;
    if verify_mount_source(mount_dir, origin_dev).unwrap_or(false) {
        if read_only {
            enforce_mount_readonly_or_withdraw(pool, mount_dir)?;
        }
        return Ok(());
    }
    super::activation::mount_point(mount_dir)?;
    if let Err(e) = mount_home(origin_dev, mount_dir, read_only) {
        require(read_only, &e.1)?;
        let opts = "ro,rescue=nologreplay,nodev,nosuid,noexec";
        super::linux::command("mount", &["-t", "btrfs", "-o", opts, origin_dev, mount_dir])?;
    }
    require(
        verify_mount_source(mount_dir, origin_dev)?,
        &format!("bare origin mount verification failed for {mount_dir}"),
    )?;
    if read_only {
        enforce_mount_readonly_or_withdraw(pool, mount_dir)?;
    }
    Ok(())
}

/// Takes a cache off that could not be emptied because it doesn't work any
/// more. If it may hold saves that the disks lack, `refusal` is returned, or
/// without one, those saves are given up.
pub(super) fn take_off_failed(
    pool: &str,
    ca: &CacheAttachmentRecord,
    origin_dev: &str,
    mount_dir: &str,
    layout: &super::Layout,
    journal: &super::journal::Journal,
    refusal: Option<super::super::super::operation::Refusal>,
) -> Result<()> {
    let only_copies =
        matches!(ca.ownership, CacheOwnership::Attached { .. }) && ca.exclusively_write_through();
    if !only_copies && let Some(refusal) = refusal {
        return Err(refusal);
    }
    tracing::warn!(pool, home = %ca.home_id, only_copies, "SSD cache taken off without being emptied");
    super::writers::cohort::fence_home(pool, &ca.origin_uuid);
    withdraw_mount_if_present(pool, mount_dir)?;
    stop_cache_kernel_stack_strict(pool, &ca.home_id)?;
    verify_origin_healthy(origin_dev, ca.origin_sectors)?;
    if !only_copies {
        opens_alone(ca, origin_dev, mount_dir, layout)?;
        super::damage::suspect(journal, pool, &ca.origin_uuid)?;
        super::damage::report_unproven(journal, pool, &ca.origin_uuid)?;
    }
    super::damage::blame_cache(journal, pool, &ca.origin_uuid)
}

/// Whether a cache can't give its files back any more. Anything unclear, and
/// every error of the other disks, counts as no.
pub(super) fn beyond_reach(pool: &str, ca: &CacheAttachmentRecord, layout: &super::Layout) -> bool {
    ca.cache_members.iter().all(|id| {
        let member = layout.members.iter().find(|m| m.records_guid == *id);
        member.map_or_else(
            || layout.retired.iter().any(|m| m.records_guid == *id),
            |m| unreadable(pool, ca, m),
        )
    })
}

/// A cache is no use without its metadata.
fn unreadable(pool: &str, ca: &CacheAttachmentRecord, m: &super::Member) -> bool {
    let (vg, lv) = (super::provision::vg(pool, m), cache_lv_name(&ca.home_id));
    // The journal of a mirrored cache comes before that.
    let start = (ca.meta_offset_sectors + ca.meta_sectors) * 512 + (16 << 20);
    super::cache_ssd::unreadable(format!("/dev/{vg}/{lv}"), start)
}

/// Whether the disks of this home reported errors, or saving to it failed.
fn suspect(
    pool: &str,
    ca: &CacheAttachmentRecord,
    layout: &super::Layout,
    journal: &super::journal::Journal,
) -> bool {
    super::damage::recorded(journal, pool).is_ok_and(|homes| {
        homes
            .iter()
            .any(|h| layout.caches(h).any(|c| c.home_id == ca.home_id))
    })
}

/// Whether what only this cache has can be given up now. An SSD that takes no
/// records any more is disconnected first.
pub(super) fn can_be_given_up(
    pool: &str,
    ca: &CacheAttachmentRecord,
    layout: &super::Layout,
) -> bool {
    beyond_reach(pool, ca, layout)
        && !layout
            .members
            .iter()
            .filter(|m| ca.cache_members.contains(&m.records_guid))
            .any(super::cache_ssd::refuses)
}

pub(super) fn may_hold_files() -> super::super::super::operation::Refusal {
    invalid(
        "The SSD cache can still hold the newest files, so nothing was removed. If the SSD works, a hard disk of this folder keeps it from being emptied. Look at the disks of this pool first.",
    )
}

/// The folders that lose their newest files when this pool goes on without its
/// left out disks, and what the other disks say about them.
pub(super) fn lost_caches(pool: &str, layout: &super::Layout) -> Vec<serde_json::Value> {
    let gone = |id: &String| !layout.members.iter().any(|m| m.records_guid == *id);
    layout
        .cache_attachments
        .iter()
        .filter(|ca| !ca.exclusively_write_through() && ca.cache_members.iter().all(gone))
        .map(|ca| {
            let folders: Vec<_> = layout
                .folders
                .iter()
                .filter(|f| f.area == ca.origin_uuid && f.retained_until.is_none())
                .map(|f| &f.name)
                .collect();
            let alone = match resolve_cache_origin(pool, &ca.home_id, layout) {
                Ok((origin, _, dir)) if Path::new(&origin).exists() && !loaded(pool, ca) => {
                    match damaged_alone(pool, ca, &origin, &dir, layout) {
                        Ok(false) => "opens",
                        Ok(true) => "damaged",
                        Err(_) => "closed",
                    }
                }
                _ => "unknown",
            };
            serde_json::json!({"folders": folders, "alone": alone})
        })
        .collect()
}

/// The disks can lack any block that only the cache had, even those that
/// everything else is found by.
fn opens_alone(
    ca: &CacheAttachmentRecord,
    origin_dev: &str,
    mount_dir: &str,
    layout: &super::Layout,
) -> Result<Vec<String>> {
    static ONE: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let dir = format!("{mount_dir}-alone");
    super::activation::mount_point(&dir)?;
    let opts = "ro,rescue=nologreplay,nodev,nosuid,noexec";
    let opened = super::linux::command("mount", &["-t", "btrfs", "-o", opts, origin_dev, &dir])
        .and_then(|_| {
            let parts = crate::storage::mirror::mounted_devices(&ca.origin_uuid);
            let found = layout
                .folders
                .iter()
                .filter(|f| f.area == ca.origin_uuid && f.retained_until.is_none())
                .try_for_each(|f| {
                    std::fs::read_dir(format!("{dir}/f{}", f.id))?.try_for_each(|e| e.map(drop))
                })
                .map_err(unavailable);
            super::linux::command("umount", &[&dir])?;
            found?;
            Ok(parts.iter().map(|name| format!("/dev/{name}")).collect())
        });
    super::activation::remove_mount_point(Path::new(&dir));
    opened.map_err(|e| {
        tracing::warn!(home = %ca.home_id, %e, "home not readable without its cache");
        closed_alone(ca, layout)
    })
}

fn closed_alone(
    ca: &CacheAttachmentRecord,
    layout: &super::Layout,
) -> super::super::super::operation::Refusal {
    let connected = layout
        .members
        .iter()
        .any(|m| ca.cache_members.contains(&m.records_guid));
    invalid(if connected {
        "The other disks can't be opened without the SSD cache, so nothing was changed. Connect the SSD again, or restore the files from a backup into a new folder."
    } else {
        "The other disks can't be opened without the SSD cache, so nothing was changed. Restore the files from a backup into a new folder."
    })
}

/// Nothing else can open the disks of a home as long as its cache is loaded.
fn loaded(pool: &str, ca: &CacheAttachmentRecord) -> bool {
    Path::new("/dev/mapper")
        .join(cache_dm_name(pool, &ca.home_id))
        .exists()
}

/// Reads all that the disks hold about their files, as far as that takes no
/// longer than a person waits, and changes nothing. Says whether some of it is
/// damaged.
pub(super) fn damaged_alone(
    pool: &str,
    ca: &CacheAttachmentRecord,
    origin_dev: &str,
    mount_dir: &str,
    layout: &super::Layout,
) -> Result<bool> {
    require(
        !loaded(pool, ca),
        "The server still uses the SSD cache of this folder, so the other disks couldn't be checked and nothing was changed. Restart the server, then try again.",
    )?;
    let parts = opens_alone(ca, origin_dev, mount_dir, layout)?;
    // Only these: btrfs would look at every disk of the server.
    let read = std::process::Command::new("timeout")
        .args(["20", "btrfs", "inspect-internal", "dump-tree", "--noscan"])
        .args(parts)
        .env("LC_ALL", "C")
        .stdout(std::process::Stdio::null())
        .output()
        .map_err(unavailable)?;
    let late = read.status.code() == Some(124);
    Ok(!read.stderr.trim_ascii().is_empty() || !read.status.success() && !late)
}

/// Opens a home for reading while an SSD of its write-through cache is missing.
pub(super) fn read_without_cache(
    pool: &str,
    ca: &CacheAttachmentRecord,
    origin_dev: &str,
    mount_dir: &str,
) -> Result<CacheAssembleOutcome> {
    require(
        ca.exclusively_write_through(),
        "only the cache may hold the latest saves",
    )?;
    let dm_path = format!("/dev/mapper/{}", cache_dm_name(pool, &ca.home_id));
    if verify_mount_source(mount_dir, &dm_path).unwrap_or(false) {
        withdraw_mount_if_present(pool, mount_dir).map_err(|e| unavailable(e.1))?;
    }
    stop_cache_kernel_stack_strict(pool, &ca.home_id)?;
    verify_origin_healthy(origin_dev, ca.origin_sectors)?;
    if !verify_mount_source(mount_dir, origin_dev).unwrap_or(false) {
        // An SSD that comes back has to find the disks unchanged.
        super::activation::mount_point(mount_dir)?;
        let opts = "ro,rescue=nologreplay,nodev,nosuid,noexec";
        super::linux::command("mount", &["-t", "btrfs", "-o", opts, origin_dev, mount_dir])?;
    }
    enforce_mount_readonly_or_withdraw(pool, mount_dir)?;
    Ok(CacheAssembleOutcome::RolledForwardOrigin)
}

/// Whether a home goes on without its cache: the kernel stopped using it, or
/// saves through it failed, so that its copies may be older than the disks.
/// Only a cache that never held anything but copies can be dropped like that.
pub(super) fn has_to_go(
    pool: &str,
    ca: &CacheAttachmentRecord,
    layout: &super::Layout,
    journal: &super::journal::Journal,
) -> bool {
    let live = Path::new("/dev/mapper")
        .join(cache_dm_name(pool, &ca.home_id))
        .exists();
    live && matches!(ca.ownership, CacheOwnership::Attached { .. })
        && ca.exclusively_write_through()
        && (gave_up(pool, ca) || suspect(pool, ca, layout, journal))
}

/// Boot / restart assembly of a cached home following `reconcile_cache_on_boot`.
/// Carries `read_only` (e.g. rescue or degraded parity origin) into the mount.
/// Returns `NeedsWriteThroughBypass` so `activation.rs` can durably commit `Bypassed` BEFORE bare mount!
pub(super) fn assemble_cache_home(
    pool: &str,
    ca: &CacheAttachmentRecord,
    origin_dev: &str,
    mount_dir: &str,
    layout: &super::Layout,
    journal: &super::journal::Journal,
    read_only: bool,
) -> Result<CacheAssembleOutcome> {
    let dm_name = cache_dm_name(pool, &ca.home_id);
    let dm_path = format!("/dev/mapper/{dm_name}");
    let lv_name = cache_lv_name(&ca.home_id);
    let mut present_count = 0usize;
    for g in &ca.cache_members {
        if let Some(m) = layout.members.iter().find(|m| &m.records_guid == g) {
            let p = format!("/dev/{}/{lv_name}", super::provision::vg(pool, m));
            if Path::new(&p).try_exists().unwrap_or(false) {
                present_count += 1;
            }
        }
    }
    // Btrfs counts failed writes only as long as it is mounted.
    if ca.exclusively_write_through()
        && matches!(ca.ownership, CacheOwnership::Attached { .. })
        && !verify_mount_source(mount_dir, &dm_path).unwrap_or(false)
    {
        stop_cache_kernel_stack_strict(pool, &ca.home_id)?;
    }
    let live_target = Path::new(&dm_path).try_exists().unwrap_or(false);
    let mut action = reconcile_cache_on_boot(ca, present_count, live_target, false);
    if action == CacheBootAction::ReconstructThroughCache {
        let failed = if live_target {
            has_to_go(pool, ca, layout, journal)
        } else if ca.exclusively_write_through() {
            reconstruct_cache_offline(pool, ca, origin_dev, layout, journal)
                .inspect_err(
                    |e| tracing::warn!(pool, home = %ca.home_id, %e, "SSD cache not usable"),
                )
                .is_err()
                || has_to_go(pool, ca, layout, journal)
        } else {
            false
        };
        if failed {
            action = CacheBootAction::EligibleForWriteThroughBypass;
        }
    }
    match action {
        CacheBootAction::FenceAndPreserve { reason } => Err(unavailable(reason)),
        CacheBootAction::RollForwardOrigin { .. } => {
            stop_cache_after_handoff(pool, ca, origin_dev)?;
            mount_bare_origin(pool, origin_dev, ca.origin_sectors, mount_dir, read_only)?;
            Ok(CacheAssembleOutcome::RolledForwardOrigin)
        }
        CacheBootAction::EligibleForWriteThroughBypass => {
            if live_target {
                super::writers::cohort::fence_home(pool, &ca.origin_uuid);
                // Once it is unmounted, no save is on its way to the SSD.
                if verify_mount_source(mount_dir, &dm_path).unwrap_or(false) {
                    withdraw_mount_if_present(pool, mount_dir).map_err(|e| unavailable(e.1))?;
                }
            }
            stop_cache_kernel_stack_strict(pool, &ca.home_id)?;
            verify_origin_healthy(origin_dev, ca.origin_sectors)?;
            Ok(CacheAssembleOutcome::NeedsWriteThroughBypass)
        }
        CacheBootAction::ReconstructThroughCache => {
            // Always validate lower-stack (LV UUIDs, authority, md UUID) before reusing or mounting.
            let verified_present =
                reconstruct_cache_offline(pool, ca, origin_dev, layout, journal)?;
            if live_target
                && verify_mount_source(mount_dir, &dm_path).unwrap_or(false)
                && verify_live_cache_table(pool, ca, origin_dev).is_ok()
            {
                let st_out = super::linux::command("dmsetup", &["status", "--noflush", &dm_name])?;
                let st = parse_dm_cache_status(&st_out)?;
                st.verify_active_mode(ca.mode)?;
                // Enforce read_only even when reusing an existing mount; fail closed if withdrawal cannot be proved.
                if read_only {
                    enforce_mount_readonly_or_withdraw(pool, mount_dir)?;
                } else if super::activation::option(mount_dir, "ro")? {
                    // The last stop of the service closed it to writes.
                    super::linux::command("mount", &["-o", "remount,rw", mount_dir])?;
                    require(
                        super::activation::option(mount_dir, "rw")?,
                        "cached home not opened for writing",
                    )?;
                }
                hold_write_back(pool, &ca.home_id, false)?;
                return Ok(CacheAssembleOutcome::Attached {
                    degraded: verified_present < ca.cache_members.len(),
                });
            }
            // Never mount over a stale bare-origin mount.
            if verify_mount_source(mount_dir, origin_dev).unwrap_or(false) {
                super::linux::command("umount", &[mount_dir])?;
            }
            mount_cache_home(pool, ca, origin_dev, mount_dir, read_only)?;
            hold_write_back(pool, &ca.home_id, false)?;
            Ok(CacheAssembleOutcome::Attached {
                degraded: verified_present < ca.cache_members.len(),
            })
        }
    }
}

pub(super) fn probe_cache_status(
    pool: &str,
    ca: &CacheAttachmentRecord,
    mount_dir: &str,
    layout: &super::Layout,
    journal: &super::journal::Journal,
) -> CacheRuntimeStatus {
    let members = &layout.members;
    let dm_name = cache_dm_name(pool, &ca.home_id);
    let dm_path = format!("/dev/mapper/{dm_name}");
    let live_target = Path::new(&dm_path).try_exists().unwrap_or(false);
    let mounted_rw = super::linux::mounted_rw(mount_dir, &ca.origin_uuid).unwrap_or(false);
    let mounted_any =
        mounted_rw || super::linux::mounted(mount_dir, &ca.origin_uuid, 5).unwrap_or(false);
    let mounted_via_cache =
        live_target && verify_mount_source(mount_dir, &dm_path).unwrap_or(false);
    let lv_name = cache_lv_name(&ca.home_id);
    let (present, gone): (Vec<&String>, Vec<&String>) = ca.cache_members.iter().partition(|g| {
        members
            .iter()
            .find(|m| &m.records_guid == *g)
            .is_some_and(|m| {
                // The volume of a disk that was pulled can stay behind.
                super::absence::attached(m)
                    && Path::new(&format!("/dev/{}/{lv_name}", super::provision::vg(pool, m)))
                        .try_exists()
                        .unwrap_or(false)
            })
    });
    // Fail CLOSED on probe/parse errors when a live target exists!
    let (nr_dirty, fail_mode) = if live_target {
        match super::linux::command("dmsetup", &["status", "--noflush", &dm_name])
            .and_then(|s| parse_dm_cache_status(&s))
        {
            Ok(DmCacheStatus::Active {
                nr_dirty,
                needs_check,
                ..
            }) => (Some(nr_dirty), needs_check),
            Ok(DmCacheStatus::Fail { .. }) | Err(_) => (None, true),
        }
    } else {
        (None, false)
    };
    let is_bypassed_record = matches!(ca.ownership, CacheOwnership::Bypassed { .. });
    let is_handoff_record = matches!(ca.ownership, CacheOwnership::CleanHandoff { .. });
    let bypassed = is_bypassed_record && !live_target && mounted_any;
    // Never report a bare-mounted WB origin without a live target as unfenced!
    let illegal_bare_wb = !live_target
        && !is_bypassed_record
        && !is_handoff_record
        && ca.mode == CacheMode::WriteBack;
    // Once the last SSD of a mirrored cache refused a write, all others fail too.
    let refused = std::fs::canonicalize(cache_md_path(pool, &ca.home_id))
        .ok()
        .and_then(|md| Some(Path::new("/sys/block").join(md.file_name()?)))
        .and_then(|md| std::fs::read_to_string(md.join("md/array_state")).ok())
        .is_some_and(|state| state.trim() == "broken");
    // The kernel can take long to notice that no SSD of a cache works.
    let failed = ca.mode == CacheMode::WriteBack
        && matches!(ca.ownership, CacheOwnership::Attached { .. })
        && (fail_mode
            || refused
            || (!mounted_any || suspect(pool, ca, layout, journal))
                && ca.cache_members.iter().all(|id| {
                    let member = members.iter().find(|m| m.records_guid == *id);
                    member.is_none_or(|m| {
                        !super::absence::attached(m)
                            || super::cache_ssd::failing(m)
                            || unreadable(pool, ca, m)
                    })
                }));
    let fenced = !mounted_any
        || fail_mode
        || failed
        || has_to_go(pool, ca, layout, journal)
        || illegal_bare_wb
        || (live_target && mounted_any && !mounted_via_cache);
    let broken = broken_cache_ssd(pool, ca);
    let degraded = !bypassed && (!gone.is_empty() || fail_mode || broken.is_some());
    let ownership = match &ca.ownership {
        CacheOwnership::Attached { .. } => "attached",
        CacheOwnership::Draining { .. } => "draining",
        CacheOwnership::CleanHandoff { .. } => "cleanHandoff",
        CacheOwnership::Bypassed { .. } => "bypassed",
    }
    .to_owned();
    let attached = matches!(
        ca.ownership,
        CacheOwnership::Attached { .. } | CacheOwnership::Draining { .. }
    );
    let all = ca.cache_members.iter().collect();
    let blamed = match (gone.is_empty(), failed) {
        (false, _) => &gone,
        (_, true) => &all,
        _ => &present,
    };
    let ssds = layout.disk_names(blamed.iter().map(|g| g.as_str()));
    let folders = layout.folder_names(&ca.origin_uuid);
    let (warning, next_action) = if fenced {
        (
            Some(if ca.exclusively_write_through() {
                let users = super::readiness::users_of_home(pool, layout, &ca.origin_uuid)
                    .unwrap_or_default();
                let users = users.into_iter().collect::<Vec<_>>().join(", ");
                let until = if users.is_empty() {
                    String::new()
                } else {
                    format!(" That waits until these close their files there: {users}.")
                };
                format!(
                    "The SSD cache of {folders} doesn't work ({ssds}). All files are complete on the other disks, and the server opens it again without the SSD.{until}"
                )
            } else if ca
                .cache_members
                .iter()
                .all(|id| layout.retired.iter().any(|m| m.records_guid == *id))
            {
                format!(
                    "{folders} is closed, because this pool goes on without the SSD of its cache. The newest files were only there. To open it without them, press “Continue without it” here."
                )
            } else if !failed && present.len() == 1 && gone.len() == 1 {
                let missing = layout.disk_names(gone.iter().map(|g| g.as_str()));
                let next = if layout.local.cache_waiting.get(&ca.home_id) != Some(&true) {
                    "The newest files may be only on that one. Connect it again, and don't erase any of the two."
                } else if super::readiness::program_holds(pool, layout, &ca.origin_uuid) {
                    "The other one has all files. A program on the server still has a file open here. The server goes on with the other one once the file is closed."
                } else {
                    "The other one has all files, and the server goes on with it by itself in a few minutes."
                };
                format!(
                    "{folders} is closed, because one of the two SSDs of its cache is missing ({missing}). {next}"
                )
            } else if !failed && gone.is_empty() {
                format!(
                    "{folders} is closed. The newest files may be only on the SSD of its cache ({ssds}). Keep it connected, and don't erase it."
                )
            } else {
                let keep = if gone.is_empty() {
                    "Keep it connected"
                } else {
                    "Connect it again"
                };
                format!(
                    "{folders} is closed, because its SSD cache doesn't work ({ssds}). The newest files may be only on the SSD. {keep}, and don't erase it."
                )
            }),
            Some(
                if attached && !ca.exclusively_write_through() && can_be_given_up(pool, ca, layout)
                {
                    "discard-cache".into()
                } else {
                    "fence-inspect".into()
                },
            ),
        )
    } else if bypassed {
        (
            Some(format!(
                "{folders} works without the SSD cache. To use the cache again, detach it and add it again."
            )),
            Some("detach-cache".into()),
        )
    } else if let Some(broken) = broken {
        let ssd = layout.disk_names([broken].into_iter());
        let open = super::writers::cohort::Cohort::lookup_home(pool, &ca.origin_uuid)
            .is_some_and(|c| c.admitting());
        let now = if open {
            "The folder goes on with the other one, and its files are complete."
        } else {
            "The files are complete and can be opened, but nothing can be saved there for now."
        };
        let pulled = members.iter().chain(&layout.retired);
        let why = if pulled
            .filter(|m| m.records_guid == broken)
            .any(super::absence::attached)
        {
            "failed or was disconnected, so it isn't used any more"
        } else {
            "was disconnected"
        };
        (
            Some(format!(
                "One of the two SSDs of the cache of {folders} {why} ({ssd}). {now} To use two SSDs again, turn the cache off and on again."
            )),
            Some("drain-or-replace".into()),
        )
    } else if degraded {
        (
            Some(format!(
                "One of the two SSDs of the cache of {folders} is missing ({ssds}). Connect it again, replace it, or turn the cache off."
            )),
            Some("drain-or-replace".into()),
        )
    } else {
        (None, None)
    };
    CacheRuntimeStatus {
        home_id: ca.home_id.clone(),
        mode: ca.mode,
        ownership,
        mounted: mounted_any && !illegal_bare_wb,
        writable: mounted_rw && !fenced,
        degraded,
        bypassed,
        fenced,
        failed,
        one_left: broken.is_some(),
        read_error_ssds: (mounted_via_cache
            && !fenced
            && ca.mode == CacheMode::WriteBack
            && ca.cache_members.len() == 2
            && super::writers::recent::failed_reads(&ca.origin_uuid).unwrap_or(false))
        .then(|| layout.disk_names(ca.cache_members.iter().map(String::as_str))),
        nr_dirty,
        warning,
        next_action,
    }
}

/// Stops the arrays and closes the mappings of an unmounted Fast mirror.
pub fn close_fast_mirror(pool: &str, home_id: &str) -> Result<()> {
    let stop = |md: String| {
        if Path::new(&md).try_exists().map_err(unavailable)? {
            super::linux::command("mdadm", &["--stop", &md])?;
        }
        Ok(())
    };
    stop(fast_mirror_md_path(pool, home_id))?;
    for side in ["ssd", "hdd"] {
        super::guard::verified_dm_close(
            &fast_mirror_integrity_name(pool, home_id, side),
            None,
            None,
        )?;
        stop(fast_mirror_side_md_path(pool, home_id, &side[..1]))?;
    }
    require(
        fast_mirror_closed(pool, home_id),
        "Fast mirror devices remain open",
    )
}

pub fn fast_mirror_closed(pool: &str, home_id: &str) -> bool {
    ["ssd", "hdd"].iter().all(|side| {
        let mapping = fast_mirror_integrity_name(pool, home_id, side);
        !Path::new(&format!("/dev/mapper/{mapping}")).exists()
            && !Path::new(&fast_mirror_side_md_path(pool, home_id, &side[..1])).exists()
    }) && !Path::new(&fast_mirror_md_path(pool, home_id)).exists()
}

pub fn cache_closed(pool: &str, home_id: &str) -> bool {
    [
        cache_dm_name(pool, home_id),
        cache_data_linear_name(pool, home_id),
        cache_meta_linear_name(pool, home_id),
        cache_integrity_name(pool, home_id, 0),
        cache_integrity_name(pool, home_id, 1),
    ]
    .iter()
    .all(|name| !Path::new(&format!("/dev/mapper/{name}")).exists())
        && !Path::new(&cache_md_path(pool, home_id)).exists()
}

/// Guard-backed teardown of an aborted (pre-Decide) FastMirrorCreateJob:
/// unmounts, stops md RAID1, closes integrity mappings, stops side RAID0s, and removes
/// ONLY job-tagged LVs validated through `guard::validate_lv_removal_batch` + `mutate_pv`.
pub fn teardown_aborted_fast_mirror(
    pool: &str,
    job: &FastMirrorCreateJob,
    committed_layout: &super::Layout,
) -> Result<Vec<String>> {
    require(
        !job.decided,
        "refusing to tear down an already-decided FastMirrorCreateJob",
    )?;
    let mount_dir = fast_mirror_mount_path(pool, &job.home_id);
    require(
        !job.published(committed_layout)
            && !committed_layout.fast_mirrors.iter().any(|fm| {
                fast_mirror_md_path(pool, &fm.home_id) == fast_mirror_md_path(pool, &job.home_id)
            }),
        "Fast mirror is in use",
    )?;
    super::guard::verified_unmount_opt(&mount_dir, job.fs_uuid.as_deref(), None)?;
    close_fast_mirror(pool, &job.home_id)?;
    let lv_name = fast_mirror_lv_name(&job.home_id);
    let allowed: BTreeSet<String> = job
        .ssd_side
        .iter()
        .chain(job.hdd_side.iter())
        .cloned()
        .collect();
    let mut absent = Vec::new();
    let mut discovered = Vec::new();
    for m in &committed_layout.members {
        if !allowed.contains(&m.records_guid) {
            continue;
        }
        if job.phase == FastMirrorCreatePhase::Cancelling && super::backend::disconnected(m) {
            absent.push(m.records_guid.clone());
            continue;
        }
        super::provision::report(pool, m)?;
        let vg_name = super::provision::vg(pool, m);
        let out = super::linux::lvm_on(
            m,
            "lvs",
            &[
                "--noheadings",
                "--separator",
                "|",
                "-o",
                "vg_name,lv_name,lv_uuid,lv_tags",
                &vg_name,
            ],
        )?;
        for line in out.lines() {
            let fields: Vec<_> = line.split('|').map(str::trim).collect();
            require(
                fields.len() == 4 && fields[0] == vg_name,
                "invalid Fast mirror volume list",
            )?;
            if fields[1] == lv_name {
                discovered.push(super::guard::DiscoveredLv {
                    vg_name: vg_name.clone(),
                    lv_name: lv_name.clone(),
                    lv_uuid: fields[2].to_owned(),
                    lv_tags: fields[3].split(',').map(str::to_owned).collect(),
                });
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
        let select = format!("lv_uuid={}", item.lv_uuid);
        super::linux::mutate_pv(m, "lvremove", &["-y", "--select", &select, &target])?;
        let left =
            super::linux::lvm_on(m, "lvs", &["--noheadings", "-o", "lv_name", &item.vg_name])?;
        require(
            !left.split_whitespace().any(|name| name == lv_name),
            "Fast mirror volume still present",
        )?;
    }
    Ok(absent)
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    pub(in super::super) fn sample_record(
        mode: CacheMode,
        ownership: CacheOwnership,
    ) -> CacheAttachmentRecord {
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
            lv_tag: "ezca-00000000-000-g7".into(),
            cache_lv_uuids: std::collections::BTreeMap::new(),
        }
    }

    #[test]
    fn a_connected_cache_ssd_only_goes_if_its_mirror_left_it_out() {
        let holds = |mode, left_out| {
            let owned = CacheOwnership::Attached {
                attachment_generation: 7,
                mode,
                exclusively_writethrough: mode == CacheMode::WriteThrough,
            };
            let ca = sample_record(mode, owned);
            let mut ssds = ca.cache_members.iter().map(String::as_str);
            let (a, b) = (ssds.next().unwrap(), ssds.next().unwrap());
            let left_out = [None, Some(a), Some(b)][left_out];
            assert!(!holds_cached_saves(&ca, "another disk", left_out));
            holds_cached_saves(&ca, a, left_out)
        };
        assert!(holds(CacheMode::WriteBack, 0) && holds(CacheMode::WriteBack, 2));
        assert!(!holds(CacheMode::WriteBack, 1) && !holds(CacheMode::WriteThrough, 0));
    }

    #[test]
    fn a_mirror_takes_saves_during_its_first_copy() {
        assert!(both_take_saves(0, "resync"));
        // A new side doesn't have all files yet.
        assert!(!both_take_saves(0, "recover"));
        assert!(!both_take_saves(1, "resync"));
    }

    #[test]
    fn only_a_failed_cache_that_never_held_saves_is_dropped() {
        let attached = |mode| {
            sample_record(
                mode,
                CacheOwnership::Attached {
                    attachment_generation: 7,
                    mode,
                    exclusively_writethrough: mode == CacheMode::WriteThrough,
                },
            )
        };
        // The mode alone doesn't say what the cache held before.
        let mut switched = attached(CacheMode::WriteBack);
        switched.mode = CacheMode::WriteThrough;
        for failed in ["0 524288 cache Fail", "0 524288 cache Error\n"] {
            assert!(status_gave_up(failed, &attached(CacheMode::WriteThrough)));
            assert!(!status_gave_up(failed, &attached(CacheMode::WriteBack)));
            assert!(!status_gave_up(failed, &switched));
        }
        let healthy = "0 744960 cache 8 10/4096 512 38/667 5 13 0 0 0 0 0 3 metadata2 writethrough no_discard_passdown 2 migration_threshold 2048 smq 0 rw -";
        assert!(parse_dm_cache_status(healthy).is_ok());
        assert!(!status_gave_up(healthy, &attached(CacheMode::WriteThrough)));
    }

    #[test]
    fn strict_dm_cache_status_parser_handles_fail_parity_and_clean_handoff() {
        let fail = parse_dm_cache_status("0 524288 cache Fail").unwrap();
        assert_eq!(
            fail,
            DmCacheStatus::Fail {
                start: 0,
                length: 524_288
            }
        );
        assert!(
            fail.verify_clean_handoff_barrier(CacheMode::WriteBack)
                .is_err()
        );

        // Parity+WB status line with kernel-appended no_discard_passdown.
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
                assert_eq!(
                    features,
                    &vec!["metadata2", "writeback", "no_discard_passdown"]
                );
                assert_eq!(policy, "smq");
                assert_eq!(mode, "rw");
                assert!(!*needs_check);
            }
            _ => panic!("expected Active"),
        }
        assert!(st.verify_active_mode(CacheMode::WriteBack).is_ok());
        assert!(st.verify_active_mode(CacheMode::WriteThrough).is_err());
        assert!(
            st.verify_clean_handoff_barrier(CacheMode::WriteBack)
                .is_err()
        );

        let clean = parse_dm_cache_status(
            "0 524288 cache 8 10/4096 512 0/667 5 13 0 0 38 0 0 2 metadata2 writeback 2 migration_threshold 2048 cleaner 0 rw -",
        )
        .unwrap();
        assert!(
            clean
                .verify_clean_handoff_barrier(CacheMode::WriteBack)
                .is_ok()
        );

        let nc = parse_dm_cache_status(
            "0 524288 cache 8 10/4096 512 0/667 0 0 0 0 0 0 0 2 metadata2 writeback 2 migration_threshold 2048 cleaner 0 rw needs_check",
        )
        .unwrap();
        assert!(
            nc.verify_clean_handoff_barrier(CacheMode::WriteBack)
                .is_err()
        );

        let ro = parse_dm_cache_status(
            "0 524288 cache 8 10/4096 512 0/667 0 0 0 0 0 0 0 2 metadata2 writeback 2 migration_threshold 2048 cleaner 0 ro -",
        )
        .unwrap();
        assert!(
            ro.verify_clean_handoff_barrier(CacheMode::WriteBack)
                .is_err()
        );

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
        let attached = |mode, wt| {
            sample_record(
                mode,
                CacheOwnership::Attached {
                    attachment_generation: 7,
                    mode,
                    exclusively_writethrough: wt,
                },
            )
        };
        let rec_wb = attached(CacheMode::WriteBack, false);
        let rec_wt = attached(CacheMode::WriteThrough, true);
        let rec_done = sample_record(
            CacheMode::WriteBack,
            CacheOwnership::CleanHandoff {
                attachment_generation: 7,
                origin_uuid: "00000000-0000-0000-0000-000000000002".into(),
            },
        );
        let handoff = TeardownPath::CommittedWriteBackHandoff {
            handoff_generation: 7,
            target_suspended_or_removed: true,
            zero_holders: true,
        };
        let bypass = TeardownPath::JournaledWriteThroughBypass {
            target_removed: true,
            zero_holders: true,
            generation_invalidated: true,
            origin_verified: true,
        };
        let auth_a = authorize_cache_teardown(
            &rec_wb,
            &TeardownPath::PreservingStop {
                exclusive_unmounted: true,
                zero_holders: true,
            },
        )
        .unwrap();
        assert!(auth_a.allow_kernel_stop && !auth_a.media_reclaim_permitted);
        assert!(authorize_cache_teardown(&rec_wb, &handoff).is_err());
        let auth_b = authorize_cache_teardown(&rec_done, &handoff).unwrap();
        assert!(
            auth_b.allow_kernel_stop
                && auth_b.resume_before_remove_forbidden
                && !auth_b.media_reclaim_permitted
        );
        let auth_c = authorize_cache_teardown(&rec_wt, &bypass).unwrap();
        assert!(auth_c.allow_kernel_stop && !auth_c.media_reclaim_permitted);
        assert!(authorize_cache_teardown(&rec_wb, &bypass).is_err());
    }

    #[test]
    fn boot_reconciliation_fences_missing_wb_ssds_and_never_resumes_post_handoff_target() {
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

        let create_bg = build_fast_mirror_create_args(
            "/dev/md/fm0",
            "/dev/mapper/fms",
            "/dev/mapper/fmh",
            100_000,
            100_000,
            false,
        )
        .unwrap();
        assert!(!create_bg.iter().any(|a| a == "--assume-clean"));
        assert!(create_bg.iter().any(|a| a == "--write-mostly"));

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

        let rep =
            build_fast_mirror_replace_args("/dev/md/fm0", "/dev/mapper/fmh2", true, true).unwrap();
        assert!(!rep.iter().any(|a| a == "--assume-clean"));
        assert!(rep.iter().any(|a| a == "--write-mostly"));
    }

    #[test]
    fn p12_authority_rejects_stale_return_event_divergence_and_alternating_fenced_peer() {
        let uuid = "11111111:22222222:33333333:44444444";
        let sample = |events: u64, state: &str, array_state: &str| {
            let txt = format!(
                "  Array UUID : {uuid}\n  Events : {events}\n  State : {state}\n  Array State : {array_state} ('A' == active, '.' == missing)\n  Device Role : Active device 0\n"
            );
            parse_md_examine(&txt).unwrap()
        };

        let s1 = sample(42, "clean", "AA");
        let h1 = sample(42, "clean", "AA");
        assert_eq!(
            evaluate_p12_authority(Some(&s1), Some(&h1), uuid, None, true),
            P12Verdict::HealthyMatch
        );

        let s2 = sample(50, "clean", "A.");
        let h2 = sample(42, "clean", "AA");
        assert_eq!(
            evaluate_p12_authority(Some(&s2), Some(&h2), uuid, None, true),
            P12Verdict::DegradedSingleSide { side: "ssd".into() }
        );
        // Counts one apart with both partners listed: a cut between the two superblock writes.
        let ahead = sample(43, "active", "AA");
        assert_eq!(
            evaluate_p12_authority(Some(&ahead), Some(&h1), uuid, None, true),
            P12Verdict::HealthyMatch
        );
        // Both ran alone, or nothing explains the newer events -> neither is used.
        for (ssd, hdd) in [
            (&s2, sample(44, "clean", ".A")),
            (&sample(50, "clean", "AA"), h2),
        ] {
            assert!(matches!(
                evaluate_p12_authority(Some(ssd), Some(&hdd), uuid, None, true),
                P12Verdict::StaleSide { .. }
            ));
        }

        // A half-rebuilt copy is never offered, nor one that missed a recorded writer's writes.
        let half = parse_md_examine(&format!(
            "  Array UUID : {uuid}\n  Events : 42\n  Recovery Offset : 2048 sectors\n"
        ))
        .unwrap();
        let found = |hdd: &MdExamineInfo, ssd, writer: Option<&str>| Undecided {
            lone: false,
            ssd,
            hdd: Some(hdd.clone()),
            writer: writer.map(|side| (side.into(), "disk".into())),
            heads: [None, None],
        };
        assert_eq!(found(&h1, Some(s1.clone()), None).choices(), ["ssd", "hdd"]);
        assert_eq!(found(&half, Some(s1.clone()), None).choices(), ["ssd"]);
        assert!(found(&h1, None, Some("ssd")).choices().is_empty());

        // A side that can't be read may still have told that it is newer.
        // It is given up only when the owner agreed to that.
        let fm: FastMirrorRecord = serde_json::from_value(serde_json::json!({
            "homeId": "h", "ssdSide": ["s"], "hddSide": ["h"], "mdUuid": uuid,
            "fsUuid": "f", "exportedSectors": 1, "degradedWriterEpoch": false,
        }))
        .unwrap();
        for (hdd, ssd_head, loses) in [
            (&h1, Some(sample(42, "clean", "AA")), Newer::No),
            (&h1, Some(sample(50, "clean", "A.")), Newer::Yes),
            (&h1, Some(sample(50, "clean", "AA")), Newer::Yes),
            (&h1, None, Newer::Maybe),
            (&sample(50, "clean", ".A"), None, Newer::No),
        ] {
            let mut found = found(hdd, None, None);
            found.heads[0] = ssd_head;
            assert_eq!(found.loses("hdd"), loses);
            let text = found.explain(|side| side.into());
            assert_eq!(text.contains("is newer"), loses == Newer::Yes, "{text}");
            set_undecided("newer", "h", Some(found));
            for agreed in [false, true] {
                let kept = verify_degraded_fast_mirror_for_replace("newer", &fm, "ssd", agreed);
                assert_eq!(kept.is_ok(), agreed || loses != Newer::Yes);
            }
        }

        // 3. A returning fenced peer stays out even if events look equal: only the recorded writer is used.
        let auth = FastMirrorAuthority {
            authoritative_side: "hdd".into(),
            fenced_peer_members: vec!["ssd-1".into()],
            degraded_writer_epoch: 1,
            md_uuid: String::new(),
            authoritative_members: vec![],
        };
        assert_eq!(
            evaluate_p12_authority(Some(&s1), Some(&h1), uuid, Some(&auth), true),
            P12Verdict::DegradedSingleSide { side: "hdd".into() }
        );

        assert!(matches!(
            evaluate_p12_authority(Some(&s1), None, uuid, Some(&auth), true),
            P12Verdict::FencedPeer {
                ref authoritative_side,
                ref present_side,
                ..
            } if authoritative_side == "hdd" && present_side == "ssd"
        ));

        assert_eq!(
            evaluate_p12_authority(None, Some(&h1), uuid, Some(&auth), true),
            P12Verdict::DegradedSingleSide { side: "hdd".into() }
        );

        // Unrecorded singleton claiming full array state AA with non-retired peer -> Ambiguous.
        assert!(matches!(
            evaluate_p12_authority(Some(&s1), None, uuid, None, true),
            P12Verdict::Ambiguous { .. }
        ));
        // A side that recorded its missing partner is the newest, if this server knew both.
        assert!(matches!(
            evaluate_p12_authority(Some(&s2), None, uuid, None, false),
            P12Verdict::Ambiguous { .. }
        ));
        assert_eq!(
            evaluate_p12_authority(Some(&s2), None, uuid, None, true),
            P12Verdict::DegradedSingleSide { side: "ssd".into() }
        );

        // 7. Unclean state mismatch on return -> Ambiguous (offline for overlay inspection).
        // Matching active state on both legs with equal events (e.g. reboot during background resync) -> HealthyMatch.
        let dirty = sample(42, "active", "AA");
        assert!(matches!(
            evaluate_p12_authority(Some(&dirty), Some(&h1), uuid, None, true),
            P12Verdict::Ambiguous { .. }
        ));
        let active_h = sample(42, "active", "AA");
        assert_eq!(
            evaluate_p12_authority(Some(&dirty), Some(&active_h), uuid, None, true),
            P12Verdict::HealthyMatch
        );

        // The committed replacement supersedes authority over the fenced peers.
        let replaced_fm = FastMirrorRecord {
            home_id: "0123456789abcdef0123456789abcdef".into(),
            ssd_side: BTreeSet::from(["ssd-2".into()]),
            hdd_side: BTreeSet::from(["hdd-1".into()]),
            md_uuid: uuid.into(),
            fs_uuid: "00000000-0000-0000-0000-000000000001".into(),
            exported_sectors: 1000,
            degraded_writer_epoch: false,
            saves_on: None,
            first_pass: None,
            marks: None,
        };
        assert!(authority_superseded_by_layout(&auth, &replaced_fm));
        let unreplaced_fm = FastMirrorRecord {
            ssd_side: BTreeSet::from(["ssd-1".into()]),
            ..replaced_fm
        };
        assert!(!authority_superseded_by_layout(&auth, &unreplaced_fm));
    }

    #[test]
    fn replace_preconditions_and_post_rebuild_reject_healthy_wrong_side_spare_and_missing_write_mostly()
     {
        let surv_hdd = MdMemberSysfs {
            kname: "dm-2".into(),
            slot: "1".into(),
            state: "in_sync,write_mostly".into(),
        };
        let active_ssd = MdMemberSysfs {
            kname: "dm-1".into(),
            slot: "0".into(),
            state: "in_sync".into(),
        };
        let spare_dev = MdMemberSysfs {
            kname: "dm-3".into(),
            slot: "none".into(),
            state: "spare".into(),
        };

        assert!(
            validate_replace_preconditions(
                "0",
                "2",
                "ssd",
                &[active_ssd.clone(), surv_hdd.clone()],
                "dm-2",
                Some("dm-1"),
            )
            .is_err()
        );
        assert!(
            validate_replace_preconditions(
                "1",
                "2",
                "hdd",
                std::slice::from_ref(&surv_hdd),
                "dm-1",
                Some("dm-2"),
            )
            .is_err()
        );
        assert!(
            validate_replace_preconditions(
                "1",
                "2",
                "ssd",
                &[surv_hdd.clone(), spare_dev.clone()],
                "dm-2",
                None,
            )
            .is_err()
        );
        assert!(
            validate_replace_preconditions(
                "1",
                "2",
                "ssd",
                std::slice::from_ref(&surv_hdd),
                "dm-2",
                None
            )
            .is_ok()
        );

        assert!(
            verify_rebuilt_member(
                "0",
                "idle",
                "0",
                &[active_ssd.clone(), surv_hdd.clone(), spare_dev],
                "dm-3",
                false,
            )
            .is_err()
        );
        let hdd_no_wm = MdMemberSysfs {
            kname: "dm-4".into(),
            slot: "1".into(),
            state: "in_sync".into(),
        };
        assert!(
            verify_rebuilt_member(
                "0",
                "idle",
                "0",
                &[active_ssd.clone(), hdd_no_wm],
                "dm-4",
                true,
            )
            .is_err()
        );
        assert!(
            verify_rebuilt_member("0", "idle", "0", &[active_ssd, surv_hdd], "dm-2", true,).is_ok()
        );
    }

    #[test]
    fn replace_job_phase_blocks_teardown_once_rebuilding_and_persists_base_decision() {
        let job = FastMirrorReplaceJob {
            pool: "p1".into(),
            home_id: "0123456789abcdef0123456789abcdef".into(),
            side: "ssd".into(),
            replacement_members: vec!["00000000-0000-0000-0000-000000000004".into()],
            side_bytes: 256 << 20,
            journal_mib: 8,
            lv_uuids: BTreeMap::new(),
            lv_tag: "ezfmr-0123456789ab".into(),
            base_txid: "tx-base-1".into(),
            base_generation: 7,
            phase: FastMirrorReplacePhase::Rebuilding,
            decided: false,
            in_place: false,
        };
        let encoded = serde_json::to_string(&job).unwrap();
        let decoded: FastMirrorReplaceJob = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded.phase, FastMirrorReplacePhase::Rebuilding);
        assert_eq!(decoded.base_txid, "tx-base-1");
        assert_eq!(decoded.base_generation, 7);

        let empty_layout = super::super::Layout {
            local: Default::default(),
            writers_active: None,
            active_writer_homes: Default::default(),
            name: "p1".into(),
            members: vec![],
            retired: vec![],
            areas: vec![],
            parity_sets: vec![],
            fast_mirrors: vec![],
            cache_attachments: vec![],
            folders: vec![],
        };
        assert!(teardown_aborted_fast_mirror_replace("p1", &decoded, &empty_layout).is_err());
        let mut ready = decoded.clone();
        ready.phase = FastMirrorReplacePhase::ReadyToCommit;
        assert!(teardown_aborted_fast_mirror_replace("p1", &ready, &empty_layout).is_err());

        let hdd_auth = FastMirrorAuthority {
            authoritative_side: "hdd".into(),
            fenced_peer_members: vec!["ssd-old".into()],
            degraded_writer_epoch: 1,
            md_uuid: String::new(),
            authoritative_members: vec![],
        };
        assert_eq!(
            validate_replace_resume_authority(&decoded, Some(&hdd_auth), 7).unwrap(),
            "hdd"
        );
        // Folders that open and close during the rebuild make newer revisions.
        assert!(validate_replace_resume_authority(&decoded, Some(&hdd_auth), 9).is_ok());
        assert!(validate_replace_resume_authority(&decoded, Some(&hdd_auth), 6).is_err());
        let mut empty_tx = decoded.clone();
        empty_tx.base_txid.clear();
        assert!(validate_replace_resume_authority(&empty_tx, Some(&hdd_auth), 7).is_err());
        let mut zero_gen = decoded.clone();
        zero_gen.base_generation = 0;
        assert!(validate_replace_resume_authority(&zero_gen, Some(&hdd_auth), 7).is_err());
        let ssd_auth = FastMirrorAuthority {
            authoritative_side: "ssd".into(),
            ..hdd_auth
        };
        assert!(validate_replace_resume_authority(&decoded, Some(&ssd_auth), 7).is_err());
    }

    #[test]
    fn p12_cache_mirror_authority_fences_stale_and_unadjudicated_lone_legs() {
        let ca = sample_record(
            CacheMode::WriteBack,
            CacheOwnership::Attached {
                attachment_generation: 7,
                mode: CacheMode::WriteBack,
                exclusively_writethrough: false,
            },
        );
        let ssd_a = "00000000-0000-0000-0000-00000000000a";
        let ssd_b = "00000000-0000-0000-0000-00000000000b";
        let array_uuid = "00000000-0000-0000-0000-00000000000c";
        let ex_full_aa = MdExamineInfo {
            array_uuid: array_uuid.into(),
            events: 10,
            state: "clean".into(),
            array_state: "AA".into(),
            device_role: "Active device 0".into(),
            updated: String::new(),
            rebuilding: false,
        };
        let ex_degraded_dot_a = MdExamineInfo {
            array_uuid: array_uuid.into(),
            events: 15,
            state: "clean".into(),
            array_state: ".A".into(),
            device_role: "Active device 1".into(),
            updated: String::new(),
            rebuilding: false,
        };
        let empty_retired = BTreeSet::new();
        let retired_a = BTreeSet::from([ssd_a.to_owned()]);
        let retired_b = BTreeSet::from([ssd_b.to_owned()]);

        assert!(
            validate_cache_mirror_survivor(&ca, ssd_a, &ex_full_aa, None, &empty_retired).is_err()
        );

        // 2) CRITICAL FIRST-DECISION CASE: stale SSD A with full AA EVEN AFTER owner retires SSD B -> STRICTLY FENCED AS AMBIGUOUS!
        assert!(validate_cache_mirror_survivor(&ca, ssd_a, &ex_full_aa, None, &retired_b).is_err());

        let ex_failed_self_slot0 = MdExamineInfo {
            array_uuid: array_uuid.into(),
            events: 12,
            state: "clean".into(),
            array_state: ".A".into(),
            device_role: "Active device 0".into(),
            updated: String::new(),
            rebuilding: false,
        };
        let ex_faulty_role = MdExamineInfo {
            array_uuid: array_uuid.into(),
            events: 12,
            state: "clean".into(),
            array_state: ".A".into(),
            device_role: "faulty".into(),
            updated: String::new(),
            rebuilding: false,
        };
        assert!(
            validate_cache_mirror_survivor(&ca, ssd_a, &ex_failed_self_slot0, None, &retired_b)
                .is_err()
        );
        assert!(
            validate_cache_mirror_survivor(&ca, ssd_a, &ex_faulty_role, None, &retired_b).is_err()
        );

        assert!(
            validate_cache_mirror_survivor(&ca, ssd_b, &ex_degraded_dot_a, None, &empty_retired)
                .is_err()
        );

        let new_auth =
            validate_cache_mirror_survivor(&ca, ssd_b, &ex_degraded_dot_a, None, &retired_a)
                .unwrap()
                .expect("must return new authority to persist before degraded writes");
        assert_eq!(new_auth.authoritative_member, ssd_b);
        assert_eq!(new_auth.fenced_peer_member, ssd_a);

        assert_eq!(
            validate_cache_mirror_survivor(
                &ca,
                ssd_b,
                &ex_degraded_dot_a,
                Some(&new_auth),
                &retired_a
            )
            .unwrap(),
            None
        );

        assert!(
            validate_cache_mirror_survivor(&ca, ssd_a, &ex_full_aa, Some(&new_auth), &retired_b)
                .is_err()
        );
    }

    #[test]
    fn mount_withdrawal_classifier_fails_closed_on_busy_and_probe_errors() {
        let mp = "/run/enzimos-server/pools/p1/ah1";
        let mi_present = "101 29 0:42 / /run/enzimos-server/pools/p1/ah1 rw,relatime - btrfs /dev/mapper/ezc rw\n";
        let mi_absent =
            "101 29 0:42 / /run/enzimos-server/pools/p1/other rw,relatime - btrfs /dev/sda rw\n";
        assert!(mountpoint_present_in_mountinfo(mi_present, mp));
        assert!(!mountpoint_present_in_mountinfo(mi_absent, mp));
        assert_eq!(
            classify_mount_withdrawal(Some("ro,nodev,nosuid"), false, None, false, None, mp),
            MountWithdrawalOutcome::ReadOnly
        );
        for (opts, umount, info) in [
            (None, false, Some(mi_present)),
            (Some("rw,relatime"), false, Some(mi_present)),
            (Some("rw,relatime"), true, None),
            (Some("rw,relatime"), true, Some(mi_present)),
        ] {
            assert!(matches!(
                classify_mount_withdrawal(opts, false, None, umount, info, mp),
                MountWithdrawalOutcome::StillWritableOrUnknown(msg) if msg.contains(MOUNT_WITHDRAWAL_FAILED_PREFIX)
            ));
        }
        assert_eq!(
            classify_mount_withdrawal(Some("rw,relatime"), false, None, true, Some(mi_absent), mp),
            MountWithdrawalOutcome::Withdrawn
        );
        assert_eq!(
            classify_mount_withdrawal(None, true, Some("ro,relatime"), false, None, mp),
            MountWithdrawalOutcome::ReadOnly
        );
    }

    #[test]
    fn fast_mirror_cas_authority_never_overwrites_conflicting_side() {
        let md = "11111111:22222222:33333333:44444444";
        let ssd_g = vec!["00000000-0000-0000-0000-000000000001".to_owned()];
        let hdd_g = vec!["00000000-0000-0000-0000-000000000002".to_owned()];
        let auth_hdd = cas_fast_mirror_authority(None, md, "hdd", &hdd_g, &ssd_g).unwrap();
        assert_eq!(auth_hdd.authoritative_side, "hdd");
        assert_eq!(auth_hdd.authoritative_members, hdd_g);
        assert_eq!(auth_hdd.fenced_peer_members, ssd_g);
        assert_eq!(auth_hdd.md_uuid, md);
        assert_eq!(auth_hdd.degraded_writer_epoch, 1);

        assert_eq!(
            cas_fast_mirror_authority(Some(&auth_hdd), md, "hdd", &hdd_g, &ssd_g).unwrap(),
            auth_hdd
        );

        let conflict = cas_fast_mirror_authority(Some(&auth_hdd), md, "ssd", &ssd_g, &hdd_g);
        assert!(conflict.is_err());
        assert!(
            conflict
                .unwrap_err()
                .to_string()
                .contains("FAST_MIRROR_AUTHORITY_CONFLICT")
        );
        let wrong_md = cas_fast_mirror_authority(
            Some(&auth_hdd),
            "aaaaaaaa:bbbbbbbb:cccccccc:dddddddd",
            "hdd",
            &hdd_g,
            &ssd_g,
        );
        assert!(wrong_md.is_err());
    }

    #[test]
    fn fast_mirror_cutover_refuses_second_loss_and_preserves_authority() {
        let md = "11111111:22222222:33333333:44444444";
        let ssd_g = vec!["00000000-0000-0000-0000-000000000001".to_owned()];
        let hdd_g = vec!["00000000-0000-0000-0000-000000000002".to_owned()];
        let auth_hdd = cas_fast_mirror_authority(None, md, "hdd", &hdd_g, &ssd_g).unwrap();

        assert!(
            check_fast_mirror_cutover_evidence(md, md, 0, "idle", 2, 0, "ssd", Some(&auth_hdd))
                .is_ok()
        );
        assert!(
            check_fast_mirror_cutover_evidence(md, md, 1, "idle", 1, 1, "ssd", Some(&auth_hdd))
                .is_err()
        );
        assert!(
            check_fast_mirror_cutover_evidence(md, md, 0, "recover", 2, 0, "ssd", Some(&auth_hdd))
                .is_err()
        );
        let wrong_auth = cas_fast_mirror_authority(None, md, "ssd", &ssd_g, &hdd_g).unwrap();
        assert!(
            check_fast_mirror_cutover_evidence(md, md, 0, "idle", 2, 0, "ssd", Some(&wrong_auth))
                .is_err()
        );
    }

    #[test]
    fn fast_mirror_authority_durability_latch_forces_retry_until_parent_sync_succeeds() {
        let dir = tempfile::tempdir().unwrap();
        let journal = super::super::journal::Journal::fixture(dir.path());
        let pool = "p_dur_test";
        std::fs::create_dir_all(dir.path().join(format!("pools/{pool}"))).unwrap();
        let home = "h_dur_test";
        let md = "11111111:22222222:33333333:44444444";
        let ssd_g = vec!["00000000-0000-0000-0000-000000000001".to_owned()];
        let hdd_g = vec!["00000000-0000-0000-0000-000000000002".to_owned()];
        let auth_path = fast_mirror_authority_path(pool, home);
        let next = cas_fast_mirror_authority(None, md, "hdd", &hdd_g, &ssd_g).unwrap();
        clear_fast_mirror_authority_latch(pool, home);

        // The rename succeeded but the parent directory sync failed.
        journal.replace(&auth_path, &Some(&next)).unwrap();
        FM_AUTHORITY_DURABLE
            .lock()
            .unwrap()
            .insert((pool.into(), home.into()), AuthorityDurability::Uncertain);

        assert!(
            persist_fast_mirror_authority_durable(
                pool,
                home,
                &auth_path,
                Some(&next),
                &next,
                &journal
            )
            .is_ok()
        );
        assert!(matches!(
            FM_AUTHORITY_DURABLE
                .lock()
                .unwrap()
                .get(&(pool.into(), home.into())),
            Some(AuthorityDurability::Durable(d)) if d == &next
        ));
        clear_fast_mirror_authority_latch(pool, home);
    }

    #[test]
    fn the_disk_on_record_with_the_newest_files_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let journal = super::super::journal::Journal::fixture(dir.path());
        std::fs::create_dir_all(dir.path().join("pools/p1")).unwrap();
        let fm = FastMirrorRecord {
            home_id: "h1".into(),
            ssd_side: ["ssd-1".to_owned()].into(),
            hdd_side: ["hdd-1".to_owned()].into(),
            md_uuid: String::new(),
            fs_uuid: "fs-1".into(),
            exported_sectors: 1000,
            degraded_writer_epoch: false,
            saves_on: None,
            first_pass: None,
            marks: None,
        };
        let mirrors = std::slice::from_ref(&fm);
        let newest = |guid| {
            holds_newest("p1", mirrors, &[], guid, &journal)
                .unwrap()
                .is_some()
        };
        assert!(newest("ssd-1") && newest("hdd-1"));
        let auth = FastMirrorAuthority {
            authoritative_side: "ssd".into(),
            fenced_peer_members: vec!["hdd-1".into()],
            degraded_writer_epoch: 1,
            md_uuid: String::new(),
            authoritative_members: vec![],
        };
        journal
            .replace(&fast_mirror_authority_path("p1", &fm.home_id), &Some(auth))
            .unwrap();
        assert!(newest("ssd-1") && !newest("hdd-1"));
    }

    #[test]
    fn fast_mirror_create_job_persists_zero_proof_progress_and_exported_sectors() {
        let dir = tempfile::tempdir().unwrap();
        let journal = super::super::journal::Journal::fixture(dir.path());
        std::fs::create_dir_all(dir.path().join("pools/p1")).unwrap();
        let job = FastMirrorCreateJob {
            pool: "p1".into(),
            home_id: "h1".into(),
            folder_id: "f1".into(),
            folder_name: "FastData".into(),
            ssd_side: vec!["ssd-1".into(), "ssd-2".into()],
            hdd_side: vec!["hdd-1".into()],
            side_bytes: 2u64 << 40,
            journal_mib: 8,
            lv_tag: "ezfm-h1".into(),
            phase: FastMirrorCreatePhase::Verifying,
            md_uuid: None,
            fs_uuid: None,
            exported_sectors: Some(4_294_967_296),
            subvolume_id: None,
            subvolume_uuid: None,
            ssd_progress: Some(super::super::parity::ZeroProofProgress {
                lv_uuid: "/dev/md/ezfm-p1-h1-s0".into(),
                dm_uuid: "ezfm-p1-h1-ssd".into(),
                size_bytes: 2u64 << 40,
                wiped: 0,
                next_offset: 512u64 << 30,
                verified: false,
                front: None,
            }),
            hdd_progress: None,
            decided: false,
        };
        journal
            .replace("pools/p1/fast-mirror-create-job", &Some(&job))
            .unwrap();
        let loaded: Option<FastMirrorCreateJob> =
            journal.single("pools/p1/fast-mirror-create-job").unwrap();
        assert_eq!(loaded.as_ref(), Some(&job));
        assert_eq!(loaded.unwrap().exported_sectors, Some(4_294_967_296));
    }

    #[test]
    fn fast_mirror_fs_probe_adopts_matching_btrfs_and_refuses_foreign() {
        let lbl = fast_mirror_fs_label("abcdef0123456789");
        let valid_uuid = "11111111-2222-3333-4444-555555555555";
        assert_eq!(
            classify_fast_mirror_fs_probe(None, None, &lbl, None).unwrap(),
            None
        );
        assert_eq!(
            classify_fast_mirror_fs_probe(Some("btrfs"), Some(valid_uuid), &lbl, Some(&lbl))
                .unwrap(),
            Some(valid_uuid.to_owned())
        );
        assert!(
            classify_fast_mirror_fs_probe(Some("btrfs"), Some(valid_uuid), &lbl, Some("other"))
                .is_err()
        );
        assert!(
            classify_fast_mirror_fs_probe(Some("ext4"), Some(valid_uuid), &lbl, Some(&lbl))
                .is_err()
        );
    }
    #[test]
    fn a_complete_new_side_is_only_copied_again_when_it_missed_writes() {
        let side = |role: &str, array: &str, events, rebuilding| MdExamineInfo {
            array_uuid: "md".into(),
            events,
            state: "clean".into(),
            array_state: array.into(),
            device_role: role.into(),
            updated: String::new(),
            rebuilding,
        };
        let new = |array: &str, events| side("Active device 0", array, events, false);
        let old = |array: &str, events| side("Active device 1", array, events, false);
        let found = |new: &MdExamineInfo, old: Option<&MdExamineInfo>| {
            compare_new_side("ssd", Some(new), old).ok()
        };
        let partial = side("Active device 0", "AA", 9, true);
        assert_eq!(found(&partial, Some(&old("AA", 9))), Some(NewSide::Partial));
        let spare = side("spare", ".A", 9, false);
        assert_eq!(found(&spare, Some(&old(".A", 9))), Some(NewSide::Partial));
        for events in [8, 9] {
            let old = old("AA", events);
            assert_eq!(found(&new("AA", 9), Some(&old)), Some(NewSide::Equal));
        }
        let alone = new("A.", 12);
        assert_eq!(found(&alone, Some(&old("AA", 9))), Some(NewSide::Newest));
        assert_eq!(found(&alone, None), Some(NewSide::Newest));
        assert_eq!(
            found(&new("AA", 9), Some(&old(".A", 12))),
            Some(NewSide::Older)
        );
        // Nothing says which one is newer, so neither may be touched.
        assert_eq!(found(&new("AA", 9), None), None);
        assert_eq!(found(&alone, Some(&old(".A", 12))), None);
    }

    #[test]
    fn an_ssd_used_since_the_last_stop_does_not_start_alone() {
        let ca = sample_record(
            CacheMode::WriteBack,
            CacheOwnership::Attached {
                attachment_generation: 7,
                mode: CacheMode::WriteBack,
                exclusively_writethrough: false,
            },
        );
        let note = ClosedMirror {
            revision: "r1".into(),
            attachment_generation: ca.attachment_generation,
            array_uuid: "array".into(),
            events: BTreeMap::from([("a".to_owned(), 20)]),
        };
        let side = |array: &str, events| MdExamineInfo {
            array_uuid: array.into(),
            events,
            state: "clean".into(),
            array_state: "AA".into(),
            device_role: "Active device 0".into(),
            updated: String::new(),
            rebuilding: false,
        };
        assert!(note.proves(&ca, "r1", "a", &side("array", 20)));
        assert!(note.proves(&ca, "r1", "a", &side("array", 22)));
        for (revision, member, side) in [
            ("r1", "a", side("array", 19)),
            ("r1", "a", side("array", 23)),
            ("r1", "a", side("other", 20)),
            ("r1", "b", side("array", 20)),
            ("r2", "a", side("array", 20)),
        ] {
            assert!(!note.proves(&ca, revision, member, &side));
        }
    }
}
