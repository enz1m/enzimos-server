//! Distributed parity engine (md RAID5 + PPL or RAID6 + bitmap over journaled dm-integrity).
//! Enforces O_DIRECT zero-proof, per-slot `mdadm --examine` verification, kmsg/sysfs scrub proof, read-only freeze on damage, and overlay rescue.

use super::checksums::{self, Marks, Volume};
use super::linux::{command, lvm_on, mounted};
use super::provision::vg;
use super::records::{Member, ParityMember, ParitySet, ParitySetState, present};
use super::{Result, invalid, require, unavailable};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::OpenOptions;
use std::io::{ErrorKind, Read};
use std::os::unix::fs::{FileExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

/// Default journal size (8 MiB, ≤ 16 sellable slices + 4 recovery reserve).
pub const DEFAULT_JOURNAL_BYTES: u64 = 8 << 20;
// 64 MiB interleave reduces head seeks compared to integritysetup's default.
pub(super) const INTERLEAVE_SECTORS: u64 = 128 << 10;
/// Smaller journal size for higher host-wide slice counts.
pub const COMPACT_JOURNAL_BYTES: u64 = 4 << 20;
/// Default resumable zero-proof range size (1 GiB).
pub const ZERO_PROOF_RANGE_BYTES: u64 = 1 << 30;
/// Default RAID5 chunk size (128 KiB).
pub const RAID5_CHUNK_BYTES: u64 = 128 << 10;
/// How long an array may show no progress before its work counts as stalled.
pub(super) const STALL_TIMEOUT: Duration = Duration::from_secs(30 * 60);

/// Changes as long as an array gets on with its check or rebuild. md updates
/// `sync_completed` only every few minutes on large disks, so what its members
/// have read and written counts too.
pub(super) fn progress(md: &str) -> Result<String> {
    let mut progress = reshape::sys(md, "sync_completed")?;
    if reshape::sys(md, "sync_action")? != "idle" {
        for member in std::fs::read_dir(rebuild::sysfs(md, "../slaves")?).map_err(unavailable)? {
            let stat = member.map_err(unavailable)?.path().join("stat");
            // One that is pulled out just now has nothing to add.
            let stat = std::fs::read_to_string(stat).unwrap_or_default();
            for field in stat.split_whitespace().take(7) {
                progress += " ";
                progress += field;
            }
        }
    }
    Ok(progress)
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum ParityCreatePhase {
    Provisioning,
    ArrayCreating,
    Committing,
    /// Given up. What was prepared is being removed.
    Removing,
}

/// The folder that a new parity set is made for.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct NewFolder {
    pub id: String,
    pub name: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ParityCreateJob {
    pub pool: String,
    pub home_id: String,
    pub members: Vec<String>,
    pub member_bytes: u64,
    pub journal_mib: u32,
    pub phase: ParityCreatePhase,
    pub progress: std::collections::BTreeMap<String, ZeroProofProgress>,
    pub proved_members: Vec<ParityMember>,
    pub md_uuid: Option<String>,
    pub fs_uuid: Option<String>,
    pub folder: Option<NewFolder>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum ParityAttachPhase {
    Creating,
    Committing,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ParityAttachJob {
    pub pool: String,
    pub home_id: String,
    pub fs_uuid: String,
    pub folder_id: String,
    pub folder_name: String,
    pub subvolume_id: Option<u64>,
    pub subvolume_uuid: Option<String>,
    pub phase: ParityAttachPhase,
}

/// Guarded rollback for an uncommitted Path A parity folder attach job.
/// Verifies that the target folder is NOT in `committed_layout`, verifies the exact parity
/// mount `fs_uuid`, and verifies recorded subvolume identity before deleting `f{folder_id}`.
pub(super) fn teardown_aborted_parity_attach(
    j: &super::journal::Journal,
    pool: &str,
    job: &ParityAttachJob,
    committed_layout: &super::Layout,
) -> Result<()> {
    require(
        !committed_layout
            .folders
            .iter()
            .any(|f| f.id == job.folder_id),
        "refusing parity attach teardown: folder is already committed in decided layout",
    )?;
    let set = committed_layout
        .parity_sets
        .iter()
        .find(|p| p.home_id == job.home_id && p.fs_uuid == job.fs_uuid)
        .ok_or_else(|| invalid("missing parity attach home"))?;
    session::validate(j, pool, set, || {
        let dir = mount_path(pool, &job.home_id);
        require(
            super::linux::mounted_rw(&dir, &job.fs_uuid)?,
            "refusing parity attach teardown while parity set is not mounted writable",
        )?;
        let subvol_path = format!("{dir}/f{}", job.folder_id);
        let Some((actual_id, actual_uuid)) = super::folders::identity(&subvol_path)? else {
            return Ok(());
        };
        if let (Some(exp_id), Some(exp_uuid)) = (job.subvolume_id, job.subvolume_uuid.as_deref()) {
            require(
                actual_id == exp_id && actual_uuid == exp_uuid,
                "refusing parity attach teardown: subvolume identity mismatch",
            )?;
        }
        command(
            "btrfs",
            &["subvolume", "delete", "--commit-after", &subvol_path],
        )?;
        command("btrfs", &["filesystem", "sync", &dir])?;
        Ok(())
    })
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ZeroProofProgress {
    pub lv_uuid: String,
    pub dm_uuid: String,
    pub size_bytes: u64,
    /// Bytes erased so far, where that can go on after an interruption.
    #[serde(default)]
    pub wiped: u64,
    /// Bytes read back so far. Reading starts when everything is erased.
    pub next_offset: u64,
    pub verified: bool,
    /// Where this ends, if the rest is erased while the volume is in use.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub front: Option<u64>,
}

impl ZeroProofProgress {
    fn erased(&self) -> bool {
        self.next_offset > 0 || self.verified || self.wiped == self.end()
    }

    fn end(&self) -> u64 {
        self.front.unwrap_or(self.size_bytes)
    }

    pub fn advance(&mut self, next_offset: u64) -> Result<()> {
        require(
            next_offset >= self.next_offset && next_offset <= self.end(),
            "invalid zero-proof progress offset",
        )?;
        self.next_offset = next_offset;
        self.verified = next_offset == self.end() && self.size_bytes > 0;
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExamineDecision {
    CleanFullWidth,
    CleanDegraded,
    DirtyFullWidth,
    DirtyDegradedOffline,
    AmbiguousOffline,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemberExamine {
    pub array_uuid: String,
    pub raid_devices: u32,
    pub data_offset_sectors: u64,
    pub device_role: u32,
    pub events: u64,
    pub state_clean: bool,
    pub state_dirty: bool,
    pub array_degraded: bool,
    /// Which slots this member still saw in use.
    pub active: Vec<bool>,
    pub has_ppl: bool,
    pub dual: bool,
    /// Not so after a change of the disks was given up.
    pub protected: bool,
    /// Holds a list of bad blocks, which can take the room of the log.
    pub listed: bool,
    /// Some blocks are on that list.
    pub bad: bool,
    /// What the array takes of this member after the data offset.
    pub used_sectors: Option<u64>,
}

/// Parse one single member's `mdadm --examine` output strictly.
/// Missing or unfamiliar State, missing Role, missing Events, or missing level-specific protection
/// returns Err so callers fail closed as AmbiguousOffline.
pub fn parse_member_examine(out: &str) -> Result<MemberExamine> {
    let m = parse_member_header(out)?;
    require(
        m.protected,
        "incomplete md header or wrong parity protection",
    )?;
    Ok(m)
}

/// Also accepts a header without any write protection, which is enough to read
/// the files and to replace a disk.
fn parse_member_header(out: &str) -> Result<MemberExamine> {
    let (level, m) = parse_header(out)?;
    require(
        matches!(level.as_str(), "raid5" | "raid6"),
        "incomplete md header or wrong parity protection",
    )?;
    Ok(m)
}

fn parse_header(out: &str) -> Result<(String, MemberExamine)> {
    let mut array_uuid = None;
    let mut raid_devices = None;
    let mut data_offset_sectors = None;
    let mut device_role = None;
    let mut events = None;
    let mut state_clean = false;
    let mut state_dirty = false;
    let mut state_seen = false;
    let mut array_state_raw: Option<String> = None;
    let mut has_ppl = false;
    let mut internal_bitmap = false;
    let mut level = None;
    let (mut plain, mut listed, mut bad) = (false, false, false);
    let (mut used, mut available) = (None, None);
    let sectors = |v: &str| v.split_whitespace().next()?.parse::<u64>().ok();

    for line in out.lines() {
        let t = line.trim();
        if let Some(v) = t.strip_prefix("Raid Level :") {
            level = Some(v.trim());
        } else if let Some(v) = t.strip_prefix("Feature Map :") {
            // 0x8 is set while a list of bad blocks is recorded.
            plain = matches!(v.trim(), "0x0" | "0x8");
            let features = v.trim().strip_prefix("0x");
            let features = features.and_then(|v| u32::from_str_radix(v, 16).ok());
            bad = features.is_none_or(|f| f & 8 != 0);
        } else if let Some(v) = t.strip_prefix("Used Dev Size :") {
            used = sectors(v);
        } else if let Some(v) = t.strip_prefix("Avail Dev Size :") {
            available = sectors(v);
        } else if t.starts_with("Bad Block Log :") {
            listed = true;
        } else if t.starts_with("Internal Bitmap :") {
            internal_bitmap = true;
        } else if let Some(v) = t.strip_prefix("Array UUID :") {
            array_uuid = Some(v.trim().to_owned());
        } else if let Some(v) = t.strip_prefix("Raid Devices :") {
            raid_devices = v.trim().parse::<u32>().ok();
        } else if let Some(v) = t.strip_prefix("Data Offset :") {
            data_offset_sectors = sectors(v);
        } else if let Some(v) = t.strip_prefix("Device Role :") {
            // e.g. "Active device 0"
            device_role = v
                .split_whitespace()
                .last()
                .and_then(|n| n.parse::<u32>().ok());
        } else if let Some(v) = t.strip_prefix("Events :") {
            events = v.trim().parse::<u64>().ok();
        } else if let Some(v) = t.strip_prefix("State :") {
            state_seen = true;
            match v.trim() {
                "clean" => state_clean = true,
                "active" => state_dirty = true,
                _ => return Err(invalid("unrecognized md member state")),
            }
        } else if let Some(v) = t.strip_prefix("Array State :") {
            let s = v.split_whitespace().next().unwrap_or("");
            array_state_raw = Some(s.to_owned());
        } else if t.starts_with("PPL :")
            || (t.starts_with("Consistency Policy :") && t.contains("ppl"))
        {
            has_ppl = true;
        }
    }

    let raid_devices = raid_devices.ok_or_else(|| invalid("missing Raid Devices"))?;
    let array_state = array_state_raw.ok_or_else(|| invalid("missing Array State"))?;
    require(
        array_state.len() == raid_devices as usize
            && array_state.chars().all(|c| c == 'A' || c == '.'),
        "malformed Array State in md examine header",
    )?;
    let array_degraded = array_state.contains('.');

    let level = level.unwrap_or_default();
    let protected = match (level, has_ppl, internal_bitmap) {
        ("raid5", true, false) | ("raid5" | "raid6" | "raid1", false, true) => true,
        ("raid5" | "raid6", false, false) if plain => false,
        _ => {
            return Err(invalid("incomplete md header or wrong parity protection"));
        }
    };
    require(
        state_seen && (state_clean ^ state_dirty),
        "incomplete md header or wrong parity protection",
    )?;
    let member = MemberExamine {
        array_uuid: array_uuid.ok_or_else(|| invalid("missing Array UUID"))?,
        raid_devices,
        data_offset_sectors: data_offset_sectors.ok_or_else(|| invalid("missing Data Offset"))?,
        device_role: device_role.ok_or_else(|| invalid("missing Device Role"))?,
        events: events.ok_or_else(|| invalid("missing Events"))?,
        state_clean,
        state_dirty,
        array_degraded,
        active: array_state.chars().map(|c| c == 'A').collect(),
        has_ppl,
        dual: level == "raid6",
        protected,
        listed,
        bad,
        used_sectors: used.or(available),
    };
    Ok((level.to_owned(), member))
}

/// The slots that are up to date. md writes its header to one disk after another
/// and holds back every save until all of them have it, so a cut in between
/// leaves some one step behind. The newest header knows who was in use then.
/// None if the newest ones contradict each other.
fn current<'a>(headers: impl Iterator<Item = &'a MemberExamine> + Clone) -> Option<BTreeSet<u32>> {
    let newest = headers.clone().map(|m| m.events).max()?;
    let mut top = headers.clone().filter(|m| m.events == newest);
    let used = |m: &&MemberExamine| m.active.iter().filter(|a| **a).count();
    // A disk that dropped out can stop at the count that records its loss.
    let kept = &top.clone().min_by_key(used)?.active;
    let covers = |m: &MemberExamine| kept.iter().zip(&m.active).all(|(k, a)| *a || !k);
    let known = |m: &&MemberExamine| {
        m.events + 1 >= newest && covers(m) && kept.get(m.device_role as usize) == Some(&true)
    };
    top.all(covers)
        .then(|| headers.filter(known).map(|m| m.device_role).collect())
}

fn same_events(outputs: &[&str]) -> bool {
    let mut events = (outputs.iter()).map(|out| parse_member_header(out).ok().map(|m| m.events));
    let first = events.next().flatten();
    first.is_some() && events.all(|n| n == first)
}

/// Whether a cut while md wrote its headers is all that sets them apart.
fn torn(headers: &[MemberExamine]) -> bool {
    headers.windows(2).any(|w| w[0].events != w[1].events)
        && current(headers.iter()).is_some_and(|slots| slots.len() == headers.len())
}

/// Whether the array ran on without one of these members.
fn outdated(headers: &[MemberExamine], spare: usize) -> bool {
    let newest = headers.iter().map(|m| m.events).max();
    let used = |m: &MemberExamine| m.active.iter().filter(|a| **a).count();
    let ran = headers
        .iter()
        .any(|m| Some(m.events) == newest && used(m) + spare >= m.active.len());
    ran && current(headers.iter()).is_none_or(|slots| slots.len() != headers.len())
}

/// The slots in use when the array lost more disks than it can miss. It saves
/// nothing after that, so none of them missed anything, although the ones that
/// stayed count further. None if that is not how it stopped.
fn in_use_at_stop(headers: &[(usize, MemberExamine)], spare: usize) -> Option<BTreeSet<usize>> {
    let used = |m: &MemberExamine| m.active.iter().filter(|a| **a).count();
    let enough = |m: &MemberExamine| used(m) + spare >= m.active.len();
    let newest = headers.iter().map(|(_, m)| m.events).max()?;
    let top = headers.iter().filter(|(_, m)| m.events == newest);
    let left = top.map(|(_, m)| m).min_by_key(|m| used(m))?;
    let lost = headers
        .iter()
        .filter(|(slot, _)| left.active.get(*slot) != Some(&true));
    let last = lost
        .map(|(_, m)| m)
        .max_by_key(|m| (m.events, std::cmp::Reverse(used(m))))?;
    let slots: BTreeSet<usize> = (0..last.active.len()).filter(|s| last.active[*s]).collect();
    let current = |slot: &usize| {
        let mut own = headers.iter().filter(|(s, _)| s == slot);
        let on = left.active.get(*slot) == Some(&true);
        own.any(|(_, m)| m.events == last.events || on && m.events > last.events)
    };
    let stayed = left.active.iter().zip(&last.active);
    (!enough(left)
        && enough(last)
        && stayed.into_iter().all(|(left, last)| *last || !left)
        && slots.iter().all(current))
    .then_some(slots)
}

/// The slots that were lost when the array stopped before all others had that
/// on record. md holds back every save until they do, so the lost ones missed
/// nothing either. None if that is not how it stopped.
fn stopped_at_loss(headers: &[(usize, MemberExamine)], spare: usize) -> Option<BTreeSet<usize>> {
    let newest = headers.iter().map(|(_, m)| m.events).max()?;
    let (top, rest): (Vec<_>, Vec<_>) = headers.iter().partition(|(_, m)| m.events == newest);
    let left = &top.first()?.1.active;
    let lost: BTreeSet<usize> = (0..left.len()).filter(|s| !left[*s]).collect();
    let ended = |(slot, m): &&(usize, MemberExamine)| m.active == *left && !lost.contains(slot);
    // Any more steps apart, and saves can lie between them.
    let before =
        |(_, m): &&(usize, MemberExamine)| m.events + 1 == newest && m.active.iter().all(|a| *a);
    // Starting it again would repair from a log before anything was read.
    let logged = headers.iter().any(|(_, m)| m.has_ppl || !m.protected);
    (!logged
        && headers.len() == left.len()
        && (1..=spare).contains(&lost.len())
        && top.iter().all(ended)
        && rest.iter().all(before)
        && rest.iter().any(|(slot, _)| !lost.contains(slot)))
    .then_some(lost)
}

/// Whether one of these members can have missed saves that only a disk that is
/// not there knows about.
fn unproven(headers: &[(usize, MemberExamine)], spare: usize) -> bool {
    let slots = current(headers.iter().map(|(_, m)| m));
    slots.is_none_or(|slots| slots.len() != headers.len())
        && in_use_at_stop(headers, spare).is_none()
        && stopped_at_loss(headers, spare).is_none()
}

/// Whether too many disks were gone at once and all of them are back.
fn all_stopped(headers: &[(usize, MemberExamine)], spare: usize) -> bool {
    in_use_at_stop(headers, spare)
        .is_some_and(|slots| headers.iter().all(|(_, m)| m.active.len() == slots.len()))
}

/// Strict per-slot examine classification against recorded ParitySet identity.
/// Rejects duplicate roles, stale members, wrong UUID, wrong data offset, wrong
/// width, or unfamiliar states as AmbiguousOffline.
pub fn classify_per_member_examine(
    expected_md_uuid: &str,
    expected_offset: u64,
    expected_width: u32,
    member_outputs: &[&str],
) -> ExamineDecision {
    if member_outputs.is_empty() || expected_width < 3 {
        return ExamineDecision::AmbiguousOffline;
    }
    let mut roles = BTreeSet::new();
    let mut headers = Vec::new();
    let mut any_dirty = false;
    let mut protected = None;
    let mut any_degraded = member_outputs.len() < expected_width as usize;

    for raw in member_outputs {
        let Ok(m) = parse_member_header(raw) else {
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
        if !torn(&headers) {
            // A stale member: never assemble it.
            return ExamineDecision::AmbiguousOffline;
        }
        // Saves wait until every disk has the record, so clean headers mean
        // that none was under way. A full array can check itself anyway.
        any_dirty |= !any_degraded;
    }

    match (any_dirty, any_degraded) {
        (false, false) => ExamineDecision::CleanFullWidth,
        (false, true) => ExamineDecision::CleanDegraded,
        (true, false) => ExamineDecision::DirtyFullWidth,
        (true, true) => ExamineDecision::DirtyDegradedOffline,
    }
}

/// mdadm prints R for a slot that a new disk shares with the one it replaces.
fn own_slots(out: &str) -> String {
    let lines = out.lines().map(|line| {
        line.trim_start()
            .strip_prefix("Array State : ")
            .and_then(|state| state.split_whitespace().next())
            .map_or_else(
                || line.to_owned(),
                |state| format!("   Array State : {}", state.replace('R', "A")),
            )
    });
    lines.collect::<Vec<_>>().join("\n")
}

/// Slots that dropped out before the rest of the array stopped. The newest
/// headers recorded them as gone, so nothing newer can be on them. Any other
/// difference is not explained by that. The one that stopped first comes first.
pub(super) fn left_behind(
    members: &[ParityMember],
    md_uuid: &str,
    offset: u64,
    spare: usize,
    headers: &[(usize, MemberExamine)],
) -> Option<Vec<usize>> {
    let known = headers.len() == present(members)
        && headers.iter().all(|(slot, m)| {
            m.array_uuid == md_uuid
                && m.data_offset_sectors == offset
                && m.raid_devices as usize == members.len()
                && m.device_role as usize == *slot
                && !members[*slot].absent.0
        });
    let current = current(headers.iter().map(|(_, m)| m))?;
    let (ahead, mut behind): (Vec<_>, Vec<_>) = headers
        .iter()
        .partition(|(_, m)| current.contains(&m.device_role));
    let kept: Vec<bool> = (0..members.len())
        .map(|slot| ahead.iter().any(|(s, _)| *s == slot))
        .collect();
    let gone = members.len() - ahead.len();
    let explained = ahead.iter().any(|(_, m)| m.active == kept)
        // One that went on by itself would have given up the others. It never
        // saw a disk that took a lost one's place later.
        && behind.iter().all(|(_, m)| {
            let unseen = ahead.iter().filter(|(slot, _)| m.active.get(*slot) != Some(&true));
            unseen.count() <= spare.saturating_sub(gone)
        });
    behind.sort_by_key(|(_, m)| m.events);
    (known && explained && !behind.is_empty() && gone <= spare)
        .then(|| behind.iter().map(|(slot, _)| *slot).collect())
}

/// Whether the `others` recorded that the array went on without the member in
/// `slot`, so that nothing newer can be on it. A disk that failed often can't be
/// read itself.
fn gave_up(
    members: &[ParityMember],
    md_uuid: &str,
    offset: u64,
    spare: usize,
    slot: usize,
    others: &[(usize, MemberExamine)],
    own: Option<&MemberExamine>,
) -> Result<bool> {
    let mut whole: Vec<bool> = members.iter().map(|m| !m.absent.0).collect();
    whole[slot] = true;
    let mut left = whole.clone();
    left[slot] = false;
    require(
        left.iter().filter(|l| !**l).count() <= spare,
        "the set needs the dropped disk",
    )?;
    let Some((_, first)) = others.first() else {
        return Err(invalid("no other parity member"));
    };
    let agree = others.iter().all(|(slot, m)| {
        m.array_uuid == md_uuid
            && m.data_offset_sectors == offset
            && m.raid_devices as usize == members.len()
            && m.device_role as usize == *slot
            && m.events == first.events
            && m.active == first.active
    });
    require(
        agree && others.len() == left.iter().filter(|l| **l).count(),
        "parity members of different age",
    )?;
    if first.active == whole {
        return Ok(false);
    }
    require(
        first.active == left
            && own.is_none_or(|m| m.array_uuid == md_uuid && m.events < first.events),
        "the dropped disk may hold newer data",
    )?;
    Ok(true)
}

/// The same for a running set. False if it still uses the member, which isn't
/// read again once it was `unreadable`.
pub(super) fn went_on_without(
    pool: &str,
    set: &ParitySet,
    member: &str,
    unreadable: &mut bool,
) -> Result<bool> {
    if session::runs(pool, set) {
        require(
            session::others_in_sync(pool, set, member),
            "another disk is affected as well",
        )?;
    }
    let mut gone = false;
    for (tier, group) in set.groups() {
        let Some(slot) = group.iter().position(|m| m.member_guid == member) else {
            continue;
        };
        let extra = set.extra_tiers.iter().find(|t| t.tier_index == tier);
        let read = |m: &ParityMember| {
            let name = span::tier_dm_name(pool, &m.member_guid, &set.home_id, tier);
            let args = ["--examine", &format!("/dev/mapper/{name}")];
            let out = crate::storage::silent::output(None, "mdadm", &args).ok_or_else(|| {
                crate::operation::Refusal(PENDING, "a disk doesn't answer".into())
            })?;
            require(out.status.success(), "a parity member can't be read")?;
            let text = String::from_utf8_lossy(&out.stdout);
            match extra {
                None => parse_member_header(&text),
                Some(t) => span::parse_tier_member_examine(&text, t.kind),
            }
        };
        let others = group.iter().enumerate();
        let others = others
            .filter(|(i, m)| *i != slot && !m.absent.0)
            .map(|(i, m)| Ok((i, read(m)?)))
            .collect::<Result<Vec<_>>>()?;
        let (md, offset) = extra.map_or((&set.md_uuid, set.data_offset_sectors), |t| {
            (&t.md_uuid, t.data_offset_sectors)
        });
        let own = (!*unreadable).then(|| read(&group[slot]).ok()).flatten();
        *unreadable = own.is_none();
        let spare = if extra.is_none() && set.dual() { 2 } else { 1 };
        gone |= gave_up(group, md, offset, spare, slot, &others, own.as_ref())?;
    }
    Ok(gone)
}

/// Whether a disk is missing and a write without a journal was cut off. The
/// headers can disagree when the power failed while md wrote them.
fn rebuild_may_damage(width: usize, headers: &[&str]) -> bool {
    let headers: Vec<_> = headers
        .iter()
        .filter_map(|out| parse_member_header(out).ok())
        .collect();
    // A disk that dropped out during a save stays marked. That says nothing about
    // the others if they went on without it.
    let used = current(headers.iter()).filter(|slots| slots.len() + 1 >= width);
    let mut used = (headers.iter())
        .filter(|m| (used.as_ref()).is_none_or(|slots| slots.contains(&m.device_role)));
    (headers.len() < width || headers.iter().any(|m| m.array_degraded))
        && used.any(|m| m.state_dirty && !m.has_ppl)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScrubProof {
    pub started_after_observer: bool,
    pub done_after_start: bool,
    pub interrupted_line_seen: bool,
    pub log_gap_detected: bool,
    pub degraded_during_check: bool,
    pub drained_idle: bool,
    pub last_sync_action: String,
    pub sync_min: u64,
    pub sync_max_is_max: bool,
    pub mismatch_cnt: u64,
    /// Damaged blocks of each member that md replaced from the other disks.
    pub repaired: BTreeMap<String, u64>,
}

/// Exact device token matching on a kernel log line so `md1` never matches `md10`.
pub fn matches_md_device(line: &str, kname: &str) -> bool {
    let bytes = line.as_bytes();
    let needle = kname.as_bytes();
    if needle.is_empty() || needle.len() > bytes.len() {
        return false;
    }
    let mut i = 0;
    while i + needle.len() <= bytes.len() {
        if &bytes[i..i + needle.len()] == needle {
            let before_ok = i == 0 || !bytes[i - 1].is_ascii_alphanumeric();
            let after_idx = i + needle.len();
            let after_ok = after_idx == bytes.len() || !bytes[after_idx].is_ascii_alphanumeric();
            if before_ok && after_ok {
                return true;
            }
        }
        i += 1;
    }
    false
}

/// Parse `/dev/kmsg` header sequence number (`<pri>,<seq>,<ts>,...;<msg>`).
pub fn parse_kmsg_line(raw: &str) -> Option<(u64, &str)> {
    let (hdr, msg) = raw.split_once(';')?;
    let mut parts = hdr.split(',');
    let _pri = parts.next()?;
    let seq = parts.next()?.parse::<u64>().ok()?;
    Some((seq, msg))
}

/// Requires ordered start -> done, zero log gaps, zero degradation, idle state, full range, and zero mismatches.
pub fn verify_scrub_completion(proof: &ScrubProof) -> Result<()> {
    if proof.mismatch_cnt > 0 {
        return Err(invalid(format!(
            "md parity check found {} mismatches; freezing set",
            proof.mismatch_cnt
        )));
    }
    require(
        proof.started_after_observer
            && proof.done_after_start
            && !proof.interrupted_line_seen
            && !proof.log_gap_detected
            && !proof.degraded_during_check
            && proof.drained_idle
            && proof.last_sync_action == "check"
            && proof.sync_min == 0
            && proof.sync_max_is_max,
        "md parity check incomplete, interrupted, or missing kernel log proof",
    )
}

pub fn parity_lv_name(home_id: &str) -> String {
    format!("p{home_id}")
}

/// The spacing of the checksums on a new volume. Another one can leave a little
/// less space, so the volume of a disk that joins a set takes that of the set.
fn interleave_sectors(lv_path: &str) -> String {
    let own = Path::new(lv_path);
    let of_set = (std::fs::read_dir("/dev").into_iter().flatten().flatten())
        .filter_map(|group| Some(group.path().join(own.file_name()?)))
        .filter(|lv| lv != own && lv.exists())
        .find_map(|lv| {
            let header = command("integritysetup", &["dump", lv.to_str()?]).ok()?;
            let log2 = (header.lines()).find_map(|l| l.strip_prefix("log2 interleave sectors:"))?;
            1u64.checked_shl(log2.trim().parse().ok()?)
        });
    of_set.unwrap_or(INTERLEAVE_SECTORS).to_string()
}

pub fn parity_lv_path(pool: &str, m: &Member, home_id: &str) -> String {
    format!("/dev/{}/{}", vg(pool, m), parity_lv_name(home_id))
}

pub fn dm_name(pool: &str, member_guid: &str, home_id: &str) -> String {
    let p = &pool[..pool.len().min(8)];
    let m: String = member_guid
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .take(8)
        .collect();
    let h: String = home_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .take(8)
        .collect();
    format!("ezp-{p}-{m}-{h}")
}

pub fn md_device_path(pool: &str, home_id: &str) -> String {
    let p = &pool[..pool.len().min(8)];
    let h: String = home_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .take(8)
        .collect();
    format!("/dev/md/ezp-{p}-{h}")
}

pub fn mount_path(pool: &str, home_id: &str) -> String {
    format!("/run/enzimos-server/pools/{pool}/p{home_id}")
}

/// Native Rust safe aligned O_DIRECT resumable full-member zero-proof verifier.
pub fn verify_zero_odirect_ranged(
    dm_dev_path: &str,
    progress: &mut ZeroProofProgress,
    range_bytes: u64,
    mut on_range: impl FnMut(&ZeroProofProgress) -> Result<()>,
) -> Result<()> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECT)
        .open(dm_dev_path)
        .map_err(unavailable)?;
    let size = command("blockdev", &["--getsize64", dm_dev_path])?
        .trim()
        .parse::<u64>()
        .map_err(invalid)?;
    require(
        size > 0 && size.is_multiple_of(4096),
        "invalid integrity mapping size",
    )?;
    if progress.size_bytes == 0 {
        progress.size_bytes = size;
    } else {
        require(
            progress.size_bytes == size,
            "integrity mapping size changed",
        )?;
    }
    if progress.front.is_some() {
        read_zeros(&file, dm_dev_path, size - super::ready::TAIL, size)?;
    }
    let mut off = progress.next_offset;
    while off < progress.end() {
        let end = off.saturating_add(range_bytes).min(progress.end());
        read_zeros(&file, dm_dev_path, off, end)?;
        off = end;
        progress.advance(off)?;
        on_range(progress)?;
    }
    require(progress.verified, "zero-proof did not reach end of device")
}

const IO_BYTES: usize = 1 << 20;

pub(super) fn read_zeros(file: &std::fs::File, dev: &str, mut from: u64, to: u64) -> Result<()> {
    let mut backing = vec![0u8; IO_BYTES + 4096];
    let start = backing.as_ptr().align_offset(4096);
    let buf = &mut backing[start..start + IO_BYTES];
    while from < to {
        let n = (to - from).min(IO_BYTES as u64) as usize;
        let got = file.read_at(&mut buf[..n], from).map_err(|e| {
            invalid(format!(
                "zero-proof I/O error at offset {from} on {dev}: {e}"
            ))
        })?;
        require(got == n, "short read during zero-proof")?;
        if buf[..n].iter().any(|&b| b != 0) {
            return Err(invalid(format!(
                "nonzero byte found during zero-proof at offset {from} on {dev}"
            )));
        }
        from += n as u64;
    }
    Ok(())
}

pub(super) fn write_zeros(file: &std::fs::File, mut from: u64, to: u64) -> Result<()> {
    let backing = vec![0u8; IO_BYTES + 4096];
    let start = backing.as_ptr().align_offset(4096);
    let zeros = &backing[start..start + IO_BYTES];
    while from < to {
        let n = (to - from).min(IO_BYTES as u64);
        file.write_all_at(&zeros[..n as usize], from)
            .map_err(unavailable)?;
        from += n;
    }
    Ok(())
}

/// Erases the mapping, starting where an interrupted run was.
fn wipe(
    mapper: &str,
    progress: &mut ZeroProofProgress,
    range_bytes: u64,
    on_range: &mut impl FnMut(&ZeroProofProgress) -> Result<()>,
) -> Result<()> {
    let file = OpenOptions::new()
        .write(true)
        .custom_flags(libc::O_DIRECT)
        .open(mapper)
        .map_err(unavailable)?;
    if progress.front.is_some() && progress.wiped == 0 {
        let size = progress.size_bytes;
        write_zeros(&file, size - super::ready::TAIL, size)?;
    }
    while progress.wiped < progress.end() {
        let end = progress
            .wiped
            .saturating_add(range_bytes)
            .min(progress.end());
        write_zeros(&file, progress.wiped, end)?;
        progress.wiped = end;
        file.sync_data().map_err(unavailable)?;
        on_range(progress)?;
    }
    Ok(())
}

/// How much of a new set its running check has read, in percent.
pub(super) fn checked(pool: &str, home_id: &str) -> Option<u64> {
    let done = reshape::sys(&md_device_path(pool, home_id), "sync_completed").ok()?;
    let (done, all) = done.split_once('/')?;
    let (done, all) = (
        done.trim().parse::<u64>().ok()?,
        all.trim().parse::<u64>().ok()?,
    );
    done.saturating_mul(100).checked_div(all)
}

fn job_tag(home_id: &str) -> String {
    format!("enz_pc_{home_id}")
}

pub(super) fn create_volume(
    pool: &str,
    member: &Member,
    home_id: &str,
    member_bytes: u64,
) -> Result<()> {
    super::linux::mutate_pv(
        member,
        "lvcreate",
        &[
            "-y",
            "-W",
            "y",
            "-Z",
            "n",
            "--addtag",
            "enz_lv",
            "--addtag",
            &job_tag(home_id),
            "-L",
            &format!("{member_bytes}b"),
            "-n",
            &parity_lv_name(home_id),
            &vg(pool, member),
        ],
    )
}

/// Erases a single per-disk parity LV, or only its `front`, and reads that back.
/// `on_range` saves how far that is, and this goes on from what was saved.
#[allow(clippy::too_many_arguments)]
pub fn provision_and_prove_member(
    pool: &str,
    member: &Member,
    home_id: &str,
    member_bytes: u64,
    journal_bytes: u64,
    marks: Option<&Marks>,
    front: Option<u64>,
    existing_progress: Option<ZeroProofProgress>,
    mut on_range: impl FnMut(&ZeroProofProgress) -> Result<()>,
) -> Result<ParityMember> {
    require(
        journal_bytes == DEFAULT_JOURNAL_BYTES || journal_bytes == COMPACT_JOURNAL_BYTES,
        "unsupported dm-integrity journal size",
    )?;
    let lv_path = parity_lv_path(pool, member, home_id);
    let name = dm_name(pool, &member.records_guid, home_id);
    let mapper = format!("/dev/mapper/{name}");
    let field = |field: &str| {
        lvm_on(member, "lvs", &["--noheadings", "-o", field, &lv_path])
            .map(|value| value.trim().to_owned())
    };

    if !Path::new(&lv_path).try_exists().map_err(unavailable)? {
        require(
            existing_progress.is_none(),
            "the volume of an interrupted change is missing",
        )?;
        require(
            !Path::new(&mapper).try_exists().map_err(unavailable)?,
            &format!("refusing to close unexplained pre-existing mapper '{mapper}'"),
        )?;
        create_volume(pool, member, home_id, member_bytes)?;
    }
    let lv_uuid = field("lv_uuid")?;
    require(!lv_uuid.is_empty(), "missing parity LV UUID")?;
    match &existing_progress {
        Some(p) => require(
            lv_uuid == p.lv_uuid,
            "resumed parity LV UUID does not match recorded progress",
        )?,
        None => require(
            field("lv_tags")?
                .split(',')
                .any(|tag| tag == job_tag(home_id)),
            &format!("refusing to overwrite unexplained pre-existing parity LV '{lv_path}'"),
        )?,
    }
    prepare_volume(
        member,
        &lv_path,
        &name,
        lv_uuid,
        journal_bytes,
        marks,
        front,
        existing_progress,
        &mut on_range,
    )
}

/// Formats a volume, erases it up to `front` and reads that back.
#[allow(clippy::too_many_arguments)]
fn prepare_volume(
    member: &Member,
    lv_path: &str,
    name: &str,
    lv_uuid: String,
    journal_bytes: u64,
    marks: Option<&Marks>,
    front: Option<u64>,
    existing_progress: Option<ZeroProofProgress>,
    mut on_range: impl FnMut(&ZeroProofProgress) -> Result<()>,
) -> Result<ParityMember> {
    let mapper = format!("/dev/mapper/{name}");
    let close =
        |dm_uuid: Option<&str>| super::guard::verified_dm_close(name, dm_uuid, Some(lv_path));
    close(existing_progress.as_ref().map(|p| p.dm_uuid.as_str()))?;

    if existing_progress.is_none() {
        super::guard::close_unfinished_format(lv_path)?;
        command(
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
                &journal_bytes.to_string(),
                "--interleave-sectors",
                &interleave_sectors(lv_path),
                lv_path,
            ],
        )?;
        // The saved progress of the check must not outlive the format.
        std::fs::File::open(lv_path)
            .and_then(|f| f.sync_all())
            .map_err(unavailable)?;
    }
    let open = |to_wipe: bool| -> Result<(String, u64)> {
        // Reading back must not be answered from memory.
        command("blockdev", &["--flushbufs", lv_path])?;
        // Erasing is twice as fast without the journal. What a power cut damages
        // then is after the saved progress, and is erased again.
        if to_wipe {
            super::checksums::open_with(lv_path, name, &["--integrity-no-journal"])?;
        } else {
            super::checksums::open_marked(lv_path, name, marks)?;
        }
        let dm_uuid = command(
            "dmsetup",
            &["info", "-c", "--noheadings", "-o", "uuid", name],
        )?;
        let sectors = command("blockdev", &["--getsz", &mapper])?;
        Ok((
            dm_uuid.trim().to_owned(),
            sectors.trim().parse().map_err(invalid)?,
        ))
    };
    let to_wipe = existing_progress.as_ref().is_none_or(|p| !p.erased());
    let (dm_uuid, sectors) = open(to_wipe)?;
    let proven = (|| {
        let size_bytes = sectors
            .checked_mul(512)
            .ok_or_else(|| invalid("dm-integrity size overflow"))?;
        let resuming = existing_progress.is_some();
        // With everything else erased, this is the whole volume.
        let front = front.filter(|n| *n < size_bytes);
        let mut progress = existing_progress.unwrap_or(ZeroProofProgress {
            lv_uuid: lv_uuid.clone(),
            dm_uuid: dm_uuid.clone(),
            size_bytes,
            wiped: 0,
            next_offset: 0,
            verified: false,
            front,
        });
        require(
            progress.dm_uuid == dm_uuid,
            "resumed dm-integrity UUID changed",
        )?;
        require(
            progress.size_bytes == size_bytes,
            "resumed dm-integrity proved size changed; refusing to overwrite proved size",
        )?;
        let range = if cfg!(feature = "m0-guest") {
            64 << 20
        } else {
            ZERO_PROOF_RANGE_BYTES
        };
        if to_wipe {
            if !resuming {
                on_range(&progress)?;
            }
            wipe(&mapper, &mut progress, range, &mut on_range)?;
            close(Some(&dm_uuid))?;
            require(
                open(false)? == (dm_uuid.clone(), sectors),
                "the erased volume opened differently",
            )?;
        }
        if !progress.verified {
            verify_zero_odirect_ranged(&mapper, &mut progress, range, &mut on_range)?;
        }
        Ok(())
    })();
    if let Err(e) = proven {
        let _ = close(Some(&dm_uuid));
        return Err(e);
    }

    Ok(ParityMember {
        absent: Default::default(),
        member_guid: member.records_guid.clone(),
        lv_uuid,
        dm_uuid,
        provided_data_sectors: sectors,
        sector_size: 4096,
        tag_size: 4,
        journal_size: journal_bytes,
        verified: true,
    })
}

// Creates/resumes RAID5+PPL over zero-proven dm-integrity members, formats btrfs, persists UUIDs via `on_stack_created` before mounting `rw`.
pub(super) fn create_parity_set_on_linux(
    pool: &str,
    home_id: &str,
    member_bytes: u64,
    members: Vec<ParityMember>,
    made: Option<(String, String)>,
    journal: &super::journal::Journal,
    on_stack_created: &mut impl FnMut(&str, &str) -> Result<()>,
) -> Result<ParitySet> {
    require(
        (3..=6).contains(&members.len()) && members.iter().all(|m| m.verified),
        "parity set requires 3..=6 zero-proven members",
    )?;
    let dm_paths: Vec<String> = members
        .iter()
        .map(|m| format!("/dev/mapper/{}", dm_name(pool, &m.member_guid, home_id)))
        .collect();
    let md_dev = md_device_path(pool, home_id);
    let n_str = members.len().to_string();
    let chunk_kib = (RAID5_CHUNK_BYTES / 1024).to_string();
    let front = super::ready::front(member_bytes);
    let size = front.map(|bytes| format!("--size={}", super::ready::array_kib(bytes)));
    let mut args: Vec<&str> = vec![
        "--create",
        &md_dev,
        "--run",
        "--metadata=1.2",
        "--level=5",
        "--raid-devices",
        &n_str,
        "--chunk",
        &chunk_kib,
        "--consistency-policy=ppl",
        "--assume-clean",
    ];
    args.extend(size.as_deref());
    if let Some((md_uuid, _)) = &made {
        args = vec!["--assemble", &md_dev, "--uuid", md_uuid];
        missed::before_assembly(journal, pool, home_id, 0, &members, &dm_paths);
    }
    args.extend(dm_paths.iter().map(String::as_str));
    command("mdadm", &args)?;

    // Examine every member header, not only the first.
    let mut parsed_first = None;
    for (idx, p) in dm_paths.iter().enumerate() {
        let ex = command("mdadm", &["--examine", p])?;
        let parsed = parse_member_header(&ex)?;
        require(
            parsed.raid_devices == members.len() as u32 && parsed.device_role == idx as u32,
            "created md member header geometry or role mismatch",
        )?;
        if let Some(ref first) = parsed_first {
            let first: &MemberExamine = first;
            require(
                parsed.array_uuid == first.array_uuid
                    && parsed.data_offset_sectors == first.data_offset_sectors,
                "created md member headers disagree on UUID or data offset",
            )?;
        } else {
            parsed_first = Some(parsed);
        }
    }
    let parsed = parsed_first.ok_or_else(|| invalid("missing examined md member"))?;

    let fs_uuid = if let Some((_, fs_uuid)) = made {
        fs_uuid
    } else {
        let device = command("blockdev", &["--getsize64", &md_dev])?;
        let size = super::keep::without_tail(device.trim().parse().map_err(invalid)?);
        command(
            "mkfs.btrfs",
            &[
                "-q",
                "--byte-count",
                &size.to_string(),
                "-O",
                "block-group-tree,squota",
                "-d",
                "single",
                "-m",
                "dup",
                &md_dev,
            ],
        )?;
        let fs_uuid = command("blkid", &["-s", "UUID", "-o", "value", &md_dev])?
            .trim()
            .to_owned();
        require(super::records::guid(&fs_uuid), "invalid parity btrfs UUID")?;

        // Persist md_uuid and fs_uuid durably before mounting rw.
        on_stack_created(&parsed.array_uuid, &fs_uuid)?;
        fs_uuid
    };

    let set = ParitySet {
        home_id: home_id.to_owned(),
        md_uuid: parsed.array_uuid,
        fs_uuid,
        data_offset_sectors: parsed.data_offset_sectors,
        chunk_bytes: RAID5_CHUNK_BYTES,
        member_bytes,
        state: ParitySetState::Ready,
        policy: super::policy::LayoutPolicy {
            recipe: super::policy::Recipe::Parity { p: 1 },
            scope: super::policy::DiskScope::Exact {
                members: members.iter().map(|m| m.member_guid.clone()).collect(),
            },
            media: super::policy::MediaFilter::Any,
            cache: None,
        },
        members,
        extra_tiers: vec![],
        ready: front.map(super::ready::Ready::new),
        marks: super::checksums::chosen(),
    };

    // Created with the log, every disk has room for it when it is needed.
    for group in protection::groups(journal, pool, &[], &set) {
        group.switch()?;
    }
    let generation = session::begin(journal, pool, &set)?;
    healthy(pool, &set, true, false)?;
    let dir = mount_path(pool, home_id);
    super::activation::mount_point(&dir)?;
    command(
        "mount",
        &[
            "-t",
            "btrfs",
            "-o",
            "ro,nodev,nosuid,noexec,subvolid=5",
            &md_dev,
            &dir,
        ],
    )?;
    verify_scrub_completion(&session::check(journal, pool, &set, None, false)?)?;
    command("btrfs", &["scrub", "start", "-B", "-r", &dir])?;
    require(
        super::linux::clean_scrub(&command("btrfs", &["scrub", "status", &dir])?),
        "initial filesystem scrub failed",
    )?;
    session::finish(journal, pool, &set, generation, None, || {
        restore(pool, &set)
    })?;
    Ok(set)
}

/// Merges recorded LV and dm-integrity UUIDs from `proved_members` and `progress`, rejecting conflicts.
pub fn merge_job_expected_uuids(
    job: &ParityCreateJob,
) -> Result<(
    std::collections::BTreeMap<String, String>,
    std::collections::BTreeMap<String, String>,
)> {
    let mut lv_uuids = std::collections::BTreeMap::new();
    let mut dm_uuids = std::collections::BTreeMap::new();
    for pm in &job.proved_members {
        if let Some(prev) = lv_uuids.insert(pm.member_guid.clone(), pm.lv_uuid.clone()) {
            require(
                prev == pm.lv_uuid,
                &format!("conflicting proved LV UUID for member '{}'", pm.member_guid),
            )?;
        }
        if let Some(prev) = dm_uuids.insert(pm.member_guid.clone(), pm.dm_uuid.clone()) {
            require(
                prev == pm.dm_uuid,
                &format!("conflicting proved dm UUID for member '{}'", pm.member_guid),
            )?;
        }
    }
    for (guid, prog) in &job.progress {
        if let Some(prev) = lv_uuids.get(guid) {
            require(
                prev == &prog.lv_uuid,
                &format!(
                    "conflicting LV UUID between proved_members and progress for member '{guid}'"
                ),
            )?;
        } else {
            lv_uuids.insert(guid.clone(), prog.lv_uuid.clone());
        }
        if let Some(prev) = dm_uuids.get(guid) {
            require(
                prev == &prog.dm_uuid,
                &format!(
                    "conflicting dm UUID between proved_members and progress for member '{guid}'"
                ),
            )?;
        } else {
            dm_uuids.insert(guid.clone(), prog.dm_uuid.clone());
        }
    }
    Ok((lv_uuids, dm_uuids))
}

/// Closes an unfinished parity set and keeps its volumes. Everything open is
/// identified before the first of it is closed.
pub(super) fn close_unfinished_set(
    pool: &str,
    job: &ParityCreateJob,
    members: &[Member],
) -> Result<()> {
    let home_id = &job.home_id;
    let allowed_job_members: BTreeSet<String> = job.members.iter().cloned().collect();
    let (_, expected_dm_uuids) = merge_job_expected_uuids(job)?;
    let allowed_dm_names: BTreeSet<String> = allowed_job_members
        .iter()
        .map(|g| dm_name(pool, g, home_id))
        .collect();
    let dir = mount_path(pool, home_id);
    let md_dev = md_device_path(pool, home_id);

    // PRE-FLIGHT 1: Validate mount ownership (handles mounted array even if fs_uuid wasn't persisted yet).
    let _ = super::guard::verify_mount_for_teardown(&dir, job.fs_uuid.as_deref(), Some(&md_dev))?;

    // PRE-FLIGHT 2: Validate md array UUID AND every component device before stopping anything.
    let _ =
        super::guard::verify_md_for_teardown(&md_dev, job.md_uuid.as_deref(), &allowed_dm_names)?;

    // PRE-FLIGHT 3: Validate EVERY present dm-integrity mapper's UUID AND backing LV device before touching anything!
    let mut backing_paths = std::collections::BTreeMap::new();
    for guid in &allowed_job_members {
        let name = dm_name(pool, guid, home_id);
        let backing = members
            .iter()
            .find(|m| &m.records_guid == guid)
            .map(|m| parity_lv_path(pool, m, home_id));
        let _ = super::guard::verify_dm_identity(
            &name,
            expected_dm_uuids.get(guid).map(String::as_str),
            backing.as_deref(),
        )?;
        if let Some(b) = backing {
            backing_paths.insert(guid.clone(), b);
        }
    }

    // EXECUTE 1: Identity-verified unmount.
    super::guard::verified_unmount_opt(&dir, job.fs_uuid.as_deref(), Some(&md_dev))?;

    // EXECUTE 2: Identity-verified mdadm --stop.
    super::guard::verified_md_stop(&md_dev, job.md_uuid.as_deref(), &allowed_dm_names)?;

    // EXECUTE 3: Identity-verified dm-integrity close for job members only.
    for guid in &allowed_job_members {
        let name = dm_name(pool, guid, home_id);
        super::guard::verified_dm_close(
            &name,
            expected_dm_uuids.get(guid).map(String::as_str),
            backing_paths.get(guid).map(String::as_str),
        )?;
    }
    session::retire(pool, home_id);
    Ok(())
}

/// Guarded teardown of an aborted parity set via `guard.rs`, validating the full stack inventory before any destructive step.
pub fn teardown_aborted_parity_set(
    pool: &str,
    job: &ParityCreateJob,
    members: &[Member],
) -> Result<()> {
    let home_id = &job.home_id;
    let allowed_job_members: BTreeSet<String> = job.members.iter().cloned().collect();
    let expected_lv_name = parity_lv_name(home_id);
    let (recorded_uuids, _) = merge_job_expected_uuids(job)?;
    let job_tag = job_tag(home_id);

    // PRE-FLIGHT 1: Independently inventory LVs by tag + VG/name + recorded UUIDs and validate ALL!
    let discovered = super::guard::inventory_job_lvs(
        pool,
        members,
        &allowed_job_members,
        &expected_lv_name,
        Some(&job_tag),
        &recorded_uuids,
    )?;
    let removals = super::guard::validate_lv_removal_batch(
        pool,
        members,
        &allowed_job_members,
        &expected_lv_name,
        Some(&job_tag),
        &recorded_uuids,
        &discovered,
        None,
        None,
    )?;

    close_unfinished_set(pool, job, members)?;

    // Execute validated LV removals strictly via `linux::mutate_pv` + independent absence proof!
    super::guard::execute_validated_lv_removals(members, &removals)?;
    let remaining = super::guard::inventory_job_lvs(
        pool,
        members,
        &allowed_job_members,
        &expected_lv_name,
        Some(&job_tag),
        &recorded_uuids,
    )?;
    require(
        remaining.is_empty(),
        "aborted parity LV still present in LVM metadata after guarded teardown",
    )
}

// Verifies live md geometry, roles, slot-to-mapper bindings, consistency policy, and degraded count before writable mount.
fn verify_running_md_geometry(
    pool: &str,
    md_dev: &str,
    set: &ParitySet,
    expected_active: usize,
    require_full_healthy: bool,
) -> Result<()> {
    let detail = command("mdadm", &["--detail", md_dev])?;
    let mut raid_level_ok = false;
    let mut raid_devices_ok = false;
    let mut chunk_ok = false;
    let mut policy_ok = false;
    let mut uuid_ok = false;
    let mut active_devices: Option<usize> = None;
    let mut failed_devices: Option<usize> = None;
    let expected_chunk = format!("{}K", set.chunk_bytes / 1024);

    for line in detail.lines() {
        let t = line.trim();
        if let Some(v) = t.strip_prefix("Raid Level :") {
            raid_level_ok = v.trim() == if dual(set) { "raid6" } else { "raid5" };
        } else if let Some(v) = t.strip_prefix("Raid Devices :") {
            raid_devices_ok = v.trim().parse::<usize>().ok() == Some(set.members.len());
        } else if let Some(v) = t.strip_prefix("Chunk Size :") {
            chunk_ok = v.trim() == expected_chunk;
        } else if let Some(v) = t.strip_prefix("Consistency Policy :") {
            // A change that was given up lost the protection. The next check or
            // repair restores it. Reading doesn't need it, and nothing mounts
            // the set writable without it, also after a restart.
            policy_ok = protects(set, v.trim()) || !require_full_healthy;
        } else if let Some(v) = t.strip_prefix("UUID :") {
            uuid_ok = v.trim() == set.md_uuid;
        } else if let Some(v) = t.strip_prefix("Active Devices :") {
            active_devices = v.trim().parse::<usize>().ok();
        } else if let Some(v) = t.strip_prefix("Failed Devices :") {
            failed_devices = v.trim().parse::<usize>().ok();
        }
    }
    require(
        raid_level_ok && raid_devices_ok && chunk_ok && policy_ok && uuid_ok,
        "running md array geometry, UUID, chunk size, or consistency policy mismatch",
    )?;
    require(
        active_devices.is_some_and(|a| a >= expected_active) && failed_devices == Some(0),
        "running md array active/failed device counts do not match expected membership",
    )?;
    // Verify every component device is an authorized dm-integrity mapper with matching dm_uuid.
    let partner = partner::of(&set.home_id);
    let allowed_dm_names = running_names(pool, set);
    super::guard::validate_md_components(md_dev, &detail, Some(&set.md_uuid), &allowed_dm_names)?;
    let components = super::guard::parse_md_detail_components(&detail)?;
    for (_, path) in &components {
        let name = super::guard::resolve_md_component_dm_name(path)?;
        let pm = set
            .members
            .iter()
            .chain(partner.iter().map(|p| &p.new))
            .find(|pm| dm_name(pool, &pm.member_guid, &set.home_id) == name)
            .ok_or_else(|| invalid("md component does not belong to parity set"))?;
        require(
            super::guard::verify_dm_identity(&name, Some(&pm.dm_uuid), None)?,
            "md component dm-integrity mapping identity mismatch",
        )?;
    }
    let real = std::fs::canonicalize(md_dev).map_err(unavailable)?;
    let kname = real
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| invalid("invalid md kernel device name"))?;
    let degraded = std::fs::read_to_string(format!("/sys/block/{kname}/md/degraded"))
        .map_err(unavailable)?
        .trim()
        .parse::<u64>()
        .map_err(invalid)?;
    if require_full_healthy {
        require(
            degraded == (set.members.len() - present(&set.members)) as u64
                && active_devices == Some(present(&set.members)),
            "md array became degraded before writable mount",
        )?;
    }
    Ok(())
}

/// Every volume that may be in the running array.
fn running_names(pool: &str, set: &ParitySet) -> BTreeSet<String> {
    let members = set.members.iter();
    members
        .map(|m| dm_name(pool, &m.member_guid, &set.home_id))
        .chain(partner::beside(set).map(|p| p.dm(pool, &set.home_id)))
        .collect()
}

/// Lets an array in use take more of its disks. Without its bitmap md doesn't
/// want to read the new part first, and the new bitmap gets the right scale.
pub(super) fn grow_array(pool: &str, set: &ParitySet, kib: u64) -> Result<()> {
    let md = md_device_path(pool, &set.home_id);
    protection::unprotect(&md, || Err(invalid("the array keeps a log")))?;
    let size = format!("--size={kib}");
    let grown = command("mdadm", &["--grow", &md, &size, "--assume-clean"]);
    add_bitmap(&md)?;
    grown?;
    require(
        reshape::sys(&md, "component_size")? == kib.to_string()
            && reshape::sys(&md, "consistency_policy")? == "bitmap"
            && reshape::sys(&md, "resync_start")? == "none"
            && reshape::sys(&md, "sync_action")? == "idle",
        "the array did not grow as expected",
    )
}

fn add_bitmap(md: &str) -> Result<()> {
    let started = Instant::now();
    while let Err(e) = command("mdadm", &["--grow", md, "--bitmap=internal"]) {
        require(started.elapsed() < Duration::from_secs(5), &e.1)?;
        std::thread::sleep(Duration::from_millis(200));
    }
    Ok(())
}

/// Whether an array in use runs without anything that helps after a power cut.
pub(super) fn unprotected(pool: &str, set: &ParitySet) -> Result<bool> {
    let policy = reshape::sys(&md_device_path(pool, &set.home_id), "consistency_policy")?;
    Ok(policy == "resync")
}

/// Growing can stop before the array has its bitmap again. After a power cut
/// md then has to make all of it consistent first. Nobody may save meanwhile.
/// Returns whether that happened.
pub(super) fn restore_bitmap(pool: &str, set: &ParitySet) -> Result<bool> {
    if set.ready.is_none() || !unprotected(pool, set)? {
        return Ok(false);
    }
    session::allow_writes(pool, set)?;
    let md = md_device_path(pool, &set.home_id);
    require(session::resynced(&md, false)?, "parity set lost a disk")?;
    add_bitmap(&md).map(|()| true)
}

mod damaged;
mod flush;
mod header;
mod missed;
mod partner;
mod protection;
pub(super) mod rebuild;
pub(super) mod reshape;
pub(super) mod session;
pub(super) mod span;
pub(super) mod together;

pub use span::{
    ParityEvacuateJob, ParityEvacuatePhase, ParityExpandJob, ParityExpandPhase, all_tier_md_paths,
};

fn dual(set: &ParitySet) -> bool {
    set.dual()
}
/// How the headers of a closed set look when nothing is wrong.
pub(super) fn clean(members: &[ParityMember]) -> ExamineDecision {
    if present(members) == members.len() {
        ExamineDecision::CleanFullWidth
    } else {
        ExamineDecision::CleanDegraded
    }
}
/// Whether the array survives a power cut with this protection. A bitmap is
/// enough while all disks are there, or while two of them may be missing. After
/// that only the log keeps older files right.
fn protects(set: &ParitySet, policy: &str) -> bool {
    match policy {
        "bitmap" => dual(set) || complete(&set.members),
        "ppl" => !dual(set),
        _ => false,
    }
}

fn check_sync(
    protects: impl FnOnce(&str) -> bool,
    read: impl Fn(&str) -> Result<String>,
    checking: bool,
) -> Result<()> {
    require(
        protects(&read("consistency_policy")?),
        "wrong parity consistency policy",
    )?;
    let action = read("sync_action")?;
    require(
        action == "idle" || (checking && matches!(action.as_str(), "check" | "resync" | "repair")),
        "unexpected parity sync action",
    )?;
    let mismatches = read("mismatch_cnt")?.parse::<u64>().map_err(invalid)?;
    // A group keeps the count of its previous check until its turn comes. The
    // running check judges its own result. A resync after a power cut counts
    // the stripes it made consistent, so its count is no error.
    require(
        mismatches == 0 || checking || read("last_sync_action")? == "resync",
        "parity mismatch count is nonzero",
    )
}

fn check_running_events(
    dual: bool,
    uuid: &str,
    offset: u64,
    width: usize,
    absent: &[usize],
    examine: impl Fn(usize) -> Result<String>,
) -> Result<Vec<u64>> {
    let counts = running_events(dual, uuid, offset, width, absent, examine)?;
    agreed_events(counts)
}

fn agreed_events(counts: Running) -> Result<Vec<u64>> {
    if counts.iter().any(|seen| seen.dirty) {
        return Err(pending_clean());
    }
    let counts: Vec<u64> = counts.into_iter().map(|seen| seen.count).collect();
    require(
        counts.windows(2).all(|pair| pair[0] == pair[1]),
        "running parity member event counts differ",
    )?;
    Ok(counts)
}

#[derive(Clone, Copy, Debug, Default)]
struct Seen {
    count: u64,
    dirty: bool,
    /// Has a list of blocks that could not be written.
    bad: bool,
}

impl Seen {
    fn of(m: &MemberExamine) -> Self {
        Self {
            count: m.events,
            dirty: m.state_dirty,
            bad: m.bad,
        }
    }

    /// The count once the running saves are over.
    fn settled(&self) -> u64 {
        self.count.saturating_sub(u64::from(self.dirty))
    }
}

type Running = Vec<Seen>;

fn running_events(
    dual: bool,
    uuid: &str,
    offset: u64,
    width: usize,
    absent: &[usize],
    examine: impl Fn(usize) -> Result<String>,
) -> Result<Running> {
    let mut counts = Vec::with_capacity(width);
    for slot in (0..width).filter(|slot| !absent.contains(slot)) {
        let m = parse_member_examine(&examine(slot)?)?;
        require(
            m.dual == dual
                && (dual || m.has_ppl || absent.is_empty())
                && m.array_uuid == uuid
                && m.data_offset_sectors == offset
                && m.raid_devices as usize == width
                && m.device_role as usize == slot
                && (!m.array_degraded || !absent.is_empty()),
            "unexpected running parity member",
        )?;
        counts.push(Seen::of(&m));
    }
    Ok(counts)
}

/// Saves move md's count up by one, and back once it marks the array clean. A
/// save that starts just before md writes that mark leaves it one higher for
/// good, on every disk alike. A disk that drops out stops counting with the
/// others. A write that one disk refused raises the count in the same way, but
/// md lists its blocks. Without one of its members md never moves the count back.
fn only_saves(complete: bool, known: &[u64], now: &[Seen]) -> bool {
    if known.len() != now.len() {
        return false;
    }
    let mut all = known.iter().zip(now);
    if !complete {
        return all.all(|(known, now)| *known <= now.count);
    }
    let listed = now.iter().any(|now| now.bad);
    now.windows(2)
        .all(|two| two[0].settled() == two[1].settled())
        && all.all(|(known, now)| *known == now.settled() || !listed && *known < now.settled())
}

type Counts<T> = (Vec<T>, BTreeMap<String, Vec<T>>);

const OPEN_TIMEOUT: Duration = Duration::from_secs(30);
const LIVE_TIMEOUT: Duration = Duration::from_secs(2);

/// What md counted on every disk of a set. Doesn't wait for a
/// pause between the saves, and not long for a disk that hangs.
fn read_events(pool: &str, set: &ParitySet, timeout: Duration) -> Result<Counts<Seen>> {
    let base = header::base(pool, set, timeout)?;
    let mut tiers = BTreeMap::new();
    for tier in &set.extra_tiers {
        let now = header::tier(pool, &set.home_id, tier, timeout)?;
        tiers.insert(tier.md_uuid.clone(), now);
    }
    Ok((base, tiers))
}

fn read_settled_events(pool: &str, set: &ParitySet) -> Result<Counts<u64>> {
    let arrays = span::all_tier_md_paths(pool, set);
    let settled = || arrays.iter().try_for_each(|md| array_settled(md));
    settled()?;
    let (base, extra) = read_events(pool, set, LIVE_TIMEOUT)?;
    let base = agreed_events(base)?;
    let extra = extra
        .into_iter()
        .map(|(md, counts)| Ok((md, agreed_events(counts)?)))
        .collect::<Result<_>>()?;
    settled()?;
    Ok((base, extra))
}

pub(super) const PENDING: &str = "smart-parity-active";

/// Such a disk proves nothing, neither that all is well nor that it failed.
pub(super) fn slow() -> crate::operation::Refusal {
    crate::operation::Refusal(PENDING, SLOW.into())
}

const SLOW: &str = "a disk answers too slowly";

pub(super) fn is_slow(e: &crate::operation::Refusal) -> bool {
    pending(e) && e.1 == SLOW
}

fn pending_clean() -> crate::operation::Refusal {
    crate::operation::Refusal(PENDING, "waiting for clean md headers".into())
}

pub(super) fn pending(e: &crate::operation::Refusal) -> bool {
    e.0 == PENDING
}

fn array_settled(md: &str) -> Result<()> {
    let dev = std::fs::canonicalize(md).map_err(unavailable)?;
    let name = dev
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| invalid("invalid md name"))?;
    let state = format!("/sys/block/{name}/md/array_state");
    match std::fs::read_to_string(state).map_err(unavailable)?.trim() {
        "clean" | "read-auto" | "readonly" => Ok(()),
        "active" | "active-idle" | "write-pending" => Err(pending_clean()),
        _ => Err(invalid("unexpected md state")),
    }
}

fn sample_events(pool: &str, set: &ParitySet) -> Result<Vec<u64>> {
    let md = md_device_path(pool, &set.home_id);
    array_settled(&md)?;
    let counts = clean_events(pool, set)?;
    array_settled(&md)?;
    Ok(counts)
}

fn events(pool: &str, set: &ParitySet) -> Result<Vec<u64>> {
    let home = mount_path(pool, &set.home_id);
    settled_events(&md_device_path(pool, &set.home_id), &home, || {
        sample_events(pool, set)
    })
}

/// Nothing may have moved the counts of a complete array while it was closed.
/// Without one of its members it counts at every clean mark, never backwards.
/// So does a complete one each time the copy to a new disk starts or pauses.
fn counts_follow(members: &[ParityMember], copies: bool, now: &[u64], known: &[u64]) -> bool {
    if complete(members) && !copies {
        return now == known;
    }
    now.len() == known.len() && now.iter().zip(known).all(|(now, known)| now >= known)
}

fn tier_counts_follow(
    set: &ParitySet,
    now: &BTreeMap<String, Vec<u64>>,
    known: &BTreeMap<String, Vec<u64>>,
) -> bool {
    now.len() == set.extra_tiers.len()
        && set.extra_tiers.iter().all(|t| {
            now.get(&t.md_uuid)
                .zip(known.get(&t.md_uuid))
                .is_some_and(|(now, known)| counts_follow(&t.members, false, now, known))
        })
}

fn written(md: &str) -> Option<u64> {
    let dir = md_dir(md).ok()?;
    let stat = std::fs::read_to_string(dir.parent()?.join("stat")).ok()?;
    stat.split_whitespace().nth(6)?.parse().ok()
}

fn settled_events(md: &str, home: &str, sample: impl Fn() -> Result<Vec<u64>>) -> Result<Vec<u64>> {
    // The safe-mode delay spans ordinary writes. A pending sample cannot
    // authorize a turn, but carries no evidence of an incident either.
    let mut start = Instant::now();
    let (mut nudged, mut held) = (false, false);
    let mut _still = None;
    let mut first = None;
    loop {
        match sample() {
            Err(e) if pending(&e) && start.elapsed() < Duration::from_secs(3) => {
                let initial = first.get_or_insert_with(|| written(md));
                let late = nudged || start.elapsed() > Duration::from_millis(500);
                // A slow save can finish after the first look, so keep looking until saves are held once.
                let saving = late && !held && initial.is_some() && written(md) > *initial;
                if saving {
                    held = true;
                    _still =
                        super::app_folders::hold(home, Instant::now() + Duration::from_secs(5));
                }
                if saving || (late && !nudged) {
                    nudged = true;
                    start = Instant::now();
                    if let Err(e) = expire_safe_mode(md) {
                        tracing::warn!(md, %e, "md could not be asked to settle");
                    }
                }
                std::thread::sleep(Duration::from_millis(20))
            }
            result => return result,
        }
    }
}

/// md can miss its safe-mode timer and then calls an idle array active until
/// the next write. Shortening the delay fires the timer again. md still marks
/// the array clean only when no write is in flight.
fn expire_safe_mode(md: &str) -> Result<()> {
    let real = std::fs::canonicalize(md).map_err(unavailable)?;
    let name = real
        .file_name()
        .ok_or_else(|| invalid("invalid md device name"))?;
    let path = Path::new("/sys/block")
        .join(name)
        .join("md/safe_mode_delay");
    let delay = std::fs::read_to_string(&path).map_err(unavailable)?;
    std::fs::write(&path, "0.001").map_err(unavailable)?;
    std::fs::write(&path, delay.trim()).map_err(unavailable)
}

fn complete(members: &[ParityMember]) -> bool {
    there(members).count() == members.len()
}
fn there(members: &[ParityMember]) -> impl Iterator<Item = &ParityMember> {
    members.iter().filter(|m| !m.absent.0)
}
pub(super) fn absent_slots(members: &[ParityMember]) -> Vec<usize> {
    let absent = |(slot, m): (usize, &ParityMember)| m.absent.0.then_some(slot);
    members.iter().enumerate().filter_map(absent).collect()
}
fn clean_events(pool: &str, set: &ParitySet) -> Result<Vec<u64>> {
    agreed_events(header::base(pool, set, OPEN_TIMEOUT)?)
}

/// Checksum errors covered by a full check or confined to md metadata. Kept outside the
/// process, because the mappings and their counts survive a service restart.
static REPAIRED: LazyLock<Mutex<Repaired>> = LazyLock::new(|| {
    let saved = std::fs::read(REPAIRED_FILE)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok());
    Mutex::new(saved.unwrap_or_default())
});
const REPAIRED_FILE: &str = "/run/enzimos-server/parity-repaired.json";

/// The count of each mapping, and the sequence number of its device. A mapping
/// that is opened again counts from zero and gets a new number.
#[derive(Default, Serialize, Deserialize)]
struct Repaired(BTreeMap<String, (u64, u64)>);

impl Repaired {
    fn of(&self, dm: &str) -> Result<u64> {
        let seq = Self::sequence(dm)?;
        Ok(self.0.get(dm).filter(|e| e.0 == seq).map_or(0, |e| e.1))
    }
    fn set(&mut self, dm: String, count: u64) -> Result<()> {
        self.0.insert(dm.clone(), (Self::sequence(&dm)?, count));
        Ok(())
    }
    fn save(&self) -> Result<()> {
        let tmp = format!("{REPAIRED_FILE}.new");
        std::fs::write(&tmp, serde_json::to_vec(self).map_err(invalid)?)
            .and_then(|()| std::fs::rename(&tmp, REPAIRED_FILE))
            .map_err(unavailable)
    }
    fn sequence(dm: &str) -> Result<u64> {
        let real = std::fs::canonicalize(format!("/dev/mapper/{dm}")).map_err(unavailable)?;
        let name = real.file_name().ok_or_else(|| invalid("invalid mapping"))?;
        std::fs::read_to_string(Path::new("/sys/block").join(name).join("diskseq"))
            .map_err(unavailable)?
            .trim()
            .parse()
            .map_err(invalid)
    }
}

fn verify_checksums(md: Option<&Path>, dm: &str) -> Result<()> {
    let n = super::ssd_tier::dm_integrity_mismatches(dm)?;
    if n == 0 {
        return Ok(());
    }
    let known = REPAIRED.lock().map_err(unavailable)?.of(dm)?;
    if n > known
        && let Some(md) = md
        && let Some(seq) = flush::metadata_sequence(md, dm, n)?
        && super::ssd_tier::dm_integrity_mismatches(dm)? == n
        && Repaired::sequence(dm)? == seq
    {
        tracing::warn!(dm, n, known, "checksum failures confined to md metadata");
        let mut repaired = REPAIRED.lock().map_err(unavailable)?;
        require(
            repaired.of(dm)? == known,
            "checksum count changed during verification",
        )?;
        repaired.0.insert(dm.to_owned(), (seq, n));
        if let Err(e) = repaired.save() {
            tracing::warn!(%e, "a restart of the service will ask for another check");
        }
        return Ok(());
    }
    require(
        n == known,
        &format!("dm-integrity {dm} has {n} mismatches, {known} accounted for"),
    )
}

fn mappings(pool: &str, set: &ParitySet) -> Vec<(String, String)> {
    let base = set
        .members
        .iter()
        .map(|m| (dm_name(pool, &m.member_guid, &set.home_id), &m.member_guid));
    let extra = set.extra_tiers.iter().flat_map(|t| {
        t.members.iter().map(|m| {
            let dm = span::tier_dm_name(pool, &m.member_guid, &set.home_id, t.tier_index);
            (dm, &m.member_guid)
        })
    });
    base.chain(extra).map(|(dm, m)| (dm, m.clone())).collect()
}

/// What the kernel says about an array. Unlike `mdadm --detail` this touches
/// no disk, so it doesn't wait for one that hangs.
pub(super) fn md_dir(dev: &str) -> Result<PathBuf> {
    let real = std::fs::canonicalize(dev).map_err(unavailable)?;
    let name = real
        .file_name()
        .ok_or_else(|| invalid("invalid md device name"))?;
    Ok(Path::new("/sys/block").join(name).join("md"))
}

pub(super) fn md_field(md: &Path, key: &str) -> Result<String> {
    std::fs::read_to_string(md.join(key))
        .map(|s| s.trim().to_owned())
        .map_err(|e| unavailable(format!("md {key}: {e}")))
}

/// The entry of the disk in a slot. The kernel's own link to it, `rdN`, is
/// gone once a replacement has taken over from another disk.
fn md_slot(md: &Path, slot: usize) -> Result<String> {
    find_slot(md, slot)?.ok_or_else(|| unavailable(format!("no disk in place {slot} of the array")))
}

fn find_slot(md: &Path, slot: usize) -> Result<Option<String>> {
    let read = |key: &str| match std::fs::read_to_string(md.join(key)) {
        Ok(text) => Ok(Some(text.trim().to_owned())),
        // The disk was removed from the array since it was listed.
        Err(e) if e.kind() == ErrorKind::NotFound || e.raw_os_error() == Some(libc::ENODEV) => {
            Ok(None)
        }
        Err(e) => Err(unavailable(format!("md {key}: {e}"))),
    };
    let mut found = None;
    for entry in std::fs::read_dir(md).map_err(unavailable)? {
        let entry = entry.map_err(unavailable)?.file_name();
        let Some(entry) = entry.to_str().filter(|e| e.starts_with("dev-")) else {
            continue;
        };
        if read(&format!("{entry}/slot"))? != Some(slot.to_string()) {
            continue;
        }
        // Until a replacement has all data, both disks have the same slot.
        let Some(state) = read(&format!("{entry}/state"))? else {
            continue;
        };
        if state.split(',').any(|s| s == "replacement") {
            continue;
        }
        require(
            found.replace(entry.to_owned()).is_none(),
            "two disks in one place of the array",
        )?;
    }
    Ok(found)
}

/// Every slot of the array holds its own mapping, given as name and UUID, and
/// works. A slot given as None has lost its disk.
fn all_in_place(
    md: &Path,
    level: &str,
    uuid: &str,
    slots: Vec<Option<(String, &str)>>,
) -> Result<()> {
    let field = |key: &str| md_field(md, key);
    let hex = |s: &str| s.replace([':', '-'], "");
    require(
        field("level")? == level
            && field("raid_disks")? == slots.len().to_string()
            && hex(&field("uuid")?) == hex(uuid),
        "running md array level, width or UUID mismatch",
    )?;
    let absent = slots.iter().filter(|s| s.is_none()).count();
    require(
        field("degraded")? == absent.to_string(),
        "parity set lost a disk",
    )?;
    for (slot, there) in slots.iter().enumerate() {
        let Some((name, dm_uuid)) = there else {
            continue;
        };
        let disk = md_slot(md, slot)?;
        let state = field(&format!("{disk}/state"))?;
        require(
            state.split(',').any(|s| s == "in_sync") && !state.contains("faulty"),
            "parity set lost a disk",
        )?;
        require(
            field(&format!("{disk}/block/dm/name"))? == *name
                && field(&format!("{disk}/block/dm/uuid"))? == *dm_uuid,
            "md component dm-integrity mapping identity mismatch",
        )?;
    }
    Ok(())
}

/// During a copy only the original survivors prove access. md can finish
/// between any two reads, before the layout names the new member.
fn recovering(
    pool: &str,
    set: &ParitySet,
    spare: Option<&ParityMember>,
    joining: bool,
) -> Result<()> {
    let md = md_dir(&md_device_path(pool, &set.home_id))?;
    let field = |key: &str| md_field(&md, key);
    let [slot] = absent_slots(&set.members)[..] else {
        return Err(invalid("unexpected number of missing disks"));
    };
    let mut slots: Vec<_> = set
        .members
        .iter()
        .map(|m| (!m.absent.0).then(|| (dm_name(pool, &m.member_guid, &set.home_id), &*m.dm_uuid)))
        .collect();
    let action = field("sync_action")?;
    require(
        field("consistency_policy")? == "ppl"
            && field("chunk_size")? == set.chunk_bytes.to_string()
            && (action == "idle"
                || spare.is_some() && (action == "recover" || joining && action == "frozen")),
        "unexpected parity recovery",
    )?;
    if let Some(disk) = find_slot(&md, slot)? {
        let member = spare.ok_or_else(|| invalid("unexpected disk in the empty slot"))?;
        require(
            field(&format!("{disk}/block/dm/name"))?
                == dm_name(pool, &member.member_guid, &set.home_id)
                && field(&format!("{disk}/block/dm/uuid"))? == member.dm_uuid,
            "unexpected recovery disk",
        )?;
    }
    let check = |slots| all_in_place(&md, "raid5", &set.md_uuid, slots);
    if field("degraded")? == "1" {
        match check(slots.clone()) {
            Ok(()) => return no_mismatches(pool, set),
            Err(e) if field("degraded")? != "0" => return Err(e),
            Err(_) => (),
        }
    }
    let member = spare.ok_or_else(|| invalid("unexpected disk in the empty slot"))?;
    slots[slot] = Some((
        dm_name(pool, &member.member_guid, &set.home_id),
        &member.dm_uuid,
    ));
    check(slots)?;
    no_mismatches(pool, set)
}

fn healthy(pool: &str, set: &ParitySet, examine: bool, checking: bool) -> Result<()> {
    let md = md_dir(&md_device_path(pool, &set.home_id))?;
    let field = |key: &str| md_field(&md, key);
    let partner = partner::of(&set.home_id);
    let placed = |handed_over: bool| {
        let members = set.members.iter().map(|m| match &partner {
            Some(p) if handed_over && p.old == m.member_guid => &p.new,
            _ => m,
        });
        let slots = members.map(|m| {
            (!m.absent.0).then(|| (dm_name(pool, &m.member_guid, &set.home_id), &*m.dm_uuid))
        });
        let level = if dual(set) { "raid6" } else { "raid5" };
        all_in_place(&md, level, &set.md_uuid, slots.collect())
    };
    let mut place = placed(false);
    if partner.is_some() {
        let end = Instant::now() + Duration::from_secs(3);
        while place.is_err() && field("degraded")? == "0" && Instant::now() < end {
            place = placed(true).or_else(|_| {
                std::thread::sleep(Duration::from_millis(20));
                placed(false)
            });
        }
    }
    place?;
    require(
        field("chunk_size")? == set.chunk_bytes.to_string(),
        "unexpected parity chunk size",
    )?;
    let sync = |key: &str| {
        let value = field(key)?;
        let copies = partner.is_some();
        Ok(match (key, value.as_str()) {
            ("sync_action", "recover" | "frozen") if copies => "idle".into(),
            // The copy leaves the count of the resync before it as it was.
            ("last_sync_action", "recover") if copies => "resync".into(),
            _ => value,
        })
    };
    check_sync(|policy| protects(set, policy), sync, checking)?;
    // A check finds errors and repairs them, and judges them at its end.
    if !checking {
        for pm in set.members.iter().filter(|m| !m.absent.0) {
            verify_checksums(Some(&md), &dm_name(pool, &pm.member_guid, &set.home_id))?;
        }
    }
    for tier in &set.extra_tiers {
        span::verify_tier_healthy(pool, &set.home_id, tier, examine, checking)?;
    }
    if examine {
        events(pool, set)?;
    }
    Ok(())
}

/// A check that runs while the set is in use found no wrong parity so far. What
/// a resync after a power cut counted, it made consistent.
fn no_mismatches(pool: &str, set: &ParitySet) -> Result<()> {
    let copies = partner::of(&set.home_id).is_some();
    for md in span::all_tier_md_paths(pool, set) {
        let last = reshape::sys(&md, "last_sync_action")?;
        require(
            reshape::sys(&md, "mismatch_cnt")? == "0"
                || last == "resync"
                || copies && last == "recover",
            "parity mismatch count is nonzero",
        )?;
    }
    Ok(())
}

/// No array of the set lost another disk. Asks the kernel only.
pub(super) fn protected_now(pool: &str, set: &ParitySet) -> Result<()> {
    check_protection(pool, set, || session::filled(pool, set))
}

fn check_protection(pool: &str, set: &ParitySet, filled: impl Fn() -> Result<bool>) -> Result<()> {
    for (tier, members) in set.groups() {
        let dev = span::tier_md_path(pool, &set.home_id, tier);
        let absent = absent_slots(members).len();
        let real = std::fs::canonicalize(&dev).map_err(unavailable)?;
        let name = real
            .file_name()
            .ok_or_else(|| invalid("invalid md device name"))?;
        let md = Path::new("/sys/block").join(name).join("md");
        let field = |key| std::fs::read_to_string(md.join(key)).map_err(unavailable);
        let degraded = field("degraded")?;
        require(
            (degraded.trim() == absent.to_string()
                || tier == 0 && absent == 1 && degraded.trim() == "0" && filled()?)
                && matches!(
                    field("array_state")?.trim(),
                    "clean" | "active" | "active-idle" | "write-pending"
                ),
            "parity set lost a disk",
        )?;
        flush::flushed(&Path::new("/sys/block").join(name))?;
    }
    Ok(())
}

pub(super) fn validate_parity_for_smb(
    store: &super::Store,
    pool: &str,
    layout: &super::Layout,
    ps: &ParitySet,
) -> Result<String> {
    session::validate(&store.journal, pool, ps, || {
        require(
            ps.state == ParitySetState::Ready
                && ps
                    .extra_tiers
                    .iter()
                    .all(|t| t.state == ParitySetState::Ready),
            "parity set or spanned tier is not Ready for SMB editing",
        )?;
        store.check_parity_admitted(pool, &ps.home_id)?;
        let md_dev = md_device_path(pool, &ps.home_id);
        let tier_devs = span::all_tier_md_paths(pool, ps);
        let tier_refs: Vec<&str> = tier_devs.iter().map(String::as_str).collect();
        let mount_dir = mount_path(pool, &ps.home_id);
        match layout
            .cache_attachments
            .iter()
            .find(|c| c.home_id == ps.home_id)
        {
            Some(ca)
                if matches!(
                    ca.ownership,
                    super::ssd_tier::CacheOwnership::Attached { .. }
                ) =>
            {
                require(
                    !ps.is_spanned(),
                    "spanned parity home cannot operate with an attached SSD cache",
                )?;
                require(
                    super::linux::mounted(&mount_dir, &ps.fs_uuid, 5)?,
                    "cached parity root unmounted",
                )?;
                super::ssd_tier::validate_cache_for_smb(
                    pool,
                    ca,
                    &md_dev,
                    &mount_dir,
                    Some(&store.journal),
                )?;
            }
            Some(ca)
                if matches!(
                    ca.ownership,
                    super::ssd_tier::CacheOwnership::Bypassed { .. }
                ) =>
            {
                require(
                    super::linux::mounted(&mount_dir, &ps.fs_uuid, 5)?
                        && super::readiness::verify_mount_backing_device_in_set(
                            &mount_dir, &tier_refs,
                        )?,
                    "bypassed parity root mount or backing device mismatch",
                )?;
                super::linux::no_device_errors(&mount_dir)?;
            }
            None => {
                require(
                    super::linux::mounted(&mount_dir, &ps.fs_uuid, 5)?
                        && super::readiness::verify_mount_backing_device_in_set(
                            &mount_dir, &tier_refs,
                        )?,
                    "bare parity root mount or backing device mismatch",
                )?;
                super::linux::no_device_errors(&mount_dir)?;
            }
            Some(_) => {
                return Err(invalid(
                    "parity cache attachment is in a transitional or broken state",
                ));
            }
        }
        Ok(mount_dir)
    })
}

pub(super) fn assemble_readonly(
    j: &super::journal::Journal,
    pool: &str,
    set: &ParitySet,
    members: &[Member],
) -> Result<()> {
    assemble_parity_set_ex(j, pool, set, members, None, false, false, false).map(|_| ())
}

/// The md event counts of the first group, and of the others by array UUID.
type EventProof = (Vec<u64>, BTreeMap<String, Vec<u64>>);

// The session guard is the only caller allowed to request writable assembly.
#[allow(clippy::too_many_arguments)]
fn assemble_parity_set_ex(
    j: &super::journal::Journal,
    pool: &str,
    set: &ParitySet,
    present_members: &[Member],
    proof: Option<&EventProof>,
    skip_mount: bool,
    live: bool,
    hold: bool,
) -> Result<bool> {
    let md_dev = md_device_path(pool, &set.home_id);
    let dir = mount_path(pool, &set.home_id);
    if set.state == ParitySetState::Initialising || set.state == ParitySetState::DirtyDegraded {
        // Withdraw any existing mount before refusing assembly.
        freeze_mount_readonly(pool, set)?;
        return Err(invalid(
            "parity set requires recovery or controlled maintenance before assembly",
        ));
    }
    let want_ro = set.state == ParitySetState::Frozen || proof.is_none();
    let partner = partner::beside(set);
    let copies = partner.is_some();
    let mounted_root = !skip_mount && mounted(&dir, &set.fs_uuid, 5)?;
    if mounted_root || Path::new(&md_dev).try_exists().map_err(unavailable)? {
        let ro = if want_ro {
            verify_running_md_geometry(
                pool,
                &md_dev,
                set,
                set.members.len().saturating_sub(1),
                false,
            )?;
            true
        } else {
            healthy(pool, set, false, false)?;
            // The session counts a home in use again once this is over.
            let sample = || -> Result<EventProof> {
                Ok((events(pool, set)?, span::all_extra_tier_events(pool, set)?))
            };
            !live
                && match sample() {
                    Err(e) if pending(&e) => true,
                    sample => {
                        let now = sample?;
                        proof.is_none_or(|known| {
                            !counts_follow(&set.members, copies, &now.0, &known.0)
                                || !tier_counts_follow(set, &now.1, &known.1)
                        })
                    }
                }
        };
        if ro {
            freeze_mount_readonly(pool, set)?;
        }
        if !skip_mount {
            if !mounted_root {
                require(
                    command("blkid", &["-s", "UUID", "-o", "value", &md_dev])?.trim()
                        == set.fs_uuid,
                    "unexpected assembled parity filesystem",
                )?;
                if hold && ro {
                    // A service restart may have left only the first array.
                    for tier in &set.extra_tiers {
                        span::assemble_extra_tier(
                            j,
                            pool,
                            &set.home_id,
                            tier,
                            set.marks.as_ref(),
                            present_members,
                            true,
                            true,
                        )?;
                    }
                    mount_held(pool, set)?;
                } else {
                    mount_root(&md_dev, &dir, if ro { "ro" } else { "rw" })?;
                }
            }
            require(
                super::guard::verify_mount_for_teardown(&dir, Some(&set.fs_uuid), Some(&md_dev))?,
                "wrong parity mount source",
            )?;
            if !ro && !super::activation::option(&dir, "rw")? {
                restore(pool, set)?;
            }
        }
        return Ok(ro);
    }

    let mut dm_paths = Vec::new();
    let mut volumes = Vec::new();
    let mut opened_names = Vec::new();
    let close_opened = |names: &[String]| {
        for n in names {
            // Own just-opened dm-integrity mapping routed through central guard.
            let _ = super::guard::verified_dm_close(n, None, None);
        }
    };

    for pm in &set.members {
        let Some(member) = present_members
            .iter()
            .find(|m| m.records_guid == pm.member_guid)
        else {
            continue;
        };
        let lv = parity_lv_path(pool, member, &set.home_id);
        if !Path::new(&lv).try_exists().map_err(unavailable)? {
            continue;
        }
        // Verify exact LV UUID before opening dm-integrity.
        let actual_lv_uuid = lvm_on(member, "lvs", &["--noheadings", "-o", "lv_uuid", &lv])?
            .trim()
            .to_owned();
        if actual_lv_uuid != pm.lv_uuid {
            close_opened(&opened_names);
            return Err(invalid("parity member LV UUID mismatch"));
        }
        let name = dm_name(pool, &pm.member_guid, &set.home_id);
        if checksums::is_broken(&name) {
            continue;
        }
        let mapper = format!("/dev/mapper/{name}");
        if !Path::new(&mapper).try_exists().map_err(unavailable)? {
            if let Err(e) = checksums::open_marked(&lv, &name, set.marks.as_ref()) {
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
            return Err(invalid("parity member dm-integrity UUID mismatch"));
        }
        dm_paths.push(mapper);
        volumes.push(Volume {
            disk: member.clone(),
            path: lv,
            name,
            marks: set.marks.clone(),
        });
    }
    let mut copy = None;
    if let Some(partner) = &partner {
        let new = present_members
            .iter()
            .find(|m| m.records_guid == partner.new.member_guid)
            .ok_or_else(|| unavailable("the new disk is missing"))
            .and_then(|disk| {
                let name = open_closed(pool, set, present_members, None, &partner.new)?;
                Ok(Volume {
                    disk: disk.clone(),
                    path: parity_lv_path(pool, disk, &set.home_id),
                    name,
                    marks: set.marks.clone(),
                })
            });
        match new {
            Ok(volume) => {
                copy = Some(format!("/dev/mapper/{}", volume.name));
                volumes.push(volume);
            }
            Err(e) => {
                close_opened(&opened_names);
                return Err(e);
            }
        }
    }
    if let Err(e) = checksums::settle(&volumes) {
        close_opened(&opened_names);
        return Err(e);
    }
    dm_paths.retain(|path| !checksums::is_broken(&path["/dev/mapper/".len()..]));
    // One that isn't in the array has no header.
    copy = copy.filter(|path| reshape::live::resumable(path).unwrap_or(false));

    if dm_paths.is_empty() {
        if set.is_spanned()
            && !skip_mount
            && span::try_salvage_extra_tiers(j, pool, set, present_members, hold)?
        {
            return Ok(true);
        }
        return Err(invalid("no present parity members"));
    }

    // Strict per-member examine gate BEFORE any mdadm --assemble.
    let mut per_member_out = Vec::with_capacity(dm_paths.len());
    for p in &dm_paths {
        let out = command("mdadm", &["--examine", p]);
        match out.map(|out| if copies { own_slots(&out) } else { out }) {
            Ok(out)
                if parse_member_header(&out)
                    .is_ok_and(|m| m.dual == dual(set) && (m.protected || want_ro)) =>
            {
                per_member_out.push(out)
            }
            Ok(_) => {
                close_opened(&opened_names);
                if set.is_spanned()
                    && !skip_mount
                    && span::try_salvage_extra_tiers(j, pool, set, present_members, hold)?
                {
                    return Ok(true);
                }
                return Err(invalid("unexpected md member protection"));
            }
            Err(e) => {
                close_opened(&opened_names);
                if set.is_spanned()
                    && !skip_mount
                    && span::try_salvage_extra_tiers(j, pool, set, present_members, hold)?
                {
                    return Ok(true);
                }
                return Err(e);
            }
        }
    }
    let refs: Vec<&str> = per_member_out.iter().map(String::as_str).collect();
    let decision = classify_per_member_examine(
        &set.md_uuid,
        set.data_offset_sectors,
        set.members.len() as u32,
        &refs,
    );
    let absent = absent_slots(&set.members);
    // Outside the erased part every read fails, so nothing may write there.
    let beyond = set.ready.is_some()
        && !refs.iter().all(|out| {
            parse_member_header(out).is_ok_and(|m| super::ready::covers(set, m.used_sectors))
        });
    if beyond {
        tracing::error!(pool, home = %set.home_id, "the array is larger than what is prepared");
    }
    let hold = hold || beyond;
    // The partial parity log repairs what a power cut interrupted.
    let logged = !absent.is_empty()
        && !hold
        && (refs.iter()).all(|out| parse_member_header(out).is_ok_and(|m| m.has_ppl));
    match decision {
        ExamineDecision::DirtyDegradedOffline if logged => {}
        ExamineDecision::AmbiguousOffline | ExamineDecision::DirtyDegradedOffline => {
            close_opened(&opened_names);
            rebuild::note_dirty(
                pool,
                &set.home_id,
                rebuild_may_damage(set.members.len(), &refs),
            );
            let slot_of = |path: &String| {
                set.members.iter().position(|pm| {
                    *path
                        == format!(
                            "/dev/mapper/{}",
                            dm_name(pool, &pm.member_guid, &set.home_id)
                        )
                })
            };
            let headers: Option<Vec<_>> = dm_paths
                .iter()
                .zip(&refs)
                .map(|(path, out)| Some((slot_of(path)?, parse_member_header(out).ok()?)))
                .collect();
            let spare = 1 + usize::from(dual(set));
            let together = |h: &Vec<_>| {
                all_stopped(h, spare)
                    || in_use_at_stop(h, spare).is_some()
                    || set.extra_tiers.is_empty() && stopped_at_loss(h, spare).is_some()
            };
            if headers.as_ref().is_some_and(together) {
                session::note_stopped_together(pool, &set.home_id);
            }
            if let Some(slots) = headers.and_then(|headers| {
                left_behind(
                    &set.members,
                    &set.md_uuid,
                    set.data_offset_sectors,
                    spare,
                    &headers,
                )
            }) {
                session::note_behind(pool, &set.home_id, &set.members, &slots);
            }
            // Tier-independent salvage: if Tier 0 lost >= 2 disks (e.g. both small disks dead),
            // assemble surviving extra tiers and mount ro,degraded,rescue=nologreplay.
            if set.is_spanned()
                && !skip_mount
                && span::try_salvage_extra_tiers(j, pool, set, present_members, hold)?
            {
                return Ok(true);
            }
            return Err(invalid(
                "parity set is dirty-degraded or ambiguous; kept offline pending controlled maintenance",
            ));
        }
        _ => {}
    }

    // Compare the captured headers before assembly can update any superblock.
    let mut effective_ro =
        want_ro || hold || decision != clean(&set.members) || !same_events(&refs);
    if !effective_ro {
        let captured = check_running_events(
            dual(set),
            &set.md_uuid,
            set.data_offset_sectors,
            set.members.len(),
            &absent,
            |slot| {
                per_member_out
                    .get(slot - absent.iter().filter(|a| **a < slot).count())
                    .cloned()
                    .ok_or_else(|| invalid("missing parity slot"))
            },
        );
        match captured {
            Ok(counts) => effective_ro = proof.is_none_or(|p| counts != p.0),
            Err(e) => {
                close_opened(&opened_names);
                return Err(e);
            }
        }
    }

    // In the resync after a power cut, Linux can count blocks as copied to the
    // new disk that it never read. Only a copy that was paused may go on.
    let paused = |new: &ParityMember| {
        let head = header::roles(dm_name(pool, &new.member_guid, &set.home_id), set);
        let known = proof.and_then(|p| p.0.first());
        head.is_ok_and(|h| !h.dirty && Some(&h.events) == known)
    };
    if let Some(partner) = &partner
        && (effective_ro || !paused(&partner.new))
        && let Some(path) = copy.take()
        && let Err(e) = command("mdadm", &["--zero-superblock", &path])
    {
        close_opened(&opened_names);
        return Err(e);
    }

    let mut asm_args: Vec<&str> = vec!["--assemble", "--run", &md_dev];
    if hold {
        // The counters must stay as they were when the disk went missing.
        asm_args.push("--readonly");
    }
    for p in dm_paths.iter().chain(&copy) {
        asm_args.push(p);
    }
    missed::before_assembly(j, pool, &set.home_id, 0, &set.members, &asm_args);
    if let Err(e) = command("mdadm", &asm_args) {
        close_opened(&opened_names);
        if set.is_spanned()
            && !skip_mount
            && span::try_salvage_extra_tiers(j, pool, set, present_members, hold)?
        {
            return Ok(true);
        }
        return Err(e);
    }

    if copy.is_some()
        && let Err(e) = reshape::live::freeze(&md_dev)
    {
        close_opened(&opened_names);
        return Err(e);
    }

    let allowed_dm_names = running_names(pool, set);
    if let Err(e) = verify_running_md_geometry(pool, &md_dev, set, dm_paths.len(), !effective_ro) {
        // Own just-assembled array (verified via guard against our set's components).
        let _ = super::guard::verified_md_stop(&md_dev, None, &allowed_dm_names);
        close_opened(&opened_names);
        return Err(e);
    }

    // Verify resulting btrfs filesystem UUID before mounting.
    let actual_fs = command("blkid", &["-s", "UUID", "-o", "value", &md_dev])?
        .trim()
        .to_owned();
    if actual_fs != set.fs_uuid {
        let _ = super::guard::verified_md_stop(&md_dev, Some(&set.md_uuid), &allowed_dm_names);
        close_opened(&opened_names);
        return Err(invalid("assembled parity filesystem UUID mismatch"));
    }

    rebuild::note_dirty(pool, &set.home_id, false);

    // Assemble extra tiers (if spanned) before mounting Btrfs so all devids are present.
    // If >= 1 tier fails to assemble while >= 1 other tier is online, mount ro,degraded salvage!
    let mut missing_tier = false;
    for tier in &set.extra_tiers {
        match span::assemble_extra_tier(
            j,
            pool,
            &set.home_id,
            tier,
            set.marks.as_ref(),
            present_members,
            effective_ro,
            hold,
        ) {
            Ok(tier_ro) => {
                effective_ro |= tier_ro;
            }
            Err(e) => {
                tracing::warn!(
                    pool,
                    home = %set.home_id,
                    tier = tier.tier_index,
                    error = %e,
                    "spanned parity tier offline; switching to read-only degraded salvage mount"
                );
                missing_tier = true;
                effective_ro = true;
            }
        }
    }

    if !effective_ro {
        healthy(pool, set, false, false)?;
        let now = (events(pool, set)?, span::all_extra_tier_events(pool, set)?);
        effective_ro = proof.is_none_or(|known| {
            !counts_follow(&set.members, copies, &now.0, &known.0)
                || !tier_counts_follow(set, &now.1, &known.1)
        });
    }
    if !skip_mount {
        if missing_tier {
            span::mount_spanned_salvage(pool, set, &md_dev)?;
            return Ok(true);
        }
        if hold {
            mount_held(pool, set)?;
        } else {
            mount_root(&md_dev, &dir, if effective_ro { "ro" } else { "rw" })?;
        }
        // Re-check degraded state immediately after writable mount; withdraw rw if a member dropped in between.
        if !effective_ro
            && let Err(e) =
                verify_running_md_geometry(pool, &md_dev, set, present(&set.members), true)
        {
            if let Err(we) = freeze_mount_readonly(pool, set) {
                return Err(unavailable(format!(
                    "post-mount geometry failed ({e}) AND write withdrawal failed ({we})"
                )));
            }
            return Err(e);
        }
    }
    Ok(effective_ro)
}

/// Opens a set for reading without writing the newest saves to their place.
fn mount_held(pool: &str, set: &ParitySet) -> Result<()> {
    let dev = md_device_path(pool, &set.home_id);
    let dir = mount_path(pool, &set.home_id);
    if !super::activation::unreplayed(&span::all_tier_md_paths(pool, set)) {
        return mount_root(&dev, &dir, "ro");
    }
    mount_unreplayed(&dev, &dir)
}

pub(super) fn mount_unreplayed(dev: &str, dir: &str) -> Result<()> {
    super::activation::mount_point(dir)?;
    let opts = "ro,rescue=nologreplay,nodev,nosuid,noexec,subvolid=5";
    command("mount", &["-t", "btrfs", "-o", opts, dev, dir])?;
    require(
        super::activation::option(dir, "ro")?,
        "unexpected parity mount mode",
    )
}

// A read-only recovery mount permits Btrfs tree-log replay. It grants no SMB access.
fn mount_root(dev: &str, dir: &str, mode: &str) -> Result<()> {
    super::activation::mount_point(dir)?;
    command(
        "mount",
        &[
            "-t",
            "btrfs",
            "-o",
            &format!("{mode},nodev,nosuid,noexec,subvolid=5"),
            dev,
            dir,
        ],
    )?;
    require(
        super::activation::option(dir, &mode[..2])?,
        "unexpected parity mount mode",
    )
}

/// Remounts a damaged parity set read-only (or unmounts if remount fails) and verifies write withdrawal.
pub fn freeze_mount_readonly(pool: &str, set: &ParitySet) -> Result<()> {
    let dir = mount_path(pool, &set.home_id);
    if !mounted(&dir, &set.fs_uuid, 5)? {
        return Ok(());
    }
    let _ = command("mount", &["-o", "remount,ro", &dir]);
    let is_ro = command("findmnt", &["-rn", "-o", "OPTIONS", "--mountpoint", &dir])
        .map(|o| o.trim().split(',').any(|x| x == "ro"))
        .unwrap_or(false);
    if is_ro {
        return Ok(());
    }
    // A cached home has the same filesystem UUID but a different block device.
    super::guard::verified_unmount_opt(&dir, Some(&set.fs_uuid), None)?;
    require(
        !mounted(&dir, &set.fs_uuid, 5)?,
        "failed to withdraw writable parity mount",
    )?;
    Ok(())
}

type Cache = super::ssd_tier::CacheAttachmentRecord;

pub(super) fn restore(pool: &str, set: &ParitySet) -> Result<()> {
    let dir = mount_path(pool, &set.home_id);
    require(
        super::activation::option(&dir, "ro")?,
        "parity check requires read-only mount",
    )?;
    command("mount", &["-o", "remount,rw", &dir])?;
    require(
        mounted(&dir, &set.fs_uuid, 5)? && super::activation::option(&dir, "rw")?,
        "parity remount failed",
    )
}

pub(super) fn check_source(pool: &str, set: &ParitySet, cache: Option<&Cache>) -> Result<()> {
    let dir = mount_path(pool, &set.home_id);
    let md = md_device_path(pool, &set.home_id);
    require(mounted(&dir, &set.fs_uuid, 5)?, "parity filesystem missing")?;
    if let Some(ca) = cache {
        require(
            ca.home_id == set.home_id && ca.origin_uuid == set.fs_uuid && ca.finish_durable,
            "cache identity mismatch",
        )?;
        match ca.ownership {
            super::ssd_tier::CacheOwnership::Attached { .. } => {
                return super::ssd_tier::validate_cache_for_smb(pool, ca, &md, &dir, None);
            }
            super::ssd_tier::CacheOwnership::Bypassed { .. } => (),
            _ => return Err(invalid("cache transition prevents verification")),
        }
    }
    require(
        super::readiness::verify_mount_backing_device_in_set(&dir, &[&md])?,
        "wrong parity filesystem source",
    )
}

/// Checks every group of the set, one after the other. Stops at the first group
/// that is not proven clean and returns its result.
fn run_verified_md_check(
    pool: &str,
    set: &ParitySet,
    cache: Option<&Cache>,
    planned: bool,
) -> Result<ScrubProof> {
    let md_dev = md_device_path(pool, &set.home_id);
    let geometry = || {
        check_source(pool, set, cache)?;
        verify_running_md_geometry(pool, &md_dev, set, set.members.len(), false)
    };
    geometry()?;
    let check = |dev: &str| {
        let real = std::fs::canonicalize(dev).map_err(unavailable)?;
        let kname = real
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| invalid("invalid md device name"))?;
        observe_md_check(kname, planned.then_some(pool))
    };
    let mut proof = check(&md_dev)?;
    geometry()?;
    for tier in &set.extra_tiers {
        if verify_scrub_completion(&proof).is_err() {
            break;
        }
        span::verify_tier_identity(pool, &set.home_id, tier)?;
        proof = check(&span::tier_md_path(pool, &set.home_id, tier.tier_index))?;
        span::verify_tier_identity(pool, &set.home_id, tier)?;
        geometry()?;
    }
    Ok(proof)
}

/// Runs a full md `check` and collects the proof that it covered everything.
/// It makes room for saves only when it is a `planned` check of that pool.
pub(super) fn observe_md_check(kname: &str, planned: Option<&str>) -> Result<ScrubProof> {
    let md_sys = format!("/sys/block/{kname}/md");
    // md refuses a check while it brings the disks back in line after an
    // unclean stop, which can take hours.
    while std::fs::read_to_string(format!("{md_sys}/sync_action"))
        .map_err(unavailable)?
        .trim()
        == "resync"
    {
        require(
            !super::writers::cohort::stopping(),
            "the server is stopping",
        )?;
        std::thread::sleep(Duration::from_secs(1));
    }

    let mut kmsg = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open("/dev/kmsg")
        .map_err(unavailable)?;
    let mut raw_buf = [0u8; 8192];
    let mut last_seq: Option<u64> = None;
    loop {
        match kmsg.read(&mut raw_buf) {
            Ok(0) => break,
            Ok(n) => {
                if let Some((seq, _)) = parse_kmsg_line(&String::from_utf8_lossy(&raw_buf[..n])) {
                    last_seq = Some(seq);
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
            Err(e) if e.raw_os_error() == Some(libc::EPIPE) => continue,
            Err(e) => return Err(unavailable(e)),
        }
    }

    require(
        !super::writers::cohort::stopping(),
        "the server is stopping",
    )?;
    std::fs::write(format!("{md_sys}/sync_min"), "0").map_err(unavailable)?;
    std::fs::write(format!("{md_sys}/sync_max"), "max").map_err(unavailable)?;
    std::fs::write(format!("{md_sys}/sync_action"), "check").map_err(unavailable)?;
    let _pace = planned.map(|pool| super::scrub_pace::watch_array(pool, kname));

    struct KmsgState {
        last_seq: Option<u64>,
        started: bool,
        done_after_start: bool,
        interrupted: bool,
        log_gap: bool,
    }
    fn drain_kmsg(
        kmsg: &mut std::fs::File,
        kname: &str,
        raw_buf: &mut [u8; 8192],
        st: &mut KmsgState,
    ) -> Result<()> {
        loop {
            match kmsg.read(raw_buf) {
                Ok(0) => break,
                Ok(n) => {
                    let text = String::from_utf8_lossy(&raw_buf[..n]);
                    if let Some((seq, msg)) = parse_kmsg_line(&text) {
                        if let Some(prev) = st.last_seq
                            && seq > prev + 1
                        {
                            st.log_gap = true;
                        }
                        st.last_seq = Some(seq);
                        if matches_md_device(msg, kname) {
                            if msg.contains("check of RAID array")
                                || msg.contains("data-check of RAID array")
                            {
                                st.started = true;
                            }
                            if msg.contains("check interrupted")
                                || msg.contains("data-check interrupted")
                            {
                                st.interrupted = true;
                            }
                            if st.started
                                && (msg.contains("check done") || msg.contains("data-check done"))
                            {
                                st.done_after_start = true;
                            }
                        }
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(e) if e.raw_os_error() == Some(libc::EPIPE) => {
                    st.log_gap = true;
                }
                Err(e) => return Err(unavailable(e)),
            }
        }
        Ok(())
    }

    let mut st = KmsgState {
        last_seq,
        started: false,
        done_after_start: false,
        interrupted: false,
        log_gap: false,
    };
    let mut degraded_seen = false;
    let mut last_completed = String::new();
    let mut last_progress = Instant::now();

    let sync_action = || {
        std::fs::read_to_string(format!("{md_sys}/sync_action"))
            .map(|action| action.trim().to_owned())
            .map_err(unavailable)
    };
    loop {
        drain_kmsg(&mut kmsg, kname, &mut raw_buf, &mut st)?;
        let action = sync_action()?;
        let completed = progress(&format!("/dev/{kname}"))?;
        let deg = std::fs::read_to_string(format!("{md_sys}/degraded"))
            .map_err(unavailable)?
            .trim()
            .parse::<u64>()
            .unwrap_or(1);
        if deg > 0 {
            degraded_seen = true;
        }
        if completed != last_completed {
            last_completed = completed;
            last_progress = Instant::now();
        }
        if !matches!(action.as_str(), "check" | "idle") {
            // A rebuild, for one. It took the place of the check.
            st.interrupted = true;
            break;
        }
        if action == "idle"
            && (st.done_after_start || st.interrupted || st.log_gap || degraded_seen)
        {
            break;
        }
        if action == "idle" && last_progress.elapsed() > Duration::from_secs(5) {
            break;
        }
        if last_progress.elapsed() > STALL_TIMEOUT {
            // Nobody follows this check anymore, and a check that goes on
            // unnoticed looks like a fault. Anything else has to go on.
            if sync_action()? == "check" {
                std::fs::write(format!("{md_sys}/sync_action"), "idle").map_err(unavailable)?;
            }
            break;
        }
        std::thread::sleep(Duration::from_millis(200));
    }

    // Final log drain after idle before reading counters.
    drain_kmsg(&mut kmsg, kname, &mut raw_buf, &mut st)?;
    let started = st.started;
    let done_after_start = st.done_after_start;
    let interrupted = st.interrupted;
    let log_gap = st.log_gap;

    let action = sync_action()?;
    let last_action = std::fs::read_to_string(format!("{md_sys}/last_sync_action"))
        .map_err(unavailable)?
        .trim()
        .to_owned();
    let sync_min = std::fs::read_to_string(format!("{md_sys}/sync_min"))
        .map_err(unavailable)?
        .trim()
        .parse::<u64>()
        .map_err(invalid)?;
    let sync_max = std::fs::read_to_string(format!("{md_sys}/sync_max"))
        .map_err(unavailable)?
        .trim()
        .to_owned();
    let mismatch_cnt = std::fs::read_to_string(format!("{md_sys}/mismatch_cnt"))
        .map_err(unavailable)?
        .trim()
        .parse::<u64>()
        .map_err(invalid)?;

    Ok(ScrubProof {
        started_after_observer: started,
        done_after_start,
        interrupted_line_seen: interrupted,
        log_gap_detected: log_gap,
        degraded_during_check: degraded_seen,
        drained_idle: action == "idle",
        last_sync_action: last_action,
        sync_min,
        sync_max_is_max: sync_max == "max",
        mismatch_cnt,
        repaired: BTreeMap::new(),
    })
}

/// True only when mount, md array, and every dm-integrity mapping for `set` are closed so ledger charges can be released.
pub fn verify_parity_mappings_closed(pool: &str, set: &ParitySet) -> bool {
    let dir = mount_path(pool, &set.home_id);
    if mounted(&dir, &set.fs_uuid, 5).unwrap_or(true) {
        return false;
    }
    let md_dev = md_device_path(pool, &set.home_id);
    if Path::new(&md_dev).try_exists().unwrap_or(true) {
        return false;
    }
    for pm in &set.members {
        let name = dm_name(pool, &pm.member_guid, &set.home_id);
        let mapper = format!("/dev/mapper/{name}");
        if Path::new(&mapper).try_exists().unwrap_or(true) {
            return false;
        }
    }
    for tier in &set.extra_tiers {
        let tmd = span::tier_md_path(pool, &set.home_id, tier.tier_index);
        if Path::new(&tmd).try_exists().unwrap_or(true) {
            return false;
        }
    }
    span::verify_extra_tier_mappings_closed(pool, set)
}

/// Withdraws mount, stops md array, and closes dm-integrity mappings via `guard.rs`, verifying closure.
pub fn withdraw_and_close_parity_set(pool: &str, set: &ParitySet) -> Result<()> {
    let dir = mount_path(pool, &set.home_id);
    // Always attempt RO freeze first so even if unmount is busy, writes are withdrawn.
    let _ = freeze_mount_readonly(pool, set);
    super::guard::verified_unmount_opt(&dir, Some(&set.fs_uuid), None)?;
    // A cache holds on to the set. Saves that are only on it stay there, and
    // it knows them again when it is next put on this set.
    super::ssd_tier::stop_cache_kernel_stack_strict(pool, &set.home_id)?;
    let uuids =
        std::iter::once(&set.md_uuid).chain(set.extra_tiers.iter().map(|tier| &tier.md_uuid));
    for ((tier, members), uuid) in set.groups().zip(uuids) {
        let name =
            |pm: &ParityMember| span::tier_dm_name(pool, &pm.member_guid, &set.home_id, tier);
        let copy = partner::beside(set).filter(|_| tier == 0);
        let volumes = members.iter().chain(copy.iter().map(|p| &p.new));
        super::guard::verified_md_stop(
            &span::tier_md_path(pool, &set.home_id, tier),
            Some(uuid),
            &volumes.clone().map(name).collect(),
        )?;
        for pm in volumes {
            super::guard::verified_dm_close(&name(pm), Some(&pm.dm_uuid), None)?;
        }
    }
    require(
        verify_parity_mappings_closed(pool, set),
        "parity mappings remain open after guarded withdrawal",
    )?;
    session::retire(pool, &set.home_id);
    Ok(())
}

/// Counters of a closed set as its attached members recorded them. Fails unless
/// they agree and nothing was in flight. An interrupted switch can have left all
/// of them without a protection.
pub(super) fn examine_closed(
    pool: &str,
    set: &ParitySet,
    members: &[Member],
) -> Result<Vec<Vec<u64>>> {
    examine_except(pool, set, members, None)
}

fn examine_except(
    pool: &str,
    set: &ParitySet,
    members: &[Member],
    skip: Option<u32>,
) -> Result<Vec<Vec<u64>>> {
    let groups = std::iter::once((None, &set.members))
        .chain(set.extra_tiers.iter().map(|t| (Some(t), &t.members)));
    let mut counts = Vec::new();
    for (tier, group) in groups {
        if skip == Some(tier.map_or(0, |t| t.tier_index)) {
            continue;
        }
        let mut opened = Vec::new();
        let result = (|| {
            let mut found = Vec::new();
            for pm in group.iter().filter(|m| !m.absent.0) {
                let name = open_closed(pool, set, members, tier, pm)?;
                opened.push(name.clone());
                found.push(command(
                    "mdadm",
                    &["--examine", &format!("/dev/mapper/{name}")],
                )?);
            }
            let refs: Vec<&str> = found.iter().map(String::as_str).collect();
            let width = group.len() as u32;
            let (decision, events): (_, Result<Vec<u64>>) = match tier {
                None => (
                    classify_per_member_examine(
                        &set.md_uuid,
                        set.data_offset_sectors,
                        width,
                        &refs,
                    ),
                    refs.iter()
                        .map(|out| Ok(parse_member_header(out)?.events))
                        .collect(),
                ),
                Some(t) => (
                    span::classify_tier_examine(
                        t.kind,
                        &t.md_uuid,
                        t.data_offset_sectors,
                        width,
                        &refs,
                    ),
                    refs.iter()
                        .map(|out| Ok(span::parse_tier_member_examine(out, t.kind)?.events))
                        .collect(),
                ),
            };
            require(decision == clean(group), "parity members of different age")?;
            events
        })();
        for name in &opened {
            super::guard::verified_dm_close(name, None, None)?;
        }
        counts.push(result?);
    }
    Ok(counts)
}

/// Whether every member of a closed set carries the same counters.
pub(super) fn same_age(pool: &str, set: &ParitySet, members: &[Member]) -> Result<()> {
    examine_closed(pool, set, members).map(drop)
}

/// The members of a closed set that dropped out while the others went on. Fails
/// unless the others prove that they are enough without them. A set that lost
/// too many to go on is brought together again, unless its disks are `changing`.
pub(super) fn dropped_out(
    j: &super::journal::Journal,
    pool: &str,
    set: &ParitySet,
    members: &[Member],
    changing: bool,
) -> Result<BTreeSet<String>> {
    let spare =
        |tier: Option<&super::records::ParityTier>| 1 + usize::from(tier.is_none() && dual(set));
    let mut out = BTreeSet::new();
    for (tier, group) in set.groups() {
        let extra = set.extra_tiers.iter().find(|t| t.tier_index == tier);
        let mut opened = Vec::new();
        let state = extra.map_or(set.state, |t| t.state);
        let mut settled =
            !changing && matches!(state, ParitySetState::Ready | ParitySetState::Frozen);
        let result = (|| {
            for pm in there(group) {
                opened.push(open_closed(pool, set, members, extra, pm)?);
            }
            together::undo(j, pool, &set.home_id, &opened)?;
            let (mut headers, mut texts) = (Vec::new(), Vec::new());
            let slots = group.iter().enumerate().filter(|(_, m)| !m.absent.0);
            for ((slot, _), name) in slots.zip(&opened) {
                let args = ["--examine", &format!("/dev/mapper/{name}")];
                let out = crate::storage::silent::output(None, "mdadm", &args)
                    .ok_or_else(|| unavailable("a disk doesn't answer"))?;
                require(out.status.success(), "a parity member can't be read")?;
                let text = String::from_utf8_lossy(&out.stdout).into_owned();
                settled &= !text.contains("Recovery Offset") && !text.contains("Reshape");
                headers.push((
                    slot,
                    match extra {
                        None => parse_member_header(&text)?,
                        Some(t) => span::parse_tier_member_examine(&text, t.kind)?,
                    },
                ));
                texts.push(text);
            }
            let (md, offset) = extra.map_or((&set.md_uuid, set.data_offset_sectors), |t| {
                (&t.md_uuid, t.data_offset_sectors)
            });
            let at_loss = stopped_at_loss(&headers, spare(extra))
                .filter(|_| settled && set.extra_tiers.is_empty());
            if at_loss.is_none()
                && let Some(slots) = left_behind(group, md, offset, spare(extra), &headers)
            {
                return Ok(slots);
            }
            let known = headers.iter().all(|(slot, m)| {
                m.array_uuid == *md
                    && m.data_offset_sectors == offset
                    && m.raid_devices as usize == group.len()
                    && m.device_role as usize == *slot
            });
            require(known, "a different parity member came back")?;
            let dirty = headers.iter().any(|(_, m)| m.state_dirty);
            let stopped = match &at_loss {
                Some(_) => Some((0..group.len()).collect()),
                None => in_use_at_stop(&headers, spare(extra)),
            };
            // Only a proven interruption with every slot current can be
            // reunited automatically. Even a clean subset needs approval.
            let subset = stopped
                .as_ref()
                .is_some_and(|slots| slots.len() < group.len());

            if subset {
                // Starting it again would repair from a log before anything
                // was read.
                let listed = headers.iter().all(|(_, m)| m.protected && !m.has_ppl);
                require(
                    settled && (!dirty || listed),
                    "parity members of different age",
                )?;
                // Only this array may need intervention. Recheck all others
                // both when offering the review and when using it.
                examine_except(pool, set, members, Some(tier))?;
                require(
                    together::agreed(j, pool, &set.home_id, &texts)?,
                    together::APART,
                )?;
            }
            if let Some(slots) = stopped.filter(|_| settled) {
                let md_dev = span::tier_md_path(pool, &set.home_id, tier);
                let names: Vec<String> = slots
                    .iter()
                    .map(|slot| &group[*slot].member_guid)
                    .map(|guid| span::tier_dm_name(pool, guid, &set.home_id, tier))
                    .collect();

                missed::before_assembly(j, pool, &set.home_id, tier, group, &names);
                if slots.len() == group.len() {
                    let lost = at_loss.iter().flatten();
                    let lost = lost.map(|slot| group[*slot].member_guid.clone());
                    session::note_rejoined(j, pool, &set.home_id, lost.collect())?;
                }
                let opened: BTreeSet<_> = opened.iter().cloned().collect();
                if subset {
                    if dirty {
                        // The first disk lost can have good copies of what comes out wrong.
                        rebuild::note_forced(j, pool, &set.home_id)?;
                    }
                    together::with_way_back(j, pool, &set.home_id, &names, || {
                        bring_together(&md_dev, &names, &opened, false)
                    })?;
                } else {
                    bring_together(&md_dev, &names, &opened, dirty)?;
                }
                let older = headers.iter().map(|(slot, _)| *slot);
                return Ok(older.filter(|slot| !slots.contains(slot)).collect());
            }
            let whole = current(headers.iter().map(|(_, m)| m))
                .is_some_and(|slots| slots.len() == headers.len());
            require(whole, "parity members of different age")?;
            Ok(Vec::new())
        })();
        for name in &opened {
            super::guard::verified_dm_close(name, None, None)?;
        }
        out.extend(
            result?
                .into_iter()
                .map(|slot| group[slot].member_guid.clone()),
        );
    }
    for (tier, group) in set.groups() {
        let extra = set.extra_tiers.iter().find(|t| t.tier_index == tier);
        let gone = group
            .iter()
            .filter(|m| m.absent.0 || out.contains(&m.member_guid));
        require(gone.count() <= spare(extra), "too many disks are behind")?;
    }
    Ok(out)
}

/// Has the headers of a closed set say again that it stopped without these
/// disks. Its other disks stay as they are.
pub(super) fn part(
    j: &super::journal::Journal,
    pool: &str,
    set: &ParitySet,
    members: &[Member],
    lost: &BTreeSet<String>,
) -> Result<()> {
    let mut opened = Vec::new();
    let result = (|| {
        for pm in there(&set.members).filter(|m| !lost.contains(&m.member_guid)) {
            opened.push(open_closed(pool, set, members, None, pm)?);
        }
        let md_dev = md_device_path(pool, &set.home_id);

        missed::before_assembly(j, pool, &set.home_id, 0, &set.members, &opened);
        bring_together(&md_dev, &opened, &opened.iter().cloned().collect(), false)
    })();
    for name in &opened {
        super::guard::verified_dm_close(name, None, None)?;
    }
    result
}

/// Give the disks of a stopped array one common state. Starting it read-only
/// leaves headers that contradict each other, so md has to write them, but
/// nothing may be repaired yet. `unfinished` keeps md's list of the rows that
/// were being written, which it would otherwise empty.
fn bring_together(
    md_dev: &str,
    names: &[String],
    opened: &BTreeSet<String>,
    unfinished: bool,
) -> Result<()> {
    let devs: Vec<String> = names.iter().map(|n| format!("/dev/mapper/{n}")).collect();
    let mut args = vec!["--assemble", "--force", "--readonly"];
    if unfinished {
        args.push("--update=resync");
    }
    args.push(md_dev);
    args.extend(devs.iter().map(String::as_str));
    let written = command("mdadm", &args).and_then(|_| {
        std::fs::write(rebuild::sysfs(md_dev, "sync_action")?, "frozen").map_err(unavailable)?;
        command("mdadm", &["--readwrite", md_dev])
    });
    super::guard::verified_md_stop(md_dev, None, opened)?;
    written.map(drop)
}

/// The volume of a member. It may be open already.
fn open_closed(
    pool: &str,
    set: &ParitySet,
    members: &[Member],
    tier: Option<&super::records::ParityTier>,
    pm: &ParityMember,
) -> Result<String> {
    let m = members
        .iter()
        .find(|m| m.records_guid == pm.member_guid)
        .ok_or_else(|| unavailable("another disk is still missing"))?;
    let (lv, name) = match tier {
        None => (
            parity_lv_path(pool, m, &set.home_id),
            dm_name(pool, &pm.member_guid, &set.home_id),
        ),
        Some(t) => (
            span::tier_lv_path(pool, m, &set.home_id, t.tier_index),
            span::tier_dm_name(pool, &pm.member_guid, &set.home_id, t.tier_index),
        ),
    };
    if !Path::new(&lv).try_exists().map_err(unavailable)? {
        return Err(unavailable("another disk is still missing"));
    }
    require(
        lvm_on(m, "lvs", &["--noheadings", "-o", "lv_uuid", &lv])?.trim() == pm.lv_uuid,
        "a different volume came back",
    )?;
    if !super::guard::verify_dm_identity(&name, Some(&pm.dm_uuid), None)? {
        checksums::open_marked(&lv, &name, set.marks.as_ref())?;
    }
    Ok(name)
}

pub(super) fn opened(pool: &str, set: &ParitySet) -> Result<bool> {
    let running = |md: String| Path::new(&md).try_exists().map_err(unavailable);
    for md in span::all_tier_md_paths(pool, set) {
        if running(md)? {
            return Ok(true);
        }
    }
    Ok(false)
}

fn close_members(pool: &str, set: &ParitySet) -> Result<()> {
    for (tier, group) in set.groups() {
        for m in there(group) {
            let name = span::tier_dm_name(pool, &m.member_guid, &set.home_id, tier);
            super::guard::verified_dm_close(&name, Some(&m.dm_uuid), None)?;
        }
    }
    Ok(())
}

/// Lets md read the blocks that a power cut made unreadable and that were
/// replaced since. It rebuilds them from the other disks, and the kernel counts
/// each one as a wrong checksum.
fn rebuild_spoiled(pool: &str, set: &ParitySet, members: &[Member]) -> Result<()> {
    for v in volumes_to_read(pool, set, members) {
        let Some(sectors) = v.spoiled()? else {
            continue;
        };
        let tier = (set.groups().map(|(tier, _)| tier))
            .find(|t| span::tier_dm_name(pool, &v.disk.records_guid, &set.home_id, *t) == v.name)
            .ok_or_else(|| invalid("unknown volume"))?;
        let extra = set.extra_tiers.iter().find(|t| t.tier_index == tier);
        let start = extra.map_or(set.data_offset_sectors, |t| t.data_offset_sectors);
        let md = span::tier_md_path(pool, &set.home_id, tier);
        // md uses only a part of the disk, and writes its own records itself.
        let size = reshape::sys(&md, "component_size")?.parse::<u64>();
        let used = start..start + size.map_err(invalid)? * 2;
        for sector in sectors.iter().filter(|s| used.contains(s)) {
            check_part(&md, sector - start)?;
        }
        let left = v.spoiled()?.unwrap_or_default();
        require(
            !left.iter().any(|s| used.contains(s)),
            "an unreadable block was not rebuilt",
        )?;
        v.forget_rebuilt()?;
        let mut known = REPAIRED.lock().map_err(unavailable)?;
        known.set(
            v.name.clone(),
            super::ssd_tier::dm_integrity_mismatches(&v.name)?,
        )?;
        known.save()?;
    }
    Ok(())
}

fn check_part(md: &str, sector: u64) -> Result<()> {
    let set = |key: &str, value: &str| {
        std::fs::write(rebuild::sysfs(md, key)?, value).map_err(unavailable)
    };
    let chunk = reshape::sys(md, "chunk_size")?
        .parse::<u64>()
        .map_err(invalid)?
        / 512;
    let from = sector / chunk * chunk;
    let to = from + chunk;
    set("sync_min", "0")?;
    set("sync_max", &to.to_string())?;
    set("sync_min", &from.to_string())?;
    set("sync_action", "check")?;
    let end = std::time::Instant::now() + Duration::from_secs(30);
    let checked = loop {
        let at = reshape::sys(md, "sync_completed")?;
        let at = at.split(' ').next().and_then(|n| n.parse::<u64>().ok());
        if at.is_some_and(|at| at >= to) || reshape::sys(md, "sync_action")? == "idle" {
            break Ok(());
        }
        if std::time::Instant::now() > end || super::writers::cohort::stopping() {
            break Err(unavailable("the block was not rebuilt"));
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    set("sync_action", "idle")?;
    set("sync_min", "0")?;
    set("sync_max", "max")?;
    checked
}

/// The open volumes of a set, and those that a power cut left with marks.
fn volumes_to_read(pool: &str, set: &ParitySet, members: &[Member]) -> Vec<Volume> {
    let mut found = Vec::new();
    for (tier, group) in set.groups() {
        let extra = set.extra_tiers.iter().find(|t| t.tier_index == tier);
        for pm in there(group) {
            let Some(disk) = members.iter().find(|m| m.records_guid == pm.member_guid) else {
                continue;
            };
            let name = span::tier_dm_name(pool, &pm.member_guid, &set.home_id, tier);
            let path = match extra {
                None => parity_lv_path(pool, disk, &set.home_id),
                Some(_) => span::tier_lv_path(pool, disk, &set.home_id, tier),
            };
            let open = Path::new(&format!("/dev/mapper/{name}")).exists();
            // What can't be opened is reported when the array starts.
            if (open || checksums::cut_off(&path).unwrap_or(false))
                && !checksums::is_broken(&name)
                && open_closed(pool, set, members, extra, pm).is_ok()
            {
                found.push(Volume {
                    disk: disk.clone(),
                    path,
                    name,
                    marks: set.marks.clone(),
                });
            }
        }
    }
    found
}

// Unwinds rescue resources in reverse order via `guard.rs`, releasing the rescue reservation only when all steps succeed.
pub(super) struct RescueGuard {
    ledger_key: Option<String>,
    mount_dir: Option<String>,
    fs_uuid: Option<String>,
    md_dev: Option<String>,
    extra_md_devs: Vec<String>,
    allowed_md_components: BTreeSet<String>,
    dm_snapshots_top: Vec<String>,
    integrity_devs: Vec<String>,
    dm_snapshots_base: Vec<String>,
    loop_devs: Vec<String>,
    scratch_files: Vec<String>,
    reserved: bool,
    armed: bool,
}

impl RescueGuard {
    fn new(ledger_key: String, fs_uuid: String) -> Self {
        Self {
            ledger_key: Some(ledger_key),
            mount_dir: None,
            fs_uuid: Some(fs_uuid),
            md_dev: None,
            extra_md_devs: Vec::new(),
            allowed_md_components: BTreeSet::new(),
            dm_snapshots_top: Vec::new(),
            integrity_devs: Vec::new(),
            dm_snapshots_base: Vec::new(),
            loop_devs: Vec::new(),
            scratch_files: Vec::new(),
            reserved: true,
            armed: true,
        }
    }
    pub(super) fn disarm(&mut self) {
        self.armed = false;
    }
    fn unwind(&self) {
        let mut all_ok = true;
        if let Some(dir) = &self.mount_dir
            && super::guard::verified_unmount_opt(
                dir,
                self.fs_uuid.as_deref(),
                self.md_dev.as_deref(),
            )
            .is_err()
        {
            all_ok = false;
        }
        for extra_md in self.extra_md_devs.iter().rev() {
            if super::guard::verified_md_stop(extra_md, None, &self.allowed_md_components).is_err()
            {
                all_ok = false;
            }
        }
        if let Some(md) = &self.md_dev
            && super::guard::verified_md_stop(md, None, &self.allowed_md_components).is_err()
        {
            all_ok = false;
        }
        for name in self.dm_snapshots_top.iter().rev() {
            if super::guard::verified_dm_remove(name, "ezr-", Some("snapshot")).is_err() {
                all_ok = false;
            }
        }
        for name in self.integrity_devs.iter().rev() {
            if super::guard::verified_dm_close(name, None, None).is_err() {
                all_ok = false;
            }
        }
        for name in self.dm_snapshots_base.iter().rev() {
            if super::guard::verified_dm_remove(name, "ezr-", Some("snapshot")).is_err() {
                all_ok = false;
            }
        }
        for dev in self.loop_devs.iter().rev() {
            if command("losetup", &["-d", dev]).is_err() {
                all_ok = false;
            }
        }
        for f in self.scratch_files.iter().rev() {
            if std::fs::remove_file(f).is_err() {
                all_ok = false;
            }
        }
        // Release the host-visible rescue reservation only after verified cleanup.
        if all_ok
            && self.reserved
            && let Some(key) = &self.ledger_key
        {
            let _ = super::ledger::release_shared_rescue_slices(key);
        }
    }
}

impl Drop for RescueGuard {
    fn drop(&mut self) {
        if self.armed {
            self.unwind();
        }
    }
}

/// Opens a set whose parity may be wrong on throwaway copies of what its disks
/// would get written. Until that works nothing changes on them, because a
/// forced start makes a missing disk outdated that could still complete them.
/// Every group comes with the mappings of its disks. Returns whether that took
/// one of the spare copies of the superblock.
pub(super) fn try_forced(
    pool: &str,
    set: &ParitySet,
    groups: &[(u32, Vec<String>)],
) -> Result<bool> {
    let nonce = super::nonce()?;
    let base = format!("ezr-{}-{}", &pool[..pool.len().min(8)], &nonce[..8]);
    let scratch = format!("/run/enzimos-server/rescue/{pool}/{}/{nonce}", set.home_id);
    super::activation::private_dir(&scratch)?;
    let mut guard = RescueGuard::new(String::new(), set.fs_uuid.clone());
    guard.reserved = false;
    let mut first = None;
    for (tier, devices) in groups {
        let mut copies = Vec::new();
        for (slot, dev) in devices.iter().enumerate() {
            let sectors = command("blockdev", &["--getsz", dev])?;
            let file = format!("{scratch}/{tier}-{slot}");
            command("truncate", &["-s", "64M", &file])?;
            guard.scratch_files.push(file.clone());
            let store = command("losetup", &["--find", "--show", &file])?;
            let store = store.trim().to_owned();
            guard.loop_devs.push(store.clone());
            let name = format!("{base}-{tier}-{slot}");
            let table = format!("0 {} snapshot {dev} {store} N 8", sectors.trim());
            command("dmsetup", &["create", &name, "--table", &table])?;
            guard.dm_snapshots_top.push(name.clone());
            guard.allowed_md_components.insert(name.clone());
            copies.push(format!("/dev/mapper/{name}"));
        }
        let md = format!("/dev/md/{base}-{tier}");
        let mut args = vec!["--assemble", "--run", "--force", &md];
        args.extend(copies.iter().map(String::as_str));
        command("mdadm", &args)?;
        guard.extra_md_devs.push(md.clone());
        command("btrfs", &["device", "scan", &md])?;
        first.get_or_insert(md);
    }
    let md = first.ok_or_else(|| invalid("no disks to try"))?;
    let dir = mount_path(pool, &set.home_id);
    let opened = mount_older(&md, &dir).map(|()| false).or_else(|e| {
        recover_superblock(&md)
            .and_then(|()| mount_older(&md, &dir))
            .map_err(|_| e)
            .map(|()| true)
    });
    if opened.is_ok() {
        guard.mount_dir = Some(dir);
    }
    opened
}

/// Mounts for reading without the newest saves, if needed from an older state.
fn mount_older(md: &str, dir: &str) -> Result<()> {
    mount_root(md, dir, "ro,rescue=nologreplay").or_else(|e| {
        mount_root(md, dir, "ro,rescue=nologreplay,rescue=usebackuproot").map_err(|_| e)
    })
}

fn recover_superblock(md: &str) -> Result<()> {
    let recover = || command("btrfs", &["rescue", "super-recover", "-y", md]).map(drop);
    // It only reports success when there is nothing left to repair.
    recover().or_else(|_| recover())
}

// Stacked overlay rescue (zero writes to originals); accounts temporary slices in the ledger and unwinds in reverse on error.
pub(super) fn rescue_parity_set(
    pool: &str,
    set: &ParitySet,
    present_members: &[Member],
    recovered: bool,
    ledger: &mut super::ledger::AdmissionLedger,
) -> Result<(String, RescueGuard)> {
    let j_mib = set
        .members
        .first()
        .map(|m| (m.journal_size >> 20) as u32)
        .unwrap_or(8);
    let sess = &super::nonce()?[..8];
    let ledger_key = format!("{pool}:{}:rescue:{sess}", set.home_id);
    let mapping_entry = super::ledger::MappingEntry {
        pool: pool.to_owned(),
        home_id: set.home_id.clone(),
        role: super::ledger::MappingRole::TemporaryRecovery,
        journal_mib: j_mib,
        count: set.total_slice_count(),
    };
    // Reconcile and reserve under the host lock before the first allocation; RescueGuard owns release.
    super::ledger::reserve_shared_rescue_slices(ledger, ledger_key.clone(), mapping_entry)?;
    let mut guard = RescueGuard::new(ledger_key, set.fs_uuid.clone());

    let p8 = &pool[..pool.len().min(8)];
    let h8 = &set.home_id[..set.home_id.len().min(8)];
    let dir = mount_path(pool, &set.home_id);
    let scratch_dir = format!("/run/enzimos-server/rescue/{pool}/{}/{sess}", set.home_id);
    super::activation::mount_point(&dir)?;
    super::activation::private_dir(&scratch_dir)?;

    let md_dev = format!("/dev/md/ezr-{p8}-{h8}-{sess}");
    let mut md_members = Vec::new();

    for (idx, pm) in set.members.iter().enumerate() {
        let Some(m) = present_members
            .iter()
            .find(|m| m.records_guid == pm.member_guid)
        else {
            continue;
        };
        let lv = parity_lv_path(pool, m, &set.home_id);
        if !Path::new(&lv).try_exists().map_err(unavailable)? {
            continue;
        }
        require(
            command("blockdev", &["--getro", &lv])?.trim() == "1",
            "parity rescue requires write-blocked original LVs",
        )?;
        let sz = command("blockdev", &["--getsz", &lv])?.trim().to_owned();
        let sc = format!("{scratch_dir}/sc-{idx}.img");
        command("truncate", &["-s", "64M", &sc])?;
        guard.scratch_files.push(sc.clone());
        let loop_dev = command("losetup", &["--find", "--show", &sc])?
            .trim()
            .to_owned();
        guard.loop_devs.push(loop_dev.clone());
        let ov = format!("ezr-{p8}-{h8}-{sess}-ov-{idx}");
        command(
            "dmsetup",
            &[
                "create",
                &ov,
                "--table",
                &format!("0 {sz} snapshot {lv} {loop_dev} N 8"),
            ],
        )?;
        guard.dm_snapshots_base.push(ov.clone());
        let ir = format!("ezr-{p8}-{h8}-{sess}-ir-{idx}");
        // Without its marks the volume would give what a power cut left there.
        if recovered || checksums::cut_off(&format!("/dev/mapper/{ov}"))? {
            checksums::open(&format!("/dev/mapper/{ov}"), &ir)?;
            guard.integrity_devs.push(ir.clone());
            guard.allowed_md_components.insert(ir.clone());
            md_members.push(format!("/dev/mapper/{ir}"));
        } else {
            command(
                "integritysetup",
                &[
                    "open",
                    "--integrity-recovery-mode",
                    &format!("/dev/mapper/{ov}"),
                    &ir,
                ],
            )?;
            guard.integrity_devs.push(ir.clone());
            let isz = command("blockdev", &["--getsz", &format!("/dev/mapper/{ir}")])?
                .trim()
                .to_owned();
            let msc = format!("{scratch_dir}/msc-{idx}.img");
            command("truncate", &["-s", "16M", &msc])?;
            guard.scratch_files.push(msc.clone());
            let mloop = command("losetup", &["--find", "--show", &msc])?
                .trim()
                .to_owned();
            guard.loop_devs.push(mloop.clone());
            let mov = format!("ezr-{p8}-{h8}-{sess}-mov-{idx}");
            command(
                "dmsetup",
                &[
                    "create",
                    &mov,
                    "--table",
                    &format!("0 {isz} snapshot /dev/mapper/{ir} {mloop} N 8"),
                ],
            )?;
            guard.dm_snapshots_top.push(mov.clone());
            guard.allowed_md_components.insert(mov.clone());
            md_members.push(format!("/dev/mapper/{mov}"));
        }
    }
    require(
        !md_members.is_empty(),
        "no present members for parity rescue",
    )?;
    let mut args: Vec<&str> = if recovered {
        vec!["--assemble", "--run", &md_dev]
    } else {
        vec!["--assemble", "--readonly", "--run", &md_dev]
    };
    for p in &md_members {
        args.push(p);
    }
    command("mdadm", &args)?;
    guard.md_dev = Some(md_dev.clone());
    let _ = command("btrfs", &["device", "scan", &md_dev]);
    // Overlay every extra tier on spanned homes so multi-tier rescue mounts cleanly without touching originals.
    for tier in &set.extra_tiers {
        let tmd_dev = format!("/dev/md/ezr-{p8}-{h8}-{sess}-t{}", tier.tier_index);
        let mut tmd_members = Vec::new();
        for (idx, pm) in tier.members.iter().enumerate() {
            let Some(m) = present_members
                .iter()
                .find(|m| m.records_guid == pm.member_guid)
            else {
                continue;
            };
            let lv = span::tier_lv_path(pool, m, &set.home_id, tier.tier_index);
            if !Path::new(&lv).try_exists().map_err(unavailable)? {
                continue;
            }
            require(
                command("blockdev", &["--getro", &lv])?.trim() == "1",
                "spanned parity rescue requires write-blocked original tier LVs",
            )?;
            let sz = command("blockdev", &["--getsz", &lv])?.trim().to_owned();
            let sc = format!("{scratch_dir}/t{}-sc-{idx}.img", tier.tier_index);
            command("truncate", &["-s", "64M", &sc])?;
            guard.scratch_files.push(sc.clone());
            let loop_dev = command("losetup", &["--find", "--show", &sc])?
                .trim()
                .to_owned();
            guard.loop_devs.push(loop_dev.clone());
            let ov = format!("ezr-{p8}-{h8}-{sess}-t{}-ov-{idx}", tier.tier_index);
            command(
                "dmsetup",
                &[
                    "create",
                    &ov,
                    "--table",
                    &format!("0 {sz} snapshot {lv} {loop_dev} N 8"),
                ],
            )?;
            guard.dm_snapshots_base.push(ov.clone());
            let ir = format!("ezr-{p8}-{h8}-{sess}-t{}-ir-{idx}", tier.tier_index);
            if recovered || checksums::cut_off(&format!("/dev/mapper/{ov}"))? {
                checksums::open(&format!("/dev/mapper/{ov}"), &ir)?;
                guard.integrity_devs.push(ir.clone());
                guard.allowed_md_components.insert(ir.clone());
                tmd_members.push(format!("/dev/mapper/{ir}"));
            } else {
                command(
                    "integritysetup",
                    &[
                        "open",
                        "--integrity-recovery-mode",
                        &format!("/dev/mapper/{ov}"),
                        &ir,
                    ],
                )?;
                guard.integrity_devs.push(ir.clone());
                let isz = command("blockdev", &["--getsz", &format!("/dev/mapper/{ir}")])?
                    .trim()
                    .to_owned();
                let msc = format!("{scratch_dir}/t{}-msc-{idx}.img", tier.tier_index);
                command("truncate", &["-s", "16M", &msc])?;
                guard.scratch_files.push(msc.clone());
                let mloop = command("losetup", &["--find", "--show", &msc])?
                    .trim()
                    .to_owned();
                guard.loop_devs.push(mloop.clone());
                let mov = format!("ezr-{p8}-{h8}-{sess}-t{}-mov-{idx}", tier.tier_index);
                command(
                    "dmsetup",
                    &[
                        "create",
                        &mov,
                        "--table",
                        &format!("0 {isz} snapshot /dev/mapper/{ir} {mloop} N 8"),
                    ],
                )?;
                guard.dm_snapshots_top.push(mov.clone());
                guard.allowed_md_components.insert(mov.clone());
                tmd_members.push(format!("/dev/mapper/{mov}"));
            }
        }
        if !tmd_members.is_empty() {
            let mut targs: Vec<&str> = if recovered {
                vec!["--assemble", "--run", &tmd_dev]
            } else {
                vec!["--assemble", "--readonly", "--run", &tmd_dev]
            };
            for p in &tmd_members {
                targs.push(p);
            }
            if command("mdadm", &targs).is_ok() {
                guard.extra_md_devs.push(tmd_dev.clone());
                let _ = command("btrfs", &["device", "scan", &tmd_dev]);
            }
        }
    }
    let actual_fs = command("blkid", &["-s", "UUID", "-o", "value", &md_dev])?
        .trim()
        .to_owned();
    require(
        actual_fs == set.fs_uuid,
        "rescued parity filesystem UUID mismatch",
    )?;
    let opts = if recovered {
        "ro,nodev,nosuid,noexec,subvolid=5"
    } else {
        "ro,rescue=nologreplay,nodev,nosuid,noexec,subvolid=5"
    };
    command("mount", &["-t", "btrfs", "-o", opts, &md_dev, &dir])?;
    guard.mount_dir = Some(dir.clone());
    // Return the still-armed RescueGuard so multi-set rescue unwinds earlier sets if a later set fails.
    Ok((dir, guard))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_disk_in_a_slot_is_found_without_the_kernels_link() {
        let md = tempfile::tempdir().unwrap();
        let put = |disk: &str, slot: &str, state: &str| {
            let dir = md.path().join(disk);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("slot"), slot).unwrap();
            std::fs::write(dir.join("state"), state).unwrap();
        };
        let find = |slot| md_slot(md.path(), slot).ok();
        put("dev-dm-1", "0\n", "in_sync\n");
        put("dev-dm-2", "1\n", "in_sync,want_replacement\n");
        put("dev-dm-3", "1\n", "spare,replacement\n");
        put("dev-dm-4", "none\n", "spare\n");
        assert_eq!(find(1).as_deref(), Some("dev-dm-2"));
        std::fs::remove_dir_all(md.path().join("dev-dm-2")).unwrap();
        assert_eq!(find(1), None);
        put("dev-dm-3", "1\n", "in_sync\n");
        assert_eq!(find(1).as_deref(), Some("dev-dm-3"));
        put("dev-dm-5", "1\n", "in_sync\n");
        assert_eq!(find(1), None);
        std::fs::remove_file(md.path().join("dev-dm-4/slot")).unwrap();
        std::fs::create_dir(md.path().join("dev-dm-4/slot")).unwrap();
        assert_eq!(find(0), None);
    }

    #[test]
    fn merge_job_expected_uuids_merges_progress_only_and_rejects_conflicts() {
        let mut job = ParityCreateJob {
            pool: "p".into(),
            home_id: "h".into(),
            members: vec!["m1".into(), "m2".into(), "m3".into()],
            member_bytes: 1 << 30,
            journal_mib: 8,
            phase: ParityCreatePhase::Provisioning,
            progress: std::collections::BTreeMap::from([(
                "m1".into(),
                ZeroProofProgress {
                    lv_uuid: "lv-1".into(),
                    dm_uuid: "CRYPT-INTEGRITY-1".into(),
                    size_bytes: 1 << 30,
                    wiped: 1 << 30,
                    next_offset: 64 << 20,
                    verified: false,
                    front: None,
                },
            )]),
            proved_members: vec![],
            md_uuid: None,
            fs_uuid: None,
            folder: None,
        };
        // Crash between persisting job.progress and appending proved_members: UUIDs MUST be preserved!
        let (lvs, dms) = merge_job_expected_uuids(&job).unwrap();
        assert_eq!(lvs.get("m1").map(String::as_str), Some("lv-1"));
        assert_eq!(dms.get("m1").map(String::as_str), Some("CRYPT-INTEGRITY-1"));

        // Conflicting UUID between proved_members and job.progress MUST be rejected!
        job.proved_members.push(ParityMember {
            absent: Default::default(),
            member_guid: "m1".into(),
            lv_uuid: "lv-conflict".into(),
            dm_uuid: "CRYPT-INTEGRITY-1".into(),
            provided_data_sectors: 1024,
            sector_size: 4096,
            tag_size: 4,
            journal_size: 8 << 20,
            verified: true,
        });
        assert!(merge_job_expected_uuids(&job).is_err());
    }

    #[test]
    fn erasing_goes_on_where_it_was_interrupted() {
        let disk = tempfile::NamedTempFile::new().unwrap();
        disk.as_file().write_all_at(&[7; 4 << 20], 0).unwrap();
        let mut progress = ZeroProofProgress {
            lv_uuid: "lv".into(),
            dm_uuid: "dm".into(),
            size_bytes: 4 << 20,
            wiped: 1 << 20,
            next_offset: 0,
            verified: false,
            front: None,
        };
        let path = disk.path().to_str().unwrap();
        let stopped = wipe(path, &mut progress, 1 << 20, &mut |p| {
            require(p.wiped < 3 << 20, "stopped")
        });
        assert!(stopped.is_err() && !progress.erased());
        wipe(path, &mut progress, 1 << 20, &mut |_| Ok(())).unwrap();
        assert!(progress.erased());
        let content = std::fs::read(path).unwrap();
        assert!(content[..1 << 20].iter().all(|b| *b == 7));
        assert!(content[1 << 20..].iter().all(|b| *b == 0));
    }

    fn hdr(uuid: &str, role: u32, events: u64, state: &str, arr: &str) -> String {
        format!(
            "\
          Magic : a92b4efc
     Array UUID : {uuid}
   Raid Level : raid5
   Raid Devices : 3
    Data Offset : 4096 sectors
          State : {state}
    Array State : {arr}
         Events : {events}
    Device Role : Active device {role}
Consistency Policy : ppl
"
        )
    }

    #[test]
    fn only_a_member_the_others_gave_up_is_left_behind() {
        let member = |guid: &str| ParityMember {
            absent: Default::default(),
            member_guid: guid.into(),
            lv_uuid: guid.into(),
            dm_uuid: guid.into(),
            provided_data_sectors: 1024,
            sector_size: 4096,
            tag_size: 4,
            journal_size: 8 << 20,
            verified: true,
        };
        let members = ["a", "b", "c", "d"].map(member);
        let behind = |states: &[(u64, &str)]| {
            let headers: Vec<_> = (0..)
                .zip(states)
                .map(|(slot, (events, active))| {
                    let out = hdr("u", slot as u32, *events, "active", active).replace(
                        "Raid Devices : 3",
                        &format!("Raid Devices : {}", states.len()),
                    );
                    (slot, parse_member_header(&out).unwrap())
                })
                .collect();
            left_behind(
                &members[..states.len()],
                "u",
                4096,
                states.len() - 2,
                &headers,
            )
        };
        assert_eq!(behind(&[(9, "AA."), (9, "AA."), (7, "AAA")]), Some(vec![2]));
        // A cut while md recorded the loss.
        assert_eq!(behind(&[(9, "AA."), (8, "AAA"), (8, "AAA")]), Some(vec![2]));
        assert_eq!(behind(&[(9, "AA."), (9, "AA."), (9, "AAA")]), Some(vec![2]));
        // The others differ, or did not record it as gone.
        assert_eq!(behind(&[(9, "AA."), (8, "A.A"), (7, "AAA")]), None);
        assert_eq!(behind(&[(9, "AAA"), (9, "AAA"), (7, "AAA")]), None);
        // It went on alone, or more are behind than the parity can replace.
        assert_eq!(behind(&[(9, "AA."), (9, "AA."), (7, "..A")]), None);
        assert_eq!(behind(&[(9, "A.."), (7, "AAA"), (7, "AAA")]), None);
        // The last one stopped first.
        let both = [(9, "AA.."), (9, "AA.."), (8, "AAA."), (7, "AAAA")];
        assert_eq!(behind(&both), Some(vec![3, 2]));
        // The second one stopped before the third was replaced.
        let replaced = [(9, "A.AA"), (7, "AA.A"), (9, "A.AA"), (9, "A.AA")];
        assert_eq!(behind(&replaced), Some(vec![1]));
        let alone = [(9, "A.AA"), (7, ".AA."), (9, "A.AA"), (9, "A.AA")];
        assert_eq!(behind(&alone), None);
    }

    #[test]
    fn a_stopped_disk_goes_only_if_the_others_went_on_without_it() {
        let member = |guid: &str| ParityMember {
            absent: Default::default(),
            member_guid: guid.into(),
            lv_uuid: guid.into(),
            dm_uuid: guid.into(),
            provided_data_sectors: 1024,
            sector_size: 4096,
            tag_size: 4,
            journal_size: 8 << 20,
            verified: true,
        };
        let members = ["a", "b", "c"].map(member);
        let header = |slot: usize, events: u64, active: &str| {
            parse_member_header(&hdr("u", slot as u32, events, "active", active)).unwrap()
        };
        let gone = |a: (u64, &str), c: (u64, &str), own: Option<(u64, &str)>| {
            let others = [(0, header(0, a.0, a.1)), (2, header(2, c.0, c.1))];
            let own = own.map(|(events, active)| header(1, events, active));
            gave_up(&members, "u", 4096, 1, 1, &others, own.as_ref()).ok()
        };
        assert_eq!(gone((9, "A.A"), (9, "A.A"), Some((7, "AAA"))), Some(true));
        // It can't be read any more.
        assert_eq!(gone((9, "A.A"), (9, "A.A"), None), Some(true));
        // Another set on the same disk still uses it.
        assert_eq!(gone((9, "AAA"), (9, "AAA"), Some((9, "AAA"))), Some(false));
        // It counts as many saves, or the others don't agree.
        assert_eq!(gone((9, "A.A"), (9, "A.A"), Some((9, "AAA"))), None);
        assert_eq!(gone((9, "A.A"), (8, "AAA"), Some((7, "AAA"))), None);
        assert_eq!(gone((9, "A.."), (9, "A.."), Some((7, "AAA"))), None);
        // Another disk is out already, and nothing is left to spare.
        let mut two = members.clone();
        two[2].absent.0 = true;
        let others = [(0, header(0, 9, "A.."))];
        assert!(gave_up(&two, "u", 4096, 1, 1, &others, None).is_err());
    }

    #[test]
    fn a_member_is_outdated_only_if_the_others_ran_on_without_it() {
        let headers = |states: &[(u32, u64, &str)]| -> Vec<(usize, MemberExamine)> {
            let header = |(role, events, active): &(u32, u64, &str)| {
                let out = hdr("u", *role, *events, "active", active)
                    .replace("Raid Devices : 3", "Raid Devices : 4");
                (*role as usize, parse_member_header(&out).unwrap())
            };
            states.iter().map(header).collect()
        };
        let outdated = |states: &[(u32, u64, &str)]| {
            let headers: Vec<_> = headers(states).into_iter().map(|(_, m)| m).collect();
            super::outdated(&headers, 1)
        };
        // The third one is away, and the first one missed what was saved.
        assert!(outdated(&[
            (0, 5, "AAAA"),
            (1, 90, ".AAA"),
            (3, 90, ".AAA")
        ]));
        // The second one was lost last, and that stopped the array.
        assert!(!outdated(&[
            (1, 90, ".AAA"),
            (2, 92, "..AA"),
            (3, 92, "..AA")
        ]));
        assert!(!outdated(&[
            (1, 90, ".AAA"),
            (2, 90, ".AAA"),
            (3, 90, ".AAA")
        ]));
        let at_stop = |states| super::in_use_at_stop(&headers(states), 1);
        let first_older = [
            (0, 5, "AAAA"),
            (1, 90, ".AAA"),
            (2, 92, "..AA"),
            (3, 92, "..AA"),
        ];
        assert_eq!(at_stop(&first_older), Some(BTreeSet::from([1, 2, 3])));
        let two_at_once = [
            (0, 90, "AAAA"),
            (1, 90, "AAAA"),
            (2, 92, "..AA"),
            (3, 92, "..AA"),
        ];
        assert_eq!(at_stop(&two_at_once), Some(BTreeSet::from([0, 1, 2, 3])));
        assert!(super::all_stopped(&headers(&two_at_once), 1));
        assert!(!super::all_stopped(&headers(&first_older), 1));
        assert!(!super::all_stopped(&headers(&two_at_once[1..]), 1));
        // The one that was lost last is not back.
        let last_away = [first_older[0], first_older[2], first_older[3]];
        assert_eq!(at_stop(&last_away), None);
        let unproven = |states| super::unproven(&headers(states), 1);
        assert!(unproven(&last_away) && !outdated(&last_away));
        assert!(!unproven(&first_older) && !unproven(&two_at_once));
        // All are back, but one went away while md recorded the loss of another.
        // No disk that is left out can know more.
        let all_back = [
            (0, 8, "AAAA"),
            (1, 9, "AAAA"),
            (2, 12, "..AA"),
            (3, 12, "..AA"),
        ];
        assert!(unproven(&all_back));
    }

    #[test]
    fn a_loss_that_not_all_recorded_was_followed_by_no_save() {
        let marks = "Internal Bitmap : 8 sectors from superblock";
        let lost = |states: &[(u32, u64, &str)], protection: &str| {
            let headers: Vec<_> = (states.iter())
                .map(|(role, events, active)| {
                    let out = hdr("u", *role, *events, "active", active)
                        .replace("Consistency Policy : ppl", protection);
                    (*role as usize, parse_member_header(&out).unwrap())
                })
                .collect();
            stopped_at_loss(&headers, 1)
        };
        let first = Some(BTreeSet::from([0]));
        let one = [(0, 10, "AAA"), (1, 11, ".AA"), (2, 10, "AAA")];
        assert_eq!(lost(&one, marks), first);
        let other = [(0, 10, "AAA"), (1, 10, "AAA"), (2, 11, ".AA")];
        assert_eq!(lost(&other, marks), first);
        // The log would be replayed before anything is read.
        assert_eq!(lost(&one, "Consistency Policy : ppl"), None);
        for doubt in [
            // All others recorded it, so they may have saved since.
            [(0, 10, "AAA"), (1, 11, ".AA"), (2, 11, ".AA")],
            // More happened than the loss.
            [(0, 10, "AAA"), (1, 12, ".AA"), (2, 10, "AAA")],
            [(0, 9, "AAA"), (1, 11, ".AA"), (2, 10, "AAA")],
            // They don't agree on who was lost.
            [(0, 10, "A.A"), (1, 11, ".AA"), (2, 10, "AAA")],
            [(0, 11, "AA."), (1, 11, ".AA"), (2, 10, "AAA")],
            // Too many were gone, or none.
            [(0, 10, "AAA"), (1, 11, ".A."), (2, 10, "AAA")],
            [(0, 10, "AAA"), (1, 11, "AAA"), (2, 10, "AAA")],
        ] {
            assert_eq!(lost(&doubt, marks), None, "{doubt:?}");
        }
        assert_eq!(lost(&one[..2], marks), None);
    }

    #[test]
    fn single_parity_has_a_log_or_a_bitmap_and_dual_parity_a_bitmap() {
        let header = hdr("md", 0, 8, "clean", "AAAA")
            .replace("Raid Devices : 3", "Raid Devices : 4")
            .replace("raid5", "raid6");
        assert!(parse_member_examine(&header).is_err());
        let dual = header.replace(
            "Consistency Policy : ppl",
            "Internal Bitmap : 8 sectors from superblock",
        );
        // Without protection it can only be read and repaired.
        let bare = header.replace("Consistency Policy : ppl", "Feature Map : 0x0");
        assert!(parse_member_examine(&bare).is_err());
        assert!(parse_member_header(&bare).is_ok_and(|m| m.dual && !m.protected));
        assert!(parse_member_header(&bare.replace("0x0", "0x8")).is_ok());
        assert!(parse_member_header(&bare.replace("0x0", "0x4")).is_err());
        assert!(!parse_member_examine(&dual).unwrap().has_ppl);
        let single = parse_member_examine(&dual.replace("raid6", "raid5")).unwrap();
        assert!(!single.dual && !single.has_ppl);
        let both = header.replace("raid6", "raid5") + "\nInternal Bitmap : 8 sectors";
        assert!(parse_member_examine(&both).is_err());
        assert!(parse_member_examine(&dual.replace("Internal Bitmap", "External Bitmap")).is_err());
        assert!(check_running_events(false, "md", 4096, 4, &[], |_| Ok(dual.clone())).is_err());
    }

    #[test]
    fn strict_per_slot_examine_rejects_stale_duplicate_unfamiliar_and_dirty_degraded() {
        let u = "11111111:22222222:33333333:44444444";
        let m0 = hdr(u, 0, 42, "clean", "AAA");
        let m1 = hdr(u, 1, 42, "clean", "AAA");
        let m2 = hdr(u, 2, 42, "clean", "AAA");
        assert_eq!(
            classify_per_member_examine(u, 4096, 3, &[&m0, &m1, &m2]),
            ExamineDecision::CleanFullWidth
        );

        // Stale event count on m2 -> AmbiguousOffline (even though 3 headers say AAA!)
        let m2_stale = hdr(u, 2, 40, "active", "AAA");
        assert_eq!(
            classify_per_member_examine(u, 4096, 3, &[&m0, &m1, &m2_stale]),
            ExamineDecision::AmbiguousOffline
        );

        // A cut while md wrote its headers.
        let (m0_next, m2_next) = (
            hdr(u, 0, 43, "active", "AAA"),
            hdr(u, 2, 43, "active", "AA."),
        );
        assert_eq!(
            classify_per_member_examine(u, 4096, 3, &[&m0_next, &m1, &m2]),
            ExamineDecision::DirtyFullWidth
        );
        assert_eq!(
            classify_per_member_examine(u, 4096, 3, &[&m0, &m1, &m2_next]),
            ExamineDecision::AmbiguousOffline
        );

        // Without a journal and a disk, a rebuild from headers that disagree
        // can return wrong contents.
        let bare = |out: &str| out.replace("Consistency Policy : ppl", "Feature Map : 0x0");
        let (cut, old) = (
            hdr(u, 1, 43, "active", "AA."),
            hdr(u, 0, 42, "clean", "AAA"),
        );
        assert!(rebuild_may_damage(3, &[&bare(&old), &bare(&cut)]));
        assert!(!rebuild_may_damage(3, &[&old, &cut]));
        assert!(!rebuild_may_damage(3, &[&bare(&m0), &bare(&m1)]));
        // The disk that dropped out was in use, the others were closed later.
        let fell = bare(&hdr(u, 1, 40, "active", "AAA"));
        let kept = |state| [0, 2].map(|role| bare(&hdr(u, role, 44, state, "A.A")));
        let [first, last] = kept("clean");
        assert!(!rebuild_may_damage(3, &[&first, &fell, &last]));
        let [first, last] = kept("active");
        assert!(rebuild_may_damage(3, &[&first, &fell, &last]));

        // Duplicate Device Role (two role 0) -> AmbiguousOffline
        assert_eq!(
            classify_per_member_examine(u, 4096, 3, &[&m0, &m0, &m2]),
            ExamineDecision::AmbiguousOffline
        );

        // Unfamiliar State -> AmbiguousOffline (never treated as clean)
        let m1_weird = hdr(u, 1, 42, "recovering", "AAA");
        assert_eq!(
            classify_per_member_examine(u, 4096, 3, &[&m0, &m1_weird, &m2]),
            ExamineDecision::AmbiguousOffline
        );

        // Dirty degraded (already-degraded AA. crash) -> DirtyDegradedOffline
        let d0 = hdr(u, 0, 55, "active", "AA.");
        let d1 = hdr(u, 1, 55, "active", "AA.");
        assert_eq!(
            classify_per_member_examine(u, 4096, 3, &[&d0, &d1]),
            ExamineDecision::DirtyDegradedOffline
        );

        // The cut came while md recorded the loss of a disk.
        let first = hdr(u, 0, 55, "clean", "AAA");
        for (state, decision) in [
            ("clean", ExamineDecision::CleanDegraded),
            ("active", ExamineDecision::DirtyDegradedOffline),
        ] {
            let second = hdr(u, 1, 56, state, "AA.");
            assert_eq!(
                classify_per_member_examine(u, 4096, 3, &[&first, &second]),
                decision
            );
        }
    }

    #[test]
    fn kmsg_matching_and_scrub_completion_reject_md10_gaps_and_out_of_order() {
        assert!(matches_md_device("md: md1: check done.", "md1"));
        assert!(!matches_md_device("md: md10: check done.", "md1"));
        assert!(matches_md_device("md: check of RAID array md127", "md127"));
        assert!(!matches_md_device(
            "md: check of RAID array md1270",
            "md127"
        ));

        let (seq, msg) = parse_kmsg_line("6,1042,1234567,-;md: md1: check done.").unwrap();
        assert_eq!(seq, 1042);
        assert_eq!(msg, "md: md1: check done.");

        let ok = ScrubProof {
            started_after_observer: true,
            done_after_start: true,
            interrupted_line_seen: false,
            log_gap_detected: false,
            degraded_during_check: false,
            drained_idle: true,
            last_sync_action: "check".into(),
            sync_min: 0,
            sync_max_is_max: true,
            mismatch_cnt: 0,
            repaired: BTreeMap::new(),
        };
        assert!(verify_scrub_completion(&ok).is_ok());

        let mut gap = ok.clone();
        gap.log_gap_detected = true;
        assert!(verify_scrub_completion(&gap).is_err());

        let mut deg = ok.clone();
        deg.degraded_during_check = true;
        assert!(verify_scrub_completion(&deg).is_err());

        let mut mm = ok.clone();
        mm.mismatch_cnt = 1;
        assert!(verify_scrub_completion(&mm).is_err());

        // An interrupted or still-running scrub with 0 mismatches must fail verification.
        let mut intr = ok.clone();
        intr.interrupted_line_seen = true;
        assert!(verify_scrub_completion(&intr).is_err());

        let mut running = ok;
        running.drained_idle = false;
        assert!(verify_scrub_completion(&running).is_err());
    }

    #[test]
    fn row2_missing_or_malformed_array_state_fails_closed() {
        let u = "6a410983:719190d0:4cb19c8e:f1eb420a";
        let h0 = hdr(u, 0, 10, "clean", "AAA");
        let h1 = hdr(u, 1, 10, "clean", "AAA");
        let h2 = hdr(u, 2, 10, "clean", "AAA");
        let bad_arr = hdr(u, 0, 10, "clean", "AA?");
        assert_eq!(
            classify_per_member_examine(u, 4096, 3, &[&bad_arr, &h1, &h2]),
            ExamineDecision::AmbiguousOffline
        );
        let no_arr = h0.replace("Array State : AAA", "");
        assert_eq!(
            classify_per_member_examine(u, 4096, 3, &[&no_arr, &h1, &h2]),
            ExamineDecision::AmbiguousOffline
        );
    }

    #[test]
    fn saves_in_progress_are_told_from_a_change_of_the_disks() {
        let known = [42, 42, 42];
        let clean = |count| Seen {
            count,
            ..Seen::default()
        };
        let dirty = |count| Seen {
            dirty: true,
            ..clean(count)
        };
        let listed = |count| Seen {
            bad: true,
            ..clean(count)
        };
        assert!(only_saves(true, &known, &[clean(42); 3]));
        // md writes one header after the other.
        assert!(only_saves(true, &known, &[dirty(43), dirty(43), clean(42)]));
        // A save that started while md marked the array clean.
        assert!(only_saves(true, &known, &[dirty(44); 3]));
        assert!(only_saves(true, &known, &[clean(43); 3]));
        assert!(!only_saves(
            true,
            &known,
            &[clean(43), clean(43), clean(42)]
        ));
        assert!(!only_saves(true, &known, &[clean(41); 3]));
        assert!(!only_saves(true, &known, &[dirty(43); 2]));
        // A disk refused a write.
        assert!(!only_saves(
            true,
            &known,
            &[clean(43), listed(43), clean(43)]
        ));
        assert!(only_saves(
            true,
            &known,
            &[clean(42), listed(42), clean(42)]
        ));
        let two = [42, 42];
        assert!(only_saves(false, &two, &[dirty(45), clean(44)]));
        assert!(!only_saves(false, &two, &[clean(41), clean(42)]));
    }

    #[test]
    fn surviving_array_requires_matching_events_and_readable_headers() {
        let member = |slot: usize| hdr("md", slot as u32, 42, "clean", "AAA");
        check_running_events(false, "md", 4096, 3, &[], |slot| Ok(member(slot))).unwrap();
        assert!(
            check_running_events(false, "md", 4096, 3, &[], |slot| Ok(hdr(
                "md",
                slot as u32,
                42 + slot as u64,
                "clean",
                "AAA"
            )))
            .is_err()
        );
        assert!(
            check_running_events(false, "md", 4096, 3, &[], |slot| Ok(hdr(
                "md",
                slot as u32,
                42,
                "active",
                "AAA"
            )))
            .is_err()
        );
        assert!(
            check_running_events(false, "md", 4096, 3, &[], |_| Err(invalid(
                "missing mapper"
            )))
            .is_err()
        );
    }

    #[test]
    fn active_transition_defers_admission_but_real_faults_and_clean_deltas_do_not_pass() {
        let sample = |active, loss| {
            check_running_events(false, "md", 4096, 3, &[], |slot| {
                Ok(hdr(
                    "md",
                    slot as u32,
                    if slot == 0 { 42 } else { 43 },
                    if active && slot == 1 {
                        "active"
                    } else {
                        "clean"
                    },
                    if loss && slot == 2 { "AA." } else { "AAA" },
                ))
            })
        };
        assert!(sample(true, false).as_ref().is_err_and(pending));
        assert!(sample(true, true).as_ref().is_err_and(|e| !pending(e)));
        assert!(sample(false, false).as_ref().is_err_and(|e| !pending(e)));
    }

    #[test]
    fn unknown_sync_and_unreadable_counters_fence_writes() {
        let probe = |action: &str, count: &str, checking: bool| {
            check_sync(
                |policy| policy == "ppl",
                |field| {
                    Ok(match field {
                        "consistency_policy" => "ppl",
                        "sync_action" => action,
                        "last_sync_action" => "check",
                        _ => count,
                    }
                    .into())
                },
                checking,
            )
        };
        assert!(probe("idle", "0", false).is_ok());
        assert!(probe("check", "0", true).is_ok());
        // A check waits for the resync after an unclean stop.
        assert!(probe("resync", "0", true).is_ok());
        assert!(probe("idle", "1", true).is_ok());
        for (action, count) in [
            ("", "0"),
            ("recover", "0"),
            ("idle", ""),
            ("idle", "1"),
            ("check", "0"),
            ("resync", "0"),
        ] {
            assert!(probe(action, count, false).is_err());
        }
        assert!(check_sync(|_| true, |_| Err(invalid("unreadable")), false).is_err());
    }
}
