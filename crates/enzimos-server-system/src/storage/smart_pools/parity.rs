//! Stage B distributed parity engine (md RAID5 + PPL over journaled dm-integrity).
//!
//! Enforces all M-B0 qualification and M-B1 review contracts:
//! - Mandatory flush + close + reopen + resumable O_DIRECT zero-proof (B-01/B-02).
//! - Strict per-slot `mdadm --examine` gate verifying Array UUID, Data Offset,
//!   Raid Devices, PPL, unique Device Role, explicit clean/active State, and
//!   matching Events before any `mdadm --assemble` (B-03, Blocker #2).
//! - Exact device-bounded, sequence-gap-checked, progress-based `/dev/kmsg` +
//!   sysfs `md check` observer (B-06, Major #9).
//! - Immediate read-only remount + durable Frozen state on any mismatch or
//!   btrfs scrub failure (Blocker #6).
//! - Stacked overlay rescue (B-08) and §5.6 controlled maintenance (Major #14).

use super::linux::{command, lvm, mounted};
use super::provision::vg;
use super::records::{Member, ParityMember, ParitySet, ParitySetState};
use super::{Result, invalid, require, unavailable};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fs::OpenOptions;
use std::io::Read;
use std::os::unix::fs::{FileExt, OpenOptionsExt};
use std::path::Path;
use std::time::{Duration, Instant};

/// Default journal size (8 MiB, ≤ 16 sellable slices + 4 recovery reserve per B-07).
pub const DEFAULT_JOURNAL_BYTES: u64 = 8 << 20;
/// Smaller journal size qualified in B-07 for higher slice counts (≤ 20 sellable + 4 reserve).
pub const COMPACT_JOURNAL_BYTES: u64 = 4 << 20;
/// Default resumable zero-proof range size (1 GiB).
pub const ZERO_PROOF_RANGE_BYTES: u64 = 1 << 30;
/// Default RAID5 chunk size (128 KiB).
pub const RAID5_CHUNK_BYTES: u64 = 128 << 10;
/// Progress-based scrub stall threshold (120 s with zero sync_completed movement).
const SCRUB_STALL_TIMEOUT: Duration = Duration::from_secs(120);

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum ParityCreatePhase {
    Provisioning,
    ArrayCreating,
    Committing,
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
}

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
    pub has_ppl: bool,
}

/// Parse one single member's `mdadm --examine` output strictly.
/// Missing or unfamiliar State, missing Role, missing Events, or missing PPL
/// returns Err so callers fail closed as AmbiguousOffline.
pub fn parse_member_examine(out: &str) -> Result<MemberExamine> {
    let mut array_uuid = None;
    let mut raid_devices = None;
    let mut data_offset_sectors = None;
    let mut device_role = None;
    let mut events = None;
    let mut state_clean = false;
    let mut state_dirty = false;
    let mut state_seen = false;
    let mut array_degraded = false;
    let mut has_ppl = false;

    for line in out.lines() {
        let t = line.trim();
        if let Some(v) = t.strip_prefix("Array UUID :") {
            array_uuid = Some(v.trim().to_owned());
        } else if let Some(v) = t.strip_prefix("Raid Devices :") {
            raid_devices = v.trim().parse::<u32>().ok();
        } else if let Some(v) = t.strip_prefix("Data Offset :") {
            data_offset_sectors = v
                .split_whitespace()
                .next()
                .and_then(|n| n.parse::<u64>().ok());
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
            if s.contains('.') {
                array_degraded = true;
            }
        } else if t.starts_with("PPL :")
            || (t.starts_with("Consistency Policy :") && t.contains("ppl"))
        {
            has_ppl = true;
        }
    }

    require(
        state_seen && (state_clean ^ state_dirty) && has_ppl,
        "incomplete or non-PPL md examine header",
    )?;
    Ok(MemberExamine {
        array_uuid: array_uuid.ok_or_else(|| invalid("missing Array UUID"))?,
        raid_devices: raid_devices.ok_or_else(|| invalid("missing Raid Devices"))?,
        data_offset_sectors: data_offset_sectors.ok_or_else(|| invalid("missing Data Offset"))?,
        device_role: device_role.ok_or_else(|| invalid("missing Device Role"))?,
        events: events.ok_or_else(|| invalid("missing Events"))?,
        state_clean,
        state_dirty,
        array_degraded,
        has_ppl,
    })
}

/// Strict per-slot examine classification against recorded ParitySet identity.
/// Rejects duplicate roles, divergent event counts (stale members), wrong UUID,
/// wrong data offset, wrong width, or unfamiliar states as AmbiguousOffline.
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
    let mut event_count: Option<u64> = None;
    let mut any_dirty = false;
    let mut any_degraded = member_outputs.len() < expected_width as usize;

    for raw in member_outputs {
        let Ok(m) = parse_member_examine(raw) else {
            return ExamineDecision::AmbiguousOffline;
        };
        if m.array_uuid != expected_md_uuid
            || m.data_offset_sectors != expected_offset
            || m.raid_devices != expected_width
            || m.device_role >= expected_width
            || !roles.insert(m.device_role)
        {
            return ExamineDecision::AmbiguousOffline;
        }
        if let Some(ev) = event_count {
            if ev != m.events {
                // Divergent event counts mean a stale member — never auto-assemble.
                return ExamineDecision::AmbiguousOffline;
            }
        } else {
            event_count = Some(m.events);
        }
        any_dirty |= m.state_dirty;
        any_degraded |= m.array_degraded;
    }

    match (any_dirty, any_degraded) {
        (false, false) => ExamineDecision::CleanFullWidth,
        (false, true) => ExamineDecision::CleanDegraded,
        (true, false) => ExamineDecision::DirtyFullWidth,
        (true, true) => ExamineDecision::DirtyDegradedOffline,
    }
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
            let after_ok =
                after_idx == bytes.len() || !bytes[after_idx].is_ascii_alphanumeric();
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

/// Plan §8.2 & B-06 completion rule: requires ordered start -> done, zero log
/// gaps, zero degradation, drained idle, exact full range, and `mismatch_cnt == 0`.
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

/// Native Rust safe aligned O_DIRECT resumable full-member zero-proof verifier (B-01/B-02).
pub fn verify_zero_odirect_ranged(
    dm_dev_path: &str,
    progress: &mut ZeroProofProgress,
    range_bytes: u64,
    mut on_range: impl FnMut(&ZeroProofProgress) -> Result<()>,
) -> Result<()> {
    const READ_SZ: usize = 1 << 20;
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECT)
        .open(dm_dev_path)
        .map_err(unavailable)?;
    let size = command("blockdev", &["--getsize64", dm_dev_path])?
        .trim()
        .parse::<u64>()
        .map_err(invalid)?;
    require(size > 0 && size.is_multiple_of(4096), "invalid integrity mapping size")?;
    if progress.size_bytes == 0 {
        progress.size_bytes = size;
    } else {
        require(progress.size_bytes == size, "integrity mapping size changed")?;
    }
    let mut backing = vec![0u8; READ_SZ + 4096];
    let misalign = (backing.as_ptr() as usize) % 4096;
    let start = if misalign == 0 { 0 } else { 4096 - misalign };
    let buf = &mut backing[start..start + READ_SZ];

    let mut off = progress.next_offset;
    while off < size {
        let end = off.saturating_add(range_bytes).min(size);
        let mut cur = off;
        while cur < end {
            let n = (end - cur).min(READ_SZ as u64) as usize;
            let got = file.read_at(&mut buf[..n], cur).map_err(|e| {
                invalid(format!(
                    "zero-proof I/O error at offset {cur} on {dm_dev_path}: {e}"
                ))
            })?;
            require(got == n, "short read during zero-proof")?;
            if buf[..n].iter().any(|&b| b != 0) {
                return Err(invalid(format!(
                    "nonzero byte found during zero-proof at offset {cur} on {dm_dev_path}"
                )));
            }
            cur += n as u64;
        }
        off = end;
        progress.advance(off)?;
        on_range(progress)?;
    }
    require(progress.verified, "zero-proof did not reach end of device")
}

/// Provision or resume zero-proof for a single per-disk parity LV with durable
/// per-range progress callback (Blocker #1).
pub fn provision_and_prove_member(
    pool: &str,
    member: &Member,
    home_id: &str,
    member_bytes: u64,
    journal_bytes: u64,
    existing_progress: Option<ZeroProofProgress>,
    mut on_range: impl FnMut(&ZeroProofProgress) -> Result<()>,
) -> Result<ParityMember> {
    require(
        journal_bytes == DEFAULT_JOURNAL_BYTES || journal_bytes == COMPACT_JOURNAL_BYTES,
        "unsupported dm-integrity journal size",
    )?;
    let vg_name = vg(pool, member);
    let lv_name = parity_lv_name(home_id);
    let lv_path = parity_lv_path(pool, member, home_id);
    let name = dm_name(pool, &member.records_guid, home_id);
    let mapper = format!("/dev/mapper/{name}");

    let lv_exists = Path::new(&lv_path).try_exists().map_err(unavailable)?;
    let resuming = if let Some(ref p) = existing_progress
        && lv_exists
    {
        let cur_uuid = lvm("lvs", &["--noheadings", "-o", "lv_uuid", &lv_path])?
            .trim()
            .to_owned();
        cur_uuid == p.lv_uuid && p.next_offset > 0
    } else {
        false
    };

    if !lv_exists {
        let size_arg = format!("{member_bytes}b");
        lvm(
            "lvcreate",
            &[
                "-y",
                "-W",
                "y",
                "-Z",
                "n",
                "--addtag",
                "enz_lv",
                "-L",
                &size_arg,
                "-n",
                &lv_name,
                &vg_name,
            ],
        )?;
    }
    let lv_uuid = lvm("lvs", &["--noheadings", "-o", "lv_uuid", &lv_path])?
        .trim()
        .to_owned();
    require(!lv_uuid.is_empty(), "missing parity LV UUID")?;

    if !resuming {
        if Path::new(&mapper).try_exists().map_err(unavailable)? {
            command("integritysetup", &["close", &name])?;
        }
        let j_str = journal_bytes.to_string();
        command(
            "integritysetup",
            &[
                "format",
                "--batch-mode",
                "--integrity",
                "crc32c",
                "--sector-size",
                "4096",
                "--journal-size",
                &j_str,
                &lv_path,
            ],
        )?;
    }
    // Mandatory flush + reopen before O_DIRECT zero-proof (§3 rule 2, B-01/B-02).
    command("blockdev", &["--flushbufs", &lv_path])?;
    if Path::new(&mapper).try_exists().map_err(unavailable)? {
        command("integritysetup", &["close", &name])?;
    }
    command(
        "integritysetup",
        &["open", "--buffer-sectors", "128", &lv_path, &name],
    )?;

    let dm_uuid = command("dmsetup", &["info", "-c", "--noheadings", "-o", "uuid", &name])?
        .trim()
        .to_owned();
    let sectors = command("blockdev", &["--getsz", &mapper])?
        .trim()
        .parse::<u64>()
        .map_err(invalid)?;

    let mut progress = if resuming {
        let mut p = existing_progress.unwrap();
        require(p.dm_uuid == dm_uuid, "resumed dm-integrity UUID changed")?;
        p.size_bytes = sectors * 512;
        p
    } else {
        ZeroProofProgress {
            lv_uuid: lv_uuid.clone(),
            dm_uuid: dm_uuid.clone(),
            size_bytes: sectors * 512,
            next_offset: 0,
            verified: false,
        }
    };

    if !progress.verified {
        let range = if cfg!(feature = "m0-guest") {
            64 << 20
        } else {
            ZERO_PROOF_RANGE_BYTES
        };
        if let Err(e) = verify_zero_odirect_ranged(&mapper, &mut progress, range, &mut on_range) {
            let _ = command("integritysetup", &["close", &name]);
            return Err(e);
        }
    }

    Ok(ParityMember {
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

/// Create a RAID5 + PPL array over already-opened, zero-proven dm-integrity
/// members, verify mdadm geometry & PPL, and format with btrfs (d=single, m=dup).
pub fn create_parity_set_on_linux(
    pool: &str,
    home_id: &str,
    policy: super::policy::LayoutPolicy,
    member_bytes: u64,
    members: Vec<ParityMember>,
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
    for p in &dm_paths {
        args.push(p);
    }
    command("mdadm", &args)?;

    let ex = command("mdadm", &["--examine", &dm_paths[0]])?;
    let parsed = parse_member_examine(&ex)?;
    let detail = command("mdadm", &["--detail", &md_dev])?;
    require(
        detail
            .lines()
            .any(|l| l.trim().starts_with("Consistency Policy :") && l.contains("ppl")),
        "md array missing PPL consistency policy",
    )?;

    command("mkfs.btrfs", &["-q", "-d", "single", "-m", "dup", &md_dev])?;
    let fs_uuid = command("blkid", &["-s", "UUID", "-o", "value", &md_dev])?
        .trim()
        .to_owned();
    require(super::records::guid(&fs_uuid), "invalid parity btrfs UUID")?;

    let dir = mount_path(pool, home_id);
    super::activation::private_dir(&dir)?;
    command(
        "mount",
        &[
            "-t",
            "btrfs",
            "-o",
            "rw,nodev,nosuid,noexec,subvolid=5",
            &md_dev,
            &dir,
        ],
    )?;

    Ok(ParitySet {
        home_id: home_id.to_owned(),
        md_uuid: parsed.array_uuid,
        fs_uuid,
        data_offset_sectors: parsed.data_offset_sectors,
        chunk_bytes: RAID5_CHUNK_BYTES,
        member_bytes,
        state: ParitySetState::Ready,
        policy,
        members,
    })
}

/// Tear down and verify complete cleanup of a half-built or aborted parity set
/// (unmount, stop md, close dm-integrity, lvremove, verify absent in `lvs`).
pub fn teardown_aborted_parity_set(
    pool: &str,
    home_id: &str,
    members: &[Member],
) -> Result<()> {
    let dir = mount_path(pool, home_id);
    if Path::new(&dir).try_exists().map_err(unavailable)? {
        let _ = command("umount", &[&dir]);
    }
    let md_dev = md_device_path(pool, home_id);
    if Path::new(&md_dev).try_exists().map_err(unavailable)? {
        command("mdadm", &["--stop", &md_dev])?;
    }
    for m in members {
        let name = dm_name(pool, &m.records_guid, home_id);
        let mapper = format!("/dev/mapper/{name}");
        if Path::new(&mapper).try_exists().map_err(unavailable)? {
            command("integritysetup", &["close", &name])?;
        }
        let vg_name = vg(pool, m);
        let lv_name = parity_lv_name(home_id);
        let target = format!("{vg_name}/{lv_name}");
        let exists = lvm("lvs", &["--noheadings", "-o", "lv_name", &target]).is_ok();
        if exists {
            lvm("lvremove", &["-qy", &target])?;
            require(
                lvm("lvs", &["--noheadings", "-o", "lv_name", &target]).is_err(),
                "aborted parity LV still present in LVM",
            )?;
        }
    }
    Ok(())
}

/// Assemble an existing ParitySet with strict per-slot examine verification
/// (Blocker #2). Never authorizes DirtyDegraded or Ambiguous sets.
pub fn assemble_parity_set(
    pool: &str,
    set: &ParitySet,
    present_members: &[Member],
) -> Result<ExamineDecision> {
    require(
        set.state != ParitySetState::Initialising
            && set.state != ParitySetState::DirtyDegraded,
        "parity set requires recovery or controlled maintenance before assembly",
    )?;
    let md_dev = md_device_path(pool, &set.home_id);
    let dir = mount_path(pool, &set.home_id);
    let want_ro = set.state == ParitySetState::Frozen;
    if mounted(&dir, &set.fs_uuid, 5)? {
        let opts = command("findmnt", &["-rn", "-o", "OPTIONS", "--mountpoint", &dir])?;
        let has_mode = opts
            .trim()
            .split(',')
            .any(|o| o == if want_ro { "ro" } else { "rw" });
        require(has_mode, "parity set mount write policy mismatch")?;
        return Ok(ExamineDecision::CleanFullWidth);
    }

    let mut dm_paths = Vec::new();
    let mut opened_names = Vec::new();
    let close_opened = |names: &[String]| {
        for n in names {
            let _ = command("integritysetup", &["close", n]);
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
        let actual_lv_uuid = lvm("lvs", &["--noheadings", "-o", "lv_uuid", &lv])?
            .trim()
            .to_owned();
        if actual_lv_uuid != pm.lv_uuid {
            close_opened(&opened_names);
            return Err(invalid("parity member LV UUID mismatch"));
        }
        let name = dm_name(pool, &pm.member_guid, &set.home_id);
        let mapper = format!("/dev/mapper/{name}");
        if !Path::new(&mapper).try_exists().map_err(unavailable)? {
            if let Err(e) = command(
                "integritysetup",
                &["open", "--buffer-sectors", "128", &lv, &name],
            ) {
                close_opened(&opened_names);
                return Err(e);
            }
            opened_names.push(name.clone());
        }
        let actual_dm_uuid =
            command("dmsetup", &["info", "-c", "--noheadings", "-o", "uuid", &name])?
                .trim()
                .to_owned();
        if actual_dm_uuid != pm.dm_uuid {
            close_opened(&opened_names);
            return Err(invalid("parity member dm-integrity UUID mismatch"));
        }
        dm_paths.push(mapper);
    }

    if dm_paths.is_empty() {
        return Err(invalid("no present parity members"));
    }

    // Strict per-member examine gate BEFORE any mdadm --assemble.
    let mut per_member_out = Vec::with_capacity(dm_paths.len());
    for p in &dm_paths {
        match command("mdadm", &["--examine", p]) {
            Ok(out) => per_member_out.push(out),
            Err(e) => {
                close_opened(&opened_names);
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
    match decision {
        ExamineDecision::AmbiguousOffline | ExamineDecision::DirtyDegradedOffline => {
            close_opened(&opened_names);
            return Err(invalid(
                "parity set is dirty-degraded or ambiguous; kept offline pending controlled maintenance",
            ));
        }
        _ => {}
    }

    let mut asm_args: Vec<&str> = vec!["--assemble", "--run", &md_dev];
    for p in &dm_paths {
        asm_args.push(p);
    }
    if let Err(e) = command("mdadm", &asm_args) {
        close_opened(&opened_names);
        return Err(e);
    }

    // Verify resulting btrfs filesystem UUID before mounting.
    let actual_fs = command("blkid", &["-s", "UUID", "-o", "value", &md_dev])?
        .trim()
        .to_owned();
    if actual_fs != set.fs_uuid {
        let _ = command("mdadm", &["--stop", &md_dev]);
        close_opened(&opened_names);
        return Err(invalid("assembled parity filesystem UUID mismatch"));
    }

    super::activation::private_dir(&dir)?;
    let mode = if want_ro { "ro" } else { "rw" };
    command(
        "mount",
        &[
            "-t",
            "btrfs",
            "-o",
            &format!("{mode},nodev,nosuid,noexec,subvolid=5"),
            &md_dev,
            &dir,
        ],
    )?;
    Ok(decision)
}

/// Immediately remount a damaged parity set read-only (Blocker #6).
pub fn freeze_mount_readonly(pool: &str, set: &ParitySet) -> Result<()> {
    let dir = mount_path(pool, &set.home_id);
    if mounted(&dir, &set.fs_uuid, 5)? {
        command("mount", &["-o", "remount,ro", &dir])?;
    }
    Ok(())
}

/// Exact, ordered, gap-checked, progress-based kernel-agnostic md check observer (Major #9).
/// Returns ScrubProof (even when mismatches or interruptions occurred) so the caller
/// can immediately freeze the set whenever `proof.mismatch_cnt > 0`.
pub fn run_verified_md_check(pool: &str, home_id: &str) -> Result<ScrubProof> {
    let md_dev = md_device_path(pool, home_id);
    let real = std::fs::canonicalize(&md_dev).map_err(unavailable)?;
    let kname = real
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| invalid("invalid md device name"))?
        .to_owned();
    let md_sys = format!("/sys/block/{kname}/md");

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

    std::fs::write(format!("{md_sys}/sync_min"), "0").map_err(unavailable)?;
    std::fs::write(format!("{md_sys}/sync_max"), "max").map_err(unavailable)?;
    std::fs::write(format!("{md_sys}/sync_action"), "check").map_err(unavailable)?;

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

    loop {
        drain_kmsg(&mut kmsg, &kname, &mut raw_buf, &mut st)?;
        let action = std::fs::read_to_string(format!("{md_sys}/sync_action"))
            .map_err(unavailable)?
            .trim()
            .to_owned();
        let completed = std::fs::read_to_string(format!("{md_sys}/sync_completed"))
            .map_err(unavailable)?
            .trim()
            .to_owned();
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
        if action == "idle" && (st.done_after_start || st.interrupted || st.log_gap || degraded_seen)
        {
            break;
        }
        if action == "idle" && last_progress.elapsed() > Duration::from_secs(5) {
            break;
        }
        if last_progress.elapsed() > SCRUB_STALL_TIMEOUT {
            break;
        }
        std::thread::sleep(Duration::from_millis(200));
    }

    // Final log drain after idle before reading counters.
    drain_kmsg(&mut kmsg, &kname, &mut raw_buf, &mut st)?;
    let started = st.started;
    let done_after_start = st.done_after_start;
    let interrupted = st.interrupted;
    let log_gap = st.log_gap;

    let action = std::fs::read_to_string(format!("{md_sys}/sync_action"))
        .map_err(unavailable)?
        .trim()
        .to_owned();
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
    })
}

/// B-08 stacked overlay rescue for a parity set (zero writes to originals).
/// - `recovered = false`: pre-replay unverified view (overlay below `--integrity-recovery-mode` + tiny overlay above `pir` for `mdadm --assemble --readonly --run` + `btrfs nologreplay`).
/// - `recovered = true`: recovered view (overlay below normal `dm-integrity open` + `mdadm --run` + btrfs).
pub fn rescue_parity_set(
    pool: &str,
    set: &ParitySet,
    present_members: &[Member],
    recovered: bool,
) -> Result<String> {
    let dir = mount_path(pool, &set.home_id);
    super::activation::private_dir(&dir)?;
    let md_dev = format!("/dev/md/ezr-{}", &set.home_id[..set.home_id.len().min(8)]);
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
        let sc = format!("/run/enzimos-server/pools/{pool}/rescue-sc-{idx}.img");
        command("truncate", &["-s", "64M", &sc])?;
        let loop_dev = command("losetup", &["--find", "--show", &sc])?.trim().to_owned();
        let ov = format!("ezr-ov-{idx}");
        command("dmsetup", &["create", &ov, "--table", &format!("0 {sz} snapshot {lv} {loop_dev} N 8")])?;
        let ir = format!("ezr-ir-{idx}");
        if recovered {
            command("integritysetup", &["open", "--buffer-sectors", "128", &format!("/dev/mapper/{ov}"), &ir])?;
            md_members.push(format!("/dev/mapper/{ir}"));
        } else {
            command("integritysetup", &["open", "--integrity-recovery-mode", &format!("/dev/mapper/{ov}"), &ir])?;
            let isz = command("blockdev", &["--getsz", &format!("/dev/mapper/{ir}")])?.trim().to_owned();
            let msc = format!("/run/enzimos-server/pools/{pool}/rescue-msc-{idx}.img");
            command("truncate", &["-s", "16M", &msc])?;
            let mloop = command("losetup", &["--find", "--show", &msc])?.trim().to_owned();
            let mov = format!("ezr-mov-{idx}");
            command("dmsetup", &["create", &mov, "--table", &format!("0 {isz} snapshot /dev/mapper/{ir} {mloop} N 8")])?;
            md_members.push(format!("/dev/mapper/{mov}"));
        }
    }
    require(!md_members.is_empty(), "no present members for parity rescue")?;
    let mut args: Vec<&str> = if recovered {
        vec!["--assemble", "--run", &md_dev]
    } else {
        vec!["--assemble", "--readonly", "--run", &md_dev]
    };
    for p in &md_members {
        args.push(p);
    }
    command("mdadm", &args)?;
    let opts = if recovered {
        "ro,nodev,nosuid,noexec,subvolid=5"
    } else {
        "ro,rescue=nologreplay,nodev,nosuid,noexec,subvolid=5"
    };
    command("mount", &["-t", "btrfs", "-o", opts, &md_dev, &dir])?;
    Ok(dir)
}

pub fn stop_parity_set(pool: &str, set: &ParitySet) -> Result<()> {
    let dir = mount_path(pool, &set.home_id);
    if mounted(&dir, &set.fs_uuid, 5)? {
        command("umount", &[&dir])?;
    }
    let md_dev = md_device_path(pool, &set.home_id);
    if Path::new(&md_dev).try_exists().map_err(unavailable)? {
        command("mdadm", &["--stop", &md_dev])?;
    }
    for pm in &set.members {
        let name = dm_name(pool, &pm.member_guid, &set.home_id);
        let mapper = format!("/dev/mapper/{name}");
        if Path::new(&mapper).try_exists().map_err(unavailable)? {
            command("integritysetup", &["close", &name])?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hdr(uuid: &str, role: u32, events: u64, state: &str, arr: &str) -> String {
        format!(
            "\
          Magic : a92b4efc
     Array UUID : {uuid}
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
    }

    #[test]
    fn kmsg_matching_and_scrub_completion_reject_md10_gaps_and_out_of_order() {
        assert!(matches_md_device("md: md1: check done.", "md1"));
        assert!(!matches_md_device("md: md10: check done.", "md1"));
        assert!(matches_md_device("md: check of RAID array md127", "md127"));
        assert!(!matches_md_device("md: check of RAID array md1270", "md127"));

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
        };
        assert!(verify_scrub_completion(&ok).is_ok());

        let mut gap = ok.clone();
        gap.log_gap_detected = true;
        assert!(verify_scrub_completion(&gap).is_err());

        let mut deg = ok.clone();
        deg.degraded_during_check = true;
        assert!(verify_scrub_completion(&deg).is_err());

        let mut mm = ok;
        mm.mismatch_cnt = 1;
        assert!(verify_scrub_completion(&mm).is_err());
    }
}
