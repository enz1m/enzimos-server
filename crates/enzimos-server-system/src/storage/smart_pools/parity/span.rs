//! Multi-tier spanned parity engine (`smart-span`).
//!
//! A Spanned Protected Home is a single Btrfs filesystem over 1..N independent
//! 1-disk-tolerant `md` tiers (Tier 0 = primary RAID5+PPL; extra tiers = RAID5+PPL
//! on 3..=6 disks or RAID1+bitmap on 2 disks). Whenever a home has >= 2 tiers,
//! Btrfs metadata and system chunks are maintained in `RAID1` across distinct tiers
//! so losing an entire tier leaves all surviving tiers mountable `ro,degraded` for
//! salvage.

use super::super::checksums::{self, Marks, Volume};
use super::super::keep;
use super::super::linux::{command, lvm_on, mounted};
use super::super::provision::vg;
use super::super::records::{Member, ParityMember, ParitySet, ParityTier, TierKind, present};
use super::super::{Result, invalid, require, unavailable};
use super::{
    COMPACT_JOURNAL_BYTES, DEFAULT_JOURNAL_BYTES, ExamineDecision, ZERO_PROOF_RANGE_BYTES,
    ZeroProofProgress, check_sync, clean, dm_name, md_device_path, mount_path, parity_lv_name,
    pending_clean, verify_zero_odirect_ranged,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::io::BufRead;
use std::path::Path;

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum ParityExpandPhase {
    Provisioning,
    ArrayCreating,
    AddingDevice,
    ConvertingMetadata,
    Committing,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ParityExpandJob {
    pub pool: String,
    pub home_id: String,
    pub tier_index: u32,
    pub kind: TierKind,
    pub members: Vec<String>,
    pub member_bytes: u64,
    pub journal_mib: u32,
    pub phase: ParityExpandPhase,
    #[serde(default)]
    pub progress: BTreeMap<String, ZeroProofProgress>,
    #[serde(default)]
    pub proved_members: Vec<ParityMember>,
    #[serde(default)]
    pub md_uuid: Option<String>,
    #[serde(default)]
    pub data_offset_sectors: Option<u64>,
    #[serde(default)]
    pub devid: Option<u64>,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum ParityEvacuatePhase {
    Preflight,
    ConvertingMetadata,
    RemovingDevice,
    Committing,
    CleaningUp,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ParityEvacuateJob {
    pub pool: String,
    pub home_id: String,
    pub tier_index: u32,
    pub md_uuid: String,
    pub devid: u64,
    pub phase: ParityEvacuatePhase,
}

pub fn tier_md_path(pool: &str, home_id: &str, tier_index: u32) -> String {
    if tier_index == 0 {
        md_device_path(pool, home_id)
    } else {
        format!("{}-t{tier_index}", md_device_path(pool, home_id))
    }
}

pub fn tier_lv_name(home_id: &str, tier_index: u32) -> String {
    if tier_index == 0 {
        parity_lv_name(home_id)
    } else {
        format!("{}t{tier_index}", parity_lv_name(home_id))
    }
}

pub fn tier_lv_path(pool: &str, member: &Member, home_id: &str, tier_index: u32) -> String {
    format!(
        "/dev/{}/{}",
        vg(pool, member),
        tier_lv_name(home_id, tier_index)
    )
}

pub fn tier_lv_tag(home_id: &str, tier_index: u32) -> String {
    format!("ezp-t{tier_index}-{}", &home_id[..home_id.len().min(12)])
}

pub fn tier_dm_name(pool: &str, member_guid: &str, home_id: &str, tier_index: u32) -> String {
    if tier_index == 0 {
        dm_name(pool, member_guid, home_id)
    } else {
        format!("{}-t{tier_index}", dm_name(pool, member_guid, home_id))
    }
}

pub fn all_tier_md_paths(pool: &str, set: &ParitySet) -> Vec<String> {
    let mut paths = Vec::with_capacity(set.tier_count());
    paths.push(tier_md_path(pool, &set.home_id, 0));
    for t in &set.extra_tiers {
        paths.push(tier_md_path(pool, &set.home_id, t.tier_index));
    }
    paths
}

/// Whether the array survives a power cut with this protection.
pub fn tier_protects(tier: &ParityTier, policy: &str) -> bool {
    match tier.kind {
        TierKind::Raid5Ppl => {
            policy == "ppl" || (policy == "bitmap" && super::complete(&tier.members))
        }
        TierKind::Raid1Mirror => policy == "bitmap",
    }
}

/// Like the header of the first group, but also of a mirror of two disks.
pub fn parse_tier_member_examine(out: &str, kind: TierKind) -> Result<super::MemberExamine> {
    let (level, m) = super::parse_header(out)?;
    let expected = match kind {
        TierKind::Raid5Ppl => "raid5",
        TierKind::Raid1Mirror => "raid1",
    };
    require(
        level == expected,
        "incomplete md header or wrong tier level",
    )?;
    Ok(m)
}

pub fn classify_tier_examine(
    kind: TierKind,
    expected_md_uuid: &str,
    expected_offset: u64,
    expected_width: u32,
    member_outputs: &[&str],
) -> ExamineDecision {
    let min_width = match kind {
        TierKind::Raid5Ppl => 3,
        TierKind::Raid1Mirror => 2,
    };
    if member_outputs.is_empty() || expected_width < min_width {
        return ExamineDecision::AmbiguousOffline;
    }
    let mut roles = BTreeSet::new();
    let mut headers = Vec::new();
    let mut any_dirty = false;
    let mut any_degraded = member_outputs.len() < expected_width as usize;
    let mut protected = None;

    for raw in member_outputs {
        let Ok(m) = parse_tier_member_examine(raw, kind) else {
            return ExamineDecision::AmbiguousOffline;
        };
        if m.array_uuid != expected_md_uuid
            || m.data_offset_sectors != expected_offset
            || m.raid_devices != expected_width
            || m.device_role >= expected_width
            || !roles.insert(m.device_role)
            || *protected.get_or_insert((m.protected, m.has_ppl)) != (m.protected, m.has_ppl)
        {
            return ExamineDecision::AmbiguousOffline;
        }
        any_dirty |= m.state_dirty;
        any_degraded |= m.array_degraded;
        headers.push(m);
    }
    if headers.iter().any(|m| m.events != headers[0].events) {
        if !super::torn(&headers) {
            return ExamineDecision::AmbiguousOffline;
        }
        any_dirty = true;
    }

    let missing = (expected_width as usize).saturating_sub(roles.len());
    if missing > 1 {
        return ExamineDecision::AmbiguousOffline;
    }
    match (any_dirty, any_degraded || missing == 1) {
        (false, false) => ExamineDecision::CleanFullWidth,
        (false, true) => ExamineDecision::CleanDegraded,
        (true, false) => ExamineDecision::DirtyFullWidth,
        (true, true) => ExamineDecision::DirtyDegradedOffline,
    }
}

pub fn sample_tier_events(pool: &str, home_id: &str, tier: &ParityTier) -> Result<Vec<u64>> {
    let dev =
        std::fs::canonicalize(tier_md_path(pool, home_id, tier.tier_index)).map_err(unavailable)?;
    let name = dev
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| invalid("invalid tier md name"))?;
    let state = format!("/sys/block/{name}/md/array_state");
    let settled = || match std::fs::read_to_string(&state).map_err(unavailable)?.trim() {
        "clean" | "read-auto" | "readonly" => Ok(()),
        "active" | "active-idle" | "write-pending" => Err(pending_clean()),
        _ => Err(invalid("unexpected tier md state")),
    };
    settled()?;
    let counts = running_tier_events(tier, |slot| {
        let member = &tier.members[slot].member_guid;
        let mapper = tier_dm_name(pool, member, home_id, tier.tier_index);
        command("mdadm", &["--examine", &format!("/dev/mapper/{mapper}")])
    })?;
    if counts.iter().any(|seen| seen.dirty) {
        return Err(pending_clean());
    }
    let counts: Vec<u64> = counts.into_iter().map(|seen| seen.count).collect();
    require(
        counts.windows(2).all(|pair| pair[0] == pair[1]),
        "running tier member event counts differ",
    )?;
    settled()?;
    Ok(counts)
}

/// The same for a further group as `running_events` for the first one.
pub(super) fn running_tier_events(
    tier: &ParityTier,
    examine: impl Fn(usize) -> Result<String>,
) -> Result<super::Running> {
    let width = tier.members.len();
    let mut counts = Vec::with_capacity(width);
    let absent = super::absent_slots(&tier.members);
    for slot in (0..width).filter(|slot| !absent.contains(slot)) {
        let m = parse_tier_member_examine(&examine(slot)?, tier.kind)?;
        require(
            m.protected
                && (tier.kind == TierKind::Raid1Mirror || m.has_ppl || absent.is_empty())
                && m.array_uuid == tier.md_uuid
                && m.data_offset_sectors == tier.data_offset_sectors
                && m.raid_devices as usize == width
                && m.device_role as usize == slot
                && (!m.array_degraded || !absent.is_empty()),
            "unexpected running tier parity member",
        )?;
        counts.push(super::Seen::of(&m));
    }
    Ok(counts)
}

pub fn tier_events(pool: &str, home_id: &str, tier: &ParityTier) -> Result<Vec<u64>> {
    let home = super::mount_path(pool, home_id);
    super::settled_events(&tier_md_path(pool, home_id, tier.tier_index), &home, || {
        sample_tier_events(pool, home_id, tier)
    })
}

pub fn all_extra_tier_events(pool: &str, set: &ParitySet) -> Result<BTreeMap<String, Vec<u64>>> {
    let mut out = BTreeMap::new();
    for tier in &set.extra_tiers {
        out.insert(tier.md_uuid.clone(), tier_events(pool, &set.home_id, tier)?);
    }
    Ok(out)
}

/// The running array is this tier's own, built from its recorded mappings.
pub fn verify_tier_identity(pool: &str, home_id: &str, tier: &ParityTier) -> Result<()> {
    let dev = tier_md_path(pool, home_id, tier.tier_index);
    let detail = command("mdadm", &["--detail", &dev])?;
    let name = |pm: &ParityMember| tier_dm_name(pool, &pm.member_guid, home_id, tier.tier_index);
    super::super::guard::validate_md_components(
        &dev,
        &detail,
        Some(&tier.md_uuid),
        &tier.members.iter().map(name).collect(),
    )?;
    for pm in &tier.members {
        require(
            super::super::guard::verify_dm_identity(&name(pm), Some(&pm.dm_uuid), None)?,
            "tier dm-integrity mapping identity mismatch",
        )?;
    }
    Ok(())
}

pub fn verify_tier_healthy(
    pool: &str,
    home_id: &str,
    tier: &ParityTier,
    examine: bool,
    checking: bool,
) -> Result<()> {
    let md = super::md_dir(&tier_md_path(pool, home_id, tier.tier_index))?;
    let field = |key: &str| super::md_field(&md, key);
    let slots: Vec<Option<(String, &str)>> = tier
        .members
        .iter()
        .map(|m| {
            let name = tier_dm_name(pool, &m.member_guid, home_id, tier.tier_index);
            (!m.absent.0).then_some((name, &*m.dm_uuid))
        })
        .collect();
    let level = match tier.kind {
        TierKind::Raid5Ppl => "raid5",
        TierKind::Raid1Mirror => "raid1",
    };
    super::all_in_place(&md, level, &tier.md_uuid, slots)?;
    check_sync(|policy| tier_protects(tier, policy), field, checking)?;
    if !checking {
        for pm in tier.members.iter().filter(|m| !m.absent.0) {
            let dm = tier_dm_name(pool, &pm.member_guid, home_id, tier.tier_index);
            super::verify_checksums(&dm)?;
        }
    }
    if examine {
        tier_events(pool, home_id, tier)?;
    }
    Ok(())
}

/// Whether a write that was cut off may have left older files wrong. A mirror
/// has no parity that could be.
fn torn_without_log(tier: &ParityTier, headers: &[&str]) -> bool {
    tier.kind == TierKind::Raid5Ppl
        && headers
            .iter()
            .any(|out| !parse_tier_member_examine(out, tier.kind).is_ok_and(|m| m.has_ppl))
}

/// Assemble a single extra tier (`tier_index >= 1`) without mounting Btrfs.
/// Returns `Ok(true)` if degraded (RO required), `Ok(false)` if clean full-width,
/// or `Err` if the tier cannot assemble (e.g., 2+ disks missing in this tier).
/// A `closed` one is not written to, not even by md itself.
pub fn assemble_extra_tier(
    pool: &str,
    home_id: &str,
    tier: &ParityTier,
    marks: Option<&Marks>,
    present_members: &[Member],
    want_ro: bool,
    closed: bool,
) -> Result<bool> {
    let md_dev = tier_md_path(pool, home_id, tier.tier_index);
    if Path::new(&md_dev).try_exists().map_err(unavailable)? {
        if !want_ro && verify_tier_healthy(pool, home_id, tier, false, false).is_ok() {
            return Ok(false);
        }
        return Ok(true);
    }
    let mut dm_paths = Vec::new();
    let mut volumes = Vec::new();
    let mut opened_names = Vec::new();
    let close_opened = |names: &[String]| {
        for n in names {
            let _ = super::super::guard::verified_dm_close(n, None, None);
        }
    };
    for pm in &tier.members {
        let Some(member) = present_members
            .iter()
            .find(|m| m.records_guid == pm.member_guid)
        else {
            continue;
        };
        let lv = tier_lv_path(pool, member, home_id, tier.tier_index);
        if !Path::new(&lv).try_exists().map_err(unavailable)? {
            continue;
        }
        let actual_lv_uuid = lvm_on(member, "lvs", &["--noheadings", "-o", "lv_uuid", &lv])?
            .trim()
            .to_owned();
        if actual_lv_uuid != pm.lv_uuid {
            close_opened(&opened_names);
            return Err(invalid("tier member LV UUID mismatch"));
        }
        let name = tier_dm_name(pool, &pm.member_guid, home_id, tier.tier_index);
        if checksums::is_broken(&name) {
            continue;
        }
        let mapper = format!("/dev/mapper/{name}");
        if !Path::new(&mapper).try_exists().map_err(unavailable)? {
            if let Err(e) = checksums::open_marked(&lv, &name, marks) {
                close_opened(&opened_names);
                return Err(e);
            }
            opened_names.push(name.clone());
        }
        let actual_dm_uuid = command(
            "dmsetup",
            &["info", "-c", "--noheadings", "-o", "uuid", &name],
        )?
        .trim()
        .to_owned();
        if actual_dm_uuid != pm.dm_uuid {
            close_opened(&opened_names);
            return Err(invalid("tier member dm-integrity UUID mismatch"));
        }
        dm_paths.push(mapper);
        volumes.push(Volume {
            disk: member.clone(),
            path: lv,
            name,
            marks: marks.cloned(),
        });
    }
    if let Err(e) = checksums::settle(&volumes) {
        close_opened(&opened_names);
        return Err(e);
    }
    dm_paths.retain(|path| !checksums::is_broken(&path["/dev/mapper/".len()..]));
    if dm_paths.is_empty() {
        return Err(invalid("no present members for extra parity tier"));
    }
    let mut per_member_out = Vec::with_capacity(dm_paths.len());
    for p in &dm_paths {
        match command("mdadm", &["--examine", p]) {
            Ok(out) => per_member_out.push(out),
            Err(_) => {
                close_opened(&opened_names);
                return Err(invalid("unreadable md header on extra parity tier"));
            }
        }
    }
    let refs: Vec<&str> = per_member_out.iter().map(String::as_str).collect();
    let decision = classify_tier_examine(
        tier.kind,
        &tier.md_uuid,
        tier.data_offset_sectors,
        tier.members.len() as u32,
        &refs,
    );
    match decision {
        ExamineDecision::CleanFullWidth => {
            let mut args: Vec<&str> = vec!["--assemble", &md_dev, "--uuid", &tier.md_uuid];
            args.extend(closed.then_some("--readonly"));
            for p in &dm_paths {
                args.push(p);
            }
            command("mdadm", &args)?;
            let _ = command("btrfs", &["device", "scan", &md_dev]);
            let md = super::md_dir(&md_dev)?;
            Ok(want_ro || !tier_protects(tier, &super::md_field(&md, "consistency_policy")?))
        }
        ExamineDecision::CleanDegraded => {
            let mut args: Vec<&str> = vec!["--assemble", "--run", &md_dev, "--uuid", &tier.md_uuid];
            args.extend(closed.then_some("--readonly"));
            for p in &dm_paths {
                args.push(p);
            }
            command("mdadm", &args)?;
            let _ = command("btrfs", &["device", "scan", &md_dev]);
            Ok(want_ro || clean(&tier.members) != ExamineDecision::CleanDegraded)
        }
        ExamineDecision::DirtyDegradedOffline
            if present(&tier.members) < tier.members.len() && !torn_without_log(tier, &refs) =>
        {
            let mut args: Vec<&str> = vec!["--assemble", "--run", &md_dev, "--uuid", &tier.md_uuid];
            args.extend(closed.then_some("--readonly"));
            args.extend(dm_paths.iter().map(String::as_str));
            command("mdadm", &args)?;
            let _ = command("btrfs", &["device", "scan", &md_dev]);
            Ok(true)
        }
        ExamineDecision::DirtyFullWidth => {
            let mut args: Vec<&str> = vec!["--assemble", &md_dev, "--uuid", &tier.md_uuid];
            args.extend(closed.then_some("--readonly"));
            for p in &dm_paths {
                args.push(p);
            }
            command("mdadm", &args)?;
            let _ = command("btrfs", &["device", "scan", &md_dev]);
            Ok(true)
        }
        ExamineDecision::DirtyDegradedOffline | ExamineDecision::AmbiguousOffline => {
            close_opened(&opened_names);
            if decision == ExamineDecision::DirtyDegradedOffline && torn_without_log(tier, &refs) {
                super::rebuild::note_dirty(pool, home_id, true);
            }
            let slot_of = |path: &String| {
                tier.members.iter().position(|pm| {
                    let name = tier_dm_name(pool, &pm.member_guid, home_id, tier.tier_index);
                    *path == format!("/dev/mapper/{name}")
                })
            };
            let headers: Option<Vec<_>> = dm_paths
                .iter()
                .zip(&refs)
                .map(|(path, out)| {
                    Some((
                        slot_of(path)?,
                        parse_tier_member_examine(out, tier.kind).ok()?,
                    ))
                })
                .collect();
            if headers.as_ref().is_some_and(|h| super::all_stopped(h, 1)) {
                super::session::note_stopped_together(pool, home_id);
            }
            if let Some(slots) = headers.and_then(|headers| {
                super::left_behind(
                    &tier.members,
                    &tier.md_uuid,
                    tier.data_offset_sectors,
                    1,
                    &headers,
                )
            }) {
                super::session::note_behind(pool, home_id, &tier.members, &slots);
            }
            Err(invalid("extra parity tier failed examine gate"))
        }
    }
}

/// Attempt read-only degraded salvage mount when >= 1 tier of a spanned parity home
/// is completely offline (e.g., 2 disks lost in one tier) while >= 1 other tier is online.
/// Because metadata/system are `RAID1` across tiers, surviving tiers mount `ro,degraded,rescue=nologreplay`.
pub fn mount_spanned_salvage(pool: &str, set: &ParitySet, online_dev: &str) -> Result<()> {
    let dir = mount_path(pool, &set.home_id);
    if mounted(&dir, &set.fs_uuid, 5)? {
        let _ = command("mount", &["-o", "remount,ro", &dir]);
        return Ok(());
    }
    super::super::activation::mount_point(&dir)?;
    command(
        "mount",
        &[
            "-t",
            "btrfs",
            "-o",
            "ro,degraded,rescue=nologreplay,nodev,nosuid,noexec",
            online_dev,
            &dir,
        ],
    )?;
    Ok(())
}

/// Attempt tier-independent read-only degraded salvage by assembling any surviving
/// extra tiers (used when Tier 0 itself is offline, e.g., 2 disks dead in Tier 0).
pub fn try_salvage_extra_tiers(
    pool: &str,
    set: &ParitySet,
    present_members: &[Member],
) -> Result<bool> {
    if !set.is_spanned() {
        return Ok(false);
    }
    let mut online_dev = None;
    let closed = super::session::unread(pool, &set.home_id);
    for tier in &set.extra_tiers {
        if assemble_extra_tier(
            pool,
            &set.home_id,
            tier,
            set.marks.as_ref(),
            present_members,
            true,
            closed,
        )
        .is_ok()
        {
            let md = tier_md_path(pool, &set.home_id, tier.tier_index);
            let _ = command("btrfs", &["device", "scan", &md]);
            online_dev.get_or_insert(md);
        }
    }
    if let Some(dev) = online_dev {
        mount_spanned_salvage(pool, set, &dev)?;
        return Ok(true);
    }
    Ok(false)
}

/// Open existing dm-integrity mappings for an interrupted expand job and assemble its md array
/// WITHOUT ever falling back to `mdadm --create` on a possibly live tier.
pub fn assemble_expand_tier_existing(
    pool: &str,
    job: &ParityExpandJob,
    members: &[Member],
) -> Result<(String, u64)> {
    require(
        !job.proved_members.is_empty(),
        "cannot assemble expand tier with no proved members",
    )?;
    let md_dev = tier_md_path(pool, &job.home_id, job.tier_index);
    let mut mappers = Vec::with_capacity(job.proved_members.len());
    for pm in &job.proved_members {
        let member = members
            .iter()
            .find(|m| m.records_guid == pm.member_guid)
            .ok_or_else(|| invalid("missing member disk for expand tier assembly"))?;
        let lv = tier_lv_path(pool, member, &job.home_id, job.tier_index);
        let actual_lv_uuid = lvm_on(member, "lvs", &["--noheadings", "-o", "lv_uuid", &lv])?
            .trim()
            .to_owned();
        require(
            actual_lv_uuid == pm.lv_uuid,
            "expand tier LV UUID mismatch during pre-mount reconciliation",
        )?;
        let dm = tier_dm_name(pool, &pm.member_guid, &job.home_id, job.tier_index);
        let mapper = format!("/dev/mapper/{dm}");
        if !Path::new(&mapper).try_exists().map_err(unavailable)? {
            checksums::open(&lv, &dm)?;
        }
        let actual_dm_uuid = command(
            "dmsetup",
            &["info", "-c", "--noheadings", "-o", "uuid", &dm],
        )?
        .trim()
        .to_owned();
        require(
            actual_dm_uuid == pm.dm_uuid,
            "expand tier dm-integrity UUID mismatch during pre-mount reconciliation",
        )?;
        checksums::settle(&[Volume {
            disk: member.clone(),
            path: lv,
            name: dm,
            marks: None,
        }])?;
        mappers.push(mapper);
    }
    if !Path::new(&md_dev).try_exists().map_err(unavailable)? {
        let mut args: Vec<&str> = vec!["--assemble", &md_dev];
        if let Some(ref want_uuid) = job.md_uuid {
            args.push("--uuid");
            args.push(want_uuid);
        }
        for m in &mappers {
            args.push(m);
        }
        command("mdadm", &args)?;
    }
    let detail = command("mdadm", &["--detail", "--export", &md_dev])?;
    let _ = command("btrfs", &["device", "scan", &md_dev]);
    let md_uuid = detail
        .lines()
        .find_map(|l| l.strip_prefix("MD_UUID="))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| unavailable("missing MD_UUID on assembled expand tier"))?
        .to_owned();
    if let Some(ref want) = job.md_uuid {
        require(
            want == &md_uuid,
            "assembled expand tier md UUID does not match job",
        )?;
    }
    let examine = command("mdadm", &["--examine", &mappers[0]])?;
    let parsed = parse_tier_member_examine(&examine, job.kind)?;
    Ok((md_uuid, parsed.data_offset_sectors))
}

/// Erasing a large volume takes hours. `on_wipe` hears every second how many
/// bytes are done and ends it with an error.
fn format_tier_member(
    lv_path: &str,
    journal_bytes: u64,
    mut on_wipe: impl FnMut(u64) -> Result<()>,
) -> Result<()> {
    let failed = |e: String| {
        crate::operation::Refusal(
            "smart-provider-failed",
            format!("integritysetup format {lv_path}: {}", e.trim()),
        )
    };
    let mut format = std::process::Command::new("integritysetup")
        .args(["format", "--batch-mode", "--progress-json"])
        .args(["--progress-frequency", "1", "--integrity", "crc32c"])
        .args(["--sector-size", "4096", "--journal-size"])
        .args([&journal_bytes.to_string(), "--interleave-sectors"])
        .args([&super::interleave_sectors(lv_path), lv_path])
        .env("LC_ALL", "C")
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| failed(e.to_string()))?;
    let mut ended = Ok(());
    for line in format
        .stdout
        .take()
        .into_iter()
        .flat_map(|out| std::io::BufReader::new(out).lines())
    {
        let line = line.unwrap_or_default();
        let done = serde_json::from_str::<serde_json::Value>(&line)
            .ok()
            .and_then(|l| l["device_bytes"].as_str()?.parse().ok());
        if ended.is_ok()
            && let Some(done) = done
        {
            ended = on_wipe(done);
            if ended.is_err() {
                // It then removes its temporary mapping, and reports success.
                let _ = rustix::process::kill_process(
                    rustix::process::Pid::from_child(&format),
                    rustix::process::Signal::INT,
                );
            }
        }
    }
    let output = format
        .wait_with_output()
        .map_err(|e| failed(e.to_string()))?;
    if ended.is_err() {
        super::super::guard::close_unfinished_format(lv_path)?;
        return ended;
    }
    if !output.status.success() {
        return Err(failed(String::from_utf8_lossy(&output.stderr).into()));
    }
    Ok(())
}

/// Takes the space for a member of an extra tier.
pub(in crate::storage::smart_pools) fn create_tier_volume(
    pool: &str,
    member: &Member,
    home_id: &str,
    tier_index: u32,
    bytes: u64,
) -> Result<()> {
    let tag = tier_lv_tag(home_id, tier_index);
    let name = tier_lv_name(home_id, tier_index);
    let size = format!("{bytes}B");
    super::super::linux::mutate_pv(
        member,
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
            &tag,
            "-n",
            &name,
            "-L",
            &size,
            &vg(pool, member),
        ],
    )
}

/// Provision (or resume) a single member LV + dm-integrity + resumable O_DIRECT zero-proof
/// for an extra tier (`tier_index >= 1`).
#[allow(clippy::too_many_arguments)]
pub fn provision_and_prove_tier_member(
    pool: &str,
    member: &Member,
    home_id: &str,
    tier_index: u32,
    member_bytes: u64,
    journal_bytes: u64,
    marks: Option<&Marks>,
    front: Option<u64>,
    existing_progress: Option<ZeroProofProgress>,
    on_wipe: impl FnMut(u64) -> Result<()>,
    mut on_range: impl FnMut(&ZeroProofProgress) -> Result<()>,
) -> Result<ParityMember> {
    require(
        tier_index >= 1,
        "extra tier provisioning requires tier_index >= 1",
    )?;
    require(
        journal_bytes == DEFAULT_JOURNAL_BYTES || journal_bytes == COMPACT_JOURNAL_BYTES,
        "unsupported dm-integrity journal size",
    )?;
    let lv_tag = tier_lv_tag(home_id, tier_index);
    let lv_path = tier_lv_path(pool, member, home_id, tier_index);
    let name = tier_dm_name(pool, &member.records_guid, home_id, tier_index);
    let mapper = format!("/dev/mapper/{name}");

    let lv_exists = Path::new(&lv_path).try_exists().map_err(unavailable)?;
    let (adopt_lv, already_formatted) = if lv_exists {
        let cur_uuid = lvm_on(member, "lvs", &["--noheadings", "-o", "lv_uuid", &lv_path])?
            .trim()
            .to_owned();
        let tags = lvm_on(member, "lvs", &["--noheadings", "-o", "lv_tags", &lv_path])?;
        let tag_matches = tags.split(',').any(|t| t.trim() == lv_tag);
        let prog_matches = existing_progress
            .as_ref()
            .is_some_and(|p| p.lv_uuid == cur_uuid);
        require(
            tag_matches || prog_matches,
            &format!("refusing to overwrite unexplained pre-existing tier LV '{lv_path}'"),
        )?;
        let size = lvm_on(
            member,
            "lvs",
            &[
                "--noheadings",
                "--units",
                "b",
                "--nosuffix",
                "-o",
                "lv_size",
                &lv_path,
            ],
        )?;
        let wanted = member_bytes.saturating_add(journal_bytes);
        // LVM rounds up to whole extents.
        require(
            size.trim().parse().is_ok_and(|size: u64| {
                (wanted..wanted + super::super::placement::EXTENT).contains(&size)
            }),
            &format!("the volume '{lv_path}' of an earlier attempt has another size"),
        )?;
        let formatted = existing_progress
            .as_ref()
            .is_some_and(|p| p.lv_uuid == cur_uuid && p.size_bytes > 0);
        (true, formatted)
    } else {
        (false, false)
    };
    if !adopt_lv {
        require(
            !Path::new(&mapper).try_exists().map_err(unavailable)?,
            &format!("refusing to close unexplained pre-existing tier mapper '{mapper}'"),
        )?;
        let bytes = member_bytes.saturating_add(journal_bytes);
        create_tier_volume(pool, member, home_id, tier_index, bytes)?;
    }

    let lv_uuid = lvm_on(member, "lvs", &["--noheadings", "-o", "lv_uuid", &lv_path])?
        .trim()
        .to_owned();
    if front.is_some() {
        return super::prepare_volume(
            member,
            &lv_path,
            &name,
            lv_uuid,
            journal_bytes,
            marks,
            front,
            None,
            |_| Ok(()),
        );
    }
    if !already_formatted {
        if Path::new(&mapper).try_exists().map_err(unavailable)? {
            command("integritysetup", &["close", &name])?;
        }
        super::super::guard::close_unfinished_format(&lv_path)?;
        format_tier_member(&lv_path, journal_bytes, on_wipe)?;
        std::fs::File::open(&lv_path)
            .and_then(|f| f.sync_all())
            .map_err(unavailable)?;
        command("blockdev", &["--flushbufs", &lv_path])?;
    }
    if !Path::new(&mapper).try_exists().map_err(unavailable)? {
        checksums::open_marked(&lv_path, &name, marks)?;
    }
    let dm_uuid = command(
        "dmsetup",
        &["info", "-c", "--noheadings", "-o", "uuid", &name],
    )?
    .trim()
    .to_owned();
    let provided_data_sectors: u64 = command("blockdev", &["--getsz", &mapper])?
        .trim()
        .parse()
        .map_err(invalid)?;

    let mut progress = resolve_zero_proof_progress(
        already_formatted,
        &lv_uuid,
        &dm_uuid,
        provided_data_sectors.saturating_mul(512),
        existing_progress,
    );
    if !progress.verified {
        verify_zero_odirect_ranged(
            &mapper,
            &mut progress,
            ZERO_PROOF_RANGE_BYTES,
            &mut on_range,
        )?;
    }

    Ok(ParityMember {
        absent: Default::default(),
        member_guid: member.records_guid.clone(),
        lv_uuid,
        dm_uuid,
        provided_data_sectors,
        sector_size: 4096,
        tag_size: 4,
        journal_size: journal_bytes,
        verified: true,
    })
}

/// Create the new tier's `md` array (`Raid5Ppl` or `Raid1Mirror`) after full zero-proof.
pub fn create_extra_tier_array(pool: &str, job: &ParityExpandJob) -> Result<(String, u64)> {
    let md_dev = tier_md_path(pool, &job.home_id, job.tier_index);
    let mappers: Vec<String> = job
        .proved_members
        .iter()
        .map(|pm| {
            format!(
                "/dev/mapper/{}",
                tier_dm_name(pool, &pm.member_guid, &job.home_id, job.tier_index)
            )
        })
        .collect();
    if !Path::new(&md_dev).try_exists().map_err(unavailable)? {
        let mut assembled = false;
        if let Some(ref want_uuid) = job.md_uuid {
            let mut args: Vec<&str> = vec!["--assemble", &md_dev, "--uuid", want_uuid];
            for m in &mappers {
                args.push(m);
            }
            if command("mdadm", &args).is_ok()
                && Path::new(&md_dev).try_exists().map_err(unavailable)?
            {
                assembled = true;
            }
        }
        if !assembled {
            let n_str = mappers.len().to_string();
            let mut args: Vec<String> = match job.kind {
                TierKind::Raid5Ppl => vec![
                    "--create".into(),
                    md_dev.clone(),
                    "--run".into(),
                    "--metadata=1.2".into(),
                    "--level=5".into(),
                    format!("--raid-devices={n_str}"),
                    "--chunk=128".into(),
                    "--consistency-policy=ppl".into(),
                    "--assume-clean".into(),
                ],
                TierKind::Raid1Mirror => vec![
                    "--create".into(),
                    md_dev.clone(),
                    "--run".into(),
                    "--metadata=1.2".into(),
                    "--level=1".into(),
                    "--raid-devices=2".into(),
                    "--bitmap=internal".into(),
                    "--assume-clean".into(),
                ],
            };
            args.extend(mappers.iter().cloned());
            let refs: Vec<&str> = args.iter().map(String::as_str).collect();
            command("mdadm", &refs)?;
        }
    }
    let detail = command("mdadm", &["--detail", "--export", &md_dev])?;
    let md_uuid = detail
        .lines()
        .find_map(|l| l.strip_prefix("MD_UUID="))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| unavailable("missing MD_UUID on extra parity tier"))?
        .to_owned();
    if job.kind == TierKind::Raid5Ppl {
        let disks = job.proved_members.iter().map(|m| m.member_guid.as_str());
        // Created with the log, every disk has room for it when it is needed.
        super::protection::Group {
            journal: None,
            pool,
            home: &job.home_id,
            layout: &[],
            md: md_dev.clone(),
            uuid: &md_uuid,
            devices: mappers.iter().cloned().zip(disks).collect(),
            lost: 0,
            spare: 1,
            chunk_bytes: super::RAID5_CHUNK_BYTES,
            want: "bitmap",
        }
        .switch()?;
    }
    // A new array has no file system yet.
    let _ = command("btrfs", &["device", "scan", &md_dev]);
    let examine = command("mdadm", &["--examine", &mappers[0]])?;
    let parsed = parse_tier_member_examine(&examine, job.kind)?;
    Ok((md_uuid, parsed.data_offset_sectors))
}

/// Find the Btrfs `devid` assigned to `md_dev` inside `mount_dir` by parsing `btrfs device usage -b`.
pub fn find_btrfs_devid(mount_dir: &str, md_dev: &str) -> Result<Option<u64>> {
    let want = std::fs::canonicalize(md_dev)
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|_| md_dev.to_owned());
    let out = command("btrfs", &["device", "usage", "-b", mount_dir])?;
    for line in out.lines() {
        let t = line.trim();
        if let Some((dev_part, rest)) = t.split_once(", ID:") {
            let dev_path = dev_part.trim();
            let real = std::fs::canonicalize(dev_path)
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_else(|_| dev_path.to_owned());
            if real == want {
                let id_str = rest.split_whitespace().next().unwrap_or("");
                if let Ok(devid) = id_str.parse::<u64>() {
                    return Ok(Some(devid));
                }
            }
        }
    }
    Ok(None)
}

/// Verify that Btrfs metadata and system chunks are in `RAID1` (no `DUP` or `single` chunks left).
pub fn verify_metadata_raid1(mount_dir: &str) -> Result<()> {
    let out = command("btrfs", &["filesystem", "usage", "-b", mount_dir])?;
    let has_meta_r1 = out.lines().any(|l| l.trim().starts_with("Metadata,RAID1:"));
    let has_sys_r1 = out.lines().any(|l| l.trim().starts_with("System,RAID1:"));
    let bad_meta = out.lines().any(|l| {
        let t = l.trim();
        t.starts_with("Metadata,DUP:")
            || t.starts_with("Metadata,single:")
            || t.starts_with("System,DUP:")
            || t.starts_with("System,single:")
    });
    require(
        has_meta_r1 && has_sys_r1 && !bad_meta,
        "spanned parity filesystem metadata/system must be RAID1 across tiers",
    )
}

/// Attach `md_dev` to the mounted spanning Btrfs filesystem, convert metadata & system to `RAID1`
/// across tiers, sync, and return the assigned `devid`.
pub fn attach_tier_to_btrfs(
    mount_dir: &str,
    md_dev: &str,
    job: &mut ParityExpandJob,
    mut on_job: impl FnMut(&ParityExpandJob) -> Result<()>,
) -> Result<u64> {
    let devid = match find_btrfs_devid(mount_dir, md_dev)? {
        Some(existing) => existing,
        None => {
            keep::take_tail(mount_dir)?;
            command("btrfs", &["device", "add", "-f", md_dev, mount_dir]).inspect_err(|_| {
                if let Err(e) = keep::fill_device(mount_dir, true) {
                    tracing::warn!(%mount_dir, %e, "no room kept for another tier");
                }
            })?;
            command("btrfs", &["filesystem", "sync", mount_dir])?;
            find_btrfs_devid(mount_dir, md_dev)?
                .ok_or_else(|| unavailable("added tier device missing from btrfs device usage"))?
        }
    };
    job.devid = Some(devid);
    job.phase = ParityExpandPhase::ConvertingMetadata;
    on_job(job)?;

    // Ensure metadata and system chunks are mirrored across distinct tiers (RAID1).
    // On a full first tier the last chunk can miss its room until the ones before it are gone.
    for _ in 0..3 {
        if verify_metadata_raid1(mount_dir).is_ok() {
            break;
        }
        if let Err(e) = command(
            "btrfs",
            &[
                "balance",
                "start",
                "-mconvert=raid1,soft",
                "-sconvert=raid1,soft",
                "-f",
                mount_dir,
            ],
        ) {
            tracing::warn!(%mount_dir, %e, "records not all copied to the new tier yet");
        }
        command("btrfs", &["filesystem", "sync", mount_dir])?;
    }
    verify_metadata_raid1(mount_dir)?;
    if let Err(e) = super::super::compact::make_room(mount_dir) {
        tracing::warn!(%mount_dir, %e, "little room for records on the first tier");
    }
    job.phase = ParityExpandPhase::Committing;
    on_job(job)?;
    Ok(devid)
}

/// Parse per-device allocated (total - unallocated) and unallocated bytes from `btrfs device usage -b`.
pub fn parse_device_usage_allocated(usage_out: &str) -> Result<BTreeMap<String, (u64, u64)>> {
    let mut out = BTreeMap::new();
    let mut cur_dev: Option<String> = None;
    let mut cur_size: Option<u64> = None;
    for line in usage_out.lines() {
        let t = line.trim();
        if t.starts_with('/') && t.contains(", ID:") {
            cur_dev = t
                .split(',')
                .next()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            cur_size = None;
        } else if let Some(rest) = t.strip_prefix("Device size:") {
            cur_size = rest.trim().trim_end_matches('B').trim().parse::<u64>().ok();
        } else if let Some(rest) = t.strip_prefix("Unallocated:")
            && let (Some(dev), Some(size)) = (cur_dev.take(), cur_size.take())
        {
            let unalloc = rest
                .trim()
                .trim_end_matches('B')
                .trim()
                .parse::<u64>()
                .map_err(invalid)?;
            let alloc = size.saturating_sub(unalloc);
            out.insert(dev, (alloc, unalloc));
        }
    }
    require(!out.is_empty(), "empty btrfs device usage output")?;
    Ok(out)
}

/// Pure ENOSPC preflight for evacuating an extra tier (`tier_index >= 1`).
/// Ensures remaining tiers have enough unallocated space to absorb all allocated chunks
/// of the target tier plus a 512 MiB safety margin (and >= 2 tiers with metadata headroom
/// if remaining tiers >= 2).
pub fn preflight_evacuate_space(
    target_allocated: u64,
    remaining_unallocated: &[u64],
) -> Result<()> {
    const SAFETY_RESERVE: u64 = 512 << 20;
    require(
        !remaining_unallocated.is_empty(),
        "cannot evacuate the only remaining tier",
    )?;
    let total_rem: u64 = remaining_unallocated
        .iter()
        .copied()
        .fold(0u64, u64::saturating_add);
    require(
        total_rem >= target_allocated.saturating_add(SAFETY_RESERVE),
        "not enough free space on remaining tiers to evacuate this tier safely",
    )?;
    if remaining_unallocated.len() >= 2 {
        let mut sorted = remaining_unallocated.to_vec();
        sorted.sort_unstable_by(|a, b| b.cmp(a));
        require(
            sorted[1] >= (256 << 20),
            "remaining tiers lack metadata RAID1 headroom on at least two tiers",
        )?;
    }
    Ok(())
}

/// Reuse saved zero-proof progress ONLY when the LV was already formatted and its `lv_uuid` matches.
/// If the LV was reformatted (or replaced with a different `lv_uuid`), start zero-proof fresh.
pub(crate) fn resolve_zero_proof_progress(
    already_formatted: bool,
    lv_uuid: &str,
    dm_uuid: &str,
    size_bytes: u64,
    existing_progress: Option<ZeroProofProgress>,
) -> ZeroProofProgress {
    existing_progress
        .filter(|p| already_formatted && p.lv_uuid == lv_uuid)
        .unwrap_or(ZeroProofProgress {
            lv_uuid: lv_uuid.to_owned(),
            dm_uuid: dm_uuid.to_owned(),
            size_bytes,
            wiped: size_bytes,
            next_offset: 0,
            verified: false,
            front: None,
        })
}

/// Run the ENOSPC preflight for evacuating an extra tier before fencing SMB writers or persisting a job.
pub fn check_evacuate_preflight(
    pool: &str,
    set: &ParitySet,
    tier_index: u32,
    mount_dir: &str,
) -> Result<()> {
    require(
        tier_index >= 1,
        "Tier 0 is the primary tier and cannot be evacuated; only extra tiers (tier >= 1) can be removed",
    )?;
    let md_dev = tier_md_path(pool, &set.home_id, tier_index);
    let usage = command("btrfs", &["device", "usage", "-b", mount_dir])?;
    let parsed = parse_device_usage_allocated(&usage)?;
    let target_real = std::fs::canonicalize(&md_dev)
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|_| md_dev.clone());
    let mut target_alloc = None;
    let mut remaining_unalloc = Vec::new();
    for (dev, (alloc, unalloc)) in parsed {
        let real = std::fs::canonicalize(&dev)
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or(dev);
        if real == target_real {
            target_alloc = Some(alloc);
        } else {
            remaining_unalloc.push(unalloc);
        }
    }
    let target_allocated =
        target_alloc.ok_or_else(|| unavailable("target tier device not present in btrfs"))?;
    preflight_evacuate_space(target_allocated, &remaining_unalloc)?;
    keep::require_room_to_move(mount_dir)
}

/// Evacuate an extra tier (`tier_index >= 1`) from a mounted spanned parity filesystem.
/// Caller MUST hold the maintenance writer fence before calling.
pub fn evacuate_extra_tier_from_btrfs(
    pool: &str,
    set: &ParitySet,
    job: &mut ParityEvacuateJob,
    mount_dir: &str,
    mut on_job: impl FnMut(&ParityEvacuateJob) -> Result<()>,
) -> Result<()> {
    require(
        job.tier_index >= 1,
        "Tier 0 is the primary tier and cannot be evacuated; only extra tiers (tier >= 1) can be removed",
    )?;
    let md_dev = tier_md_path(pool, &set.home_id, job.tier_index);
    let usage = command("btrfs", &["device", "usage", "-b", mount_dir])?;
    let parsed = parse_device_usage_allocated(&usage)?;
    let target_real = std::fs::canonicalize(&md_dev)
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|_| md_dev.clone());
    let mut target_alloc = None;
    let mut remaining_unalloc = Vec::new();
    for (dev, (alloc, unalloc)) in parsed {
        let real = std::fs::canonicalize(&dev)
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or(dev);
        if real == target_real {
            target_alloc = Some(alloc);
        } else {
            remaining_unalloc.push(unalloc);
        }
    }
    if let Some(alloc) = target_alloc {
        preflight_evacuate_space(alloc, &remaining_unalloc)?;
        // If returning to a single tier (2 -> 1), convert metadata & system back to DUP before remove.
        if remaining_unalloc.len() == 1 {
            job.phase = ParityEvacuatePhase::ConvertingMetadata;
            on_job(job)?;
            command(
                "btrfs",
                &[
                    "balance",
                    "start",
                    "-mconvert=dup",
                    "-sconvert=dup",
                    "-f",
                    mount_dir,
                ],
            )?;
            command("btrfs", &["filesystem", "sync", mount_dir])?;
        }
        job.phase = ParityEvacuatePhase::RemovingDevice;
        on_job(job)?;
        command("btrfs", &["device", "remove", &md_dev, mount_dir])?;
        command("btrfs", &["filesystem", "sync", mount_dir])?;
        if remaining_unalloc.len() == 1
            && let Err(e) = keep::fill_device(mount_dir, true)
        {
            tracing::warn!(%mount_dir, %e, "no room kept for another tier");
        }
    }
    job.phase = ParityEvacuatePhase::Committing;
    on_job(job)?;
    Ok(())
}

/// Tear down an already-removed (or aborted pre-add) extra tier's md array, dm-integrity mappings, and LVs.
pub fn cleanup_extra_tier_devices(
    pool: &str,
    home_id: &str,
    tier_index: u32,
    member_guids: &[String],
    members: &[Member],
) -> Result<()> {
    require(tier_index >= 1, "refusing to clean up primary Tier 0")?;
    let md_dev = tier_md_path(pool, home_id, tier_index);
    if Path::new(&md_dev).try_exists().map_err(unavailable)? {
        let _ = command("mdadm", &["--stop", &md_dev]);
    }
    let lv_name = tier_lv_name(home_id, tier_index);
    let mut removed = Ok(());
    for g in member_guids {
        let dm = tier_dm_name(pool, g, home_id, tier_index);
        let mapper = format!("/dev/mapper/{dm}");
        if Path::new(&mapper).try_exists().map_err(unavailable)? {
            let _ = command("integritysetup", &["close", &dm]);
        }
        if let Some(m) = members.iter().find(|m| m.records_guid == *g) {
            let lv_path = tier_lv_path(pool, m, home_id, tier_index);
            if Path::new(&lv_path).try_exists().map_err(unavailable)? {
                let volume = format!("{}/{lv_name}", vg(pool, m));
                // A format that was killed still holds it.
                let gone = super::super::guard::close_unfinished_format(&lv_path).and_then(|()| {
                    super::super::linux::mutate_pv(m, "lvremove", &["-y", "-f", &volume])
                });
                removed = removed.and(gone.map(drop));
            }
        }
    }
    removed
}

/// Verify all extra-tier dm-integrity mappings of a ParitySet are closed (used by ledger quarantine).
pub fn verify_extra_tier_mappings_closed(pool: &str, set: &ParitySet) -> bool {
    set.extra_tiers.iter().all(|t| {
        t.members.iter().all(|pm| {
            let dm = tier_dm_name(pool, &pm.member_guid, &set.home_id, t.tier_index);
            !Path::new(&format!("/dev/mapper/{dm}")).exists()
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raid1_mirror_tier_examine_accepts_clean_and_degraded_and_rejects_divergent() {
        let make = |role: u32, events: u64, state: &str, astate: &str| {
            format!(
                "Raid Level : raid1\n\
                 Array UUID : 11111111:22222222:33333333:44444444\n\
                 Raid Devices : 2\n\
                 Data Offset : 2048 sectors\n\
                 Device Role : Active device {role}\n\
                 Events : {events}\n\
                 State : {state}\n\
                 Array State : {astate}\n\
                 Internal Bitmap : 8 sectors from superblock\n"
            )
        };
        let a = make(0, 42, "clean", "AA");
        let b = make(1, 42, "clean", "AA");
        assert_eq!(
            classify_tier_examine(
                TierKind::Raid1Mirror,
                "11111111:22222222:33333333:44444444",
                2048,
                2,
                &[&a, &b]
            ),
            ExamineDecision::CleanFullWidth
        );
        // Single surviving mirror member -> CleanDegraded
        let deg = make(0, 42, "clean", "A.");
        assert_eq!(
            classify_tier_examine(
                TierKind::Raid1Mirror,
                "11111111:22222222:33333333:44444444",
                2048,
                2,
                &[&deg]
            ),
            ExamineDecision::CleanDegraded
        );
        // Divergent events -> AmbiguousOffline
        let stale = make(1, 40, "clean", "AA");
        assert_eq!(
            classify_tier_examine(
                TierKind::Raid1Mirror,
                "11111111:22222222:33333333:44444444",
                2048,
                2,
                &[&a, &stale]
            ),
            ExamineDecision::AmbiguousOffline
        );
    }

    #[test]
    fn evacuate_preflight_enforces_space_and_two_tier_metadata_headroom() {
        assert!(preflight_evacuate_space(1 << 30, &[2 << 30]).is_ok());
        assert!(preflight_evacuate_space(2 << 30, &[2 << 30]).is_err());
        // 2 remaining tiers: second tier lacks 256 MiB metadata RAID1 headroom -> refused!
        assert!(preflight_evacuate_space(1 << 30, &[4 << 30, 128 << 20]).is_err());
        assert!(preflight_evacuate_space(1 << 30, &[4 << 30, 512 << 20]).is_ok());
    }

    #[test]
    fn zero_proof_progress_only_reused_when_formatted_and_uuid_matches() {
        let saved = ZeroProofProgress {
            lv_uuid: "lv-old".into(),
            dm_uuid: "dm-old".into(),
            size_bytes: 1 << 30,
            wiped: 1 << 30,
            next_offset: 1 << 30,
            verified: true,
            front: None,
        };
        // Tag-matched LV with different lv_uuid (reformatted) -> MUST start fresh!
        let fresh =
            resolve_zero_proof_progress(false, "lv-new", "dm-new", 1 << 30, Some(saved.clone()));
        assert_eq!(fresh.lv_uuid, "lv-new");
        assert_eq!(fresh.next_offset, 0);
        assert!(!fresh.verified);

        // Even if already_formatted=true, mismatched lv_uuid MUST start fresh!
        let mismatch =
            resolve_zero_proof_progress(true, "lv-new", "dm-new", 1 << 30, Some(saved.clone()));
        assert_eq!(mismatch.lv_uuid, "lv-new");
        assert_eq!(mismatch.next_offset, 0);
        assert!(!mismatch.verified);

        // Already formatted + matching lv_uuid -> reuse saved progress.
        let reused = resolve_zero_proof_progress(true, "lv-old", "dm-old", 1 << 30, Some(saved));
        assert_eq!(reused.lv_uuid, "lv-old");
        assert_eq!(reused.next_offset, 1 << 30);
        assert!(reused.verified);
    }
}
