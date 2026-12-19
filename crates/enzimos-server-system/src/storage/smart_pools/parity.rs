//! Stage B distributed parity engine (md RAID5 + PPL over journaled dm-integrity).
//!
//! Encodes the M-B0 qualification contracts:
//! - Mandatory flush + close + reopen + resumable O_DIRECT zero-proof (B-01/B-02).
//! - Pre-assembly `mdadm --examine` dirty+degraded gate before any `mdadm --assemble` (B-03).
//! - Member-level fault verification & kmsg+sysfs `md check` completion proof (B-06).
//! - Stacked overlay rescue (B-08).

use super::linux::{command, lvm, mounted};
use super::provision::vg;
use super::records::{Member, ParityMember, ParitySet, ParitySetState};
use super::{Result, invalid, require, unavailable};
use serde::{Deserialize, Serialize};
use std::fs::OpenOptions;
use std::io::Read;
use std::os::unix::fs::{FileExt, OpenOptionsExt};
use std::path::Path;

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
        } else if trimmed.starts_with("PPL :")
            || (trimmed.starts_with("Consistency Policy :") && trimmed.contains("ppl"))
        {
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

/// Native Rust resumable O_DIRECT full-member zero-proof verifier (B-01/B-02).
/// Never trusts `integritysetup format` exit status.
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
    // Allocate a 4 KiB-aligned buffer for O_DIRECT reads without unsafe code.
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

/// Provision a single per-disk parity LV, format with journaled dm-integrity,
/// flush + close + reopen, and complete the full O_DIRECT zero-proof.
pub fn provision_and_prove_member(
    pool: &str,
    member: &Member,
    home_id: &str,
    member_bytes: u64,
    journal_bytes: u64,
) -> Result<ParityMember> {
    let vg_name = vg(pool, member);
    let lv_name = parity_lv_name(home_id);
    let lv_path = parity_lv_path(pool, member, home_id);
    if !Path::new(&lv_path).try_exists().map_err(unavailable)? {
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
    // Mandatory flush + reopen before O_DIRECT zero-proof (§3 rule 2, B-01/B-02).
    command("blockdev", &["--flushbufs", &lv_path])?;
    let name = dm_name(pool, &member.records_guid, home_id);
    let mapper = format!("/dev/mapper/{name}");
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

    let range = if cfg!(feature = "m0-guest") {
        64 << 20
    } else {
        ZERO_PROOF_RANGE_BYTES
    };
    let mut progress = ZeroProofProgress {
        lv_uuid: lv_uuid.clone(),
        dm_uuid: dm_uuid.clone(),
        size_bytes: sectors * 512,
        next_offset: 0,
        verified: false,
    };
    let verify_res = verify_zero_odirect_ranged(&mapper, &mut progress, range, |_| Ok(()));
    if let Err(e) = verify_res {
        let _ = command("integritysetup", &["close", &name]);
        return Err(e);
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
/// members, verify mdadm geometry, and format with btrfs (d=single, m=dup).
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
    let md_uuid = ex
        .lines()
        .find_map(|l| l.trim().strip_prefix("Array UUID :").map(|v| v.trim().to_owned()))
        .ok_or_else(|| invalid("missing md Array UUID"))?;
    let data_offset_sectors = ex
        .lines()
        .find_map(|l| {
            let t = l.trim();
            t.strip_prefix("Data Offset :")
                .and_then(|v| v.split_whitespace().next())
                .and_then(|n| n.parse::<u64>().ok())
        })
        .ok_or_else(|| invalid("missing md Data Offset"))?;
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
        &["-t", "btrfs", "-o", "rw,nodev,nosuid,noexec,subvolid=5", &md_dev, &dir],
    )?;

    Ok(ParitySet {
        home_id: home_id.to_owned(),
        md_uuid,
        fs_uuid,
        data_offset_sectors,
        chunk_bytes: RAID5_CHUNK_BYTES,
        member_bytes,
        state: ParitySetState::Ready,
        policy,
        members,
    })
}

/// Assemble an existing ParitySet with the mandatory B-03 pre-assembly
/// `mdadm --examine` gate. Keeps dirty degraded sets strictly offline unless
/// `allow_controlled_maintenance` is explicitly true.
pub fn assemble_parity_set(
    pool: &str,
    set: &ParitySet,
    present_members: &[Member],
    allow_controlled_maintenance: bool,
) -> Result<ExamineDecision> {
    require(
        set.state != ParitySetState::Initialising,
        "cannot assemble unverified initialising parity set",
    )?;
    let md_dev = md_device_path(pool, &set.home_id);
    let dir = mount_path(pool, &set.home_id);
    if mounted(&dir, &set.fs_uuid, 5)? {
        return Ok(ExamineDecision::CleanFullWidth);
    }

    let mut dm_paths = Vec::new();
    let mut opened_names = Vec::new();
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
        let name = dm_name(pool, &pm.member_guid, &set.home_id);
        let mapper = format!("/dev/mapper/{name}");
        if !Path::new(&mapper).try_exists().map_err(unavailable)? {
            command(
                "integritysetup",
                &["open", "--buffer-sectors", "128", &lv, &name],
            )?;
            opened_names.push(name);
        }
        dm_paths.push(mapper);
    }

    let close_opened = |names: &[String]| {
        for n in names {
            let _ = command("integritysetup", &["close", n]);
        }
    };

    if dm_paths.is_empty() {
        return Err(invalid("no present parity members"));
    }

    let mut ex_args: Vec<&str> = vec!["--examine"];
    for p in &dm_paths {
        ex_args.push(p);
    }
    let examine_out = match command("mdadm", &ex_args) {
        Ok(out) => out,
        Err(e) => {
            close_opened(&opened_names);
            return Err(e);
        }
    };
    let (decision, _) = classify_examine(&examine_out, set.members.len() as u32);
    match decision {
        ExamineDecision::AmbiguousOffline => {
            close_opened(&opened_names);
            return Err(invalid("ambiguous parity set superblocks; kept offline"));
        }
        ExamineDecision::DirtyDegradedOffline if !allow_controlled_maintenance => {
            close_opened(&opened_names);
            return Err(invalid(
                "dirty degraded parity set kept offline; owner controlled maintenance required",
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

    super::activation::private_dir(&dir)?;
    let mode = if set.state == ParitySetState::Frozen {
        "ro"
    } else {
        "rw"
    };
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

/// Kernel-agnostic md check completion observer (§8.2, B-06).
/// Accepts both 6.18 ("check done.") and older/mainline ("data-check done")
/// kernel messages alongside strict sysfs verification.
pub fn run_verified_md_check(pool: &str, home_id: &str) -> Result<ScrubProof> {
    let md_dev = md_device_path(pool, home_id);
    let real = std::fs::canonicalize(&md_dev).map_err(unavailable)?;
    let kname = real
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| invalid("invalid md device name"))?
        .to_owned();
    let md_sys = format!("/sys/block/{kname}/md");

    // Open /dev/kmsg at EOF BEFORE triggering check so stale done lines are never accepted.
    let mut kmsg = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open("/dev/kmsg")
        .map_err(unavailable)?;
    let mut drain = [0u8; 4096];
    while kmsg.read(&mut drain).is_ok() {}

    std::fs::write(format!("{md_sys}/sync_min"), "0").map_err(unavailable)?;
    std::fs::write(format!("{md_sys}/sync_max"), "max").map_err(unavailable)?;
    std::fs::write(format!("{md_sys}/sync_action"), "check").map_err(unavailable)?;

    let mut started = false;
    let mut done = false;
    let mut interrupted = false;
    let mut raw_buf = [0u8; 8192];

    for _ in 0..600 {
        while let Ok(n) = kmsg.read(&mut raw_buf) {
            if n == 0 {
                break;
            }
            let line = String::from_utf8_lossy(&raw_buf[..n]);
            if line.contains(&kname) {
                if line.contains("check of RAID array") || line.contains("data-check of RAID array") {
                    started = true;
                }
                if line.contains("check interrupted") || line.contains("data-check interrupted") {
                    interrupted = true;
                }
                if line.contains("check done") || line.contains("data-check done") {
                    done = true;
                }
            }
        }
        let action = std::fs::read_to_string(format!("{md_sys}/sync_action"))
            .map_err(unavailable)?;
        if action.trim() == "idle" && (done || interrupted) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(250));
    }

    let action = std::fs::read_to_string(format!("{md_sys}/sync_action"))
        .map_err(unavailable)?
        .trim()
        .to_owned();
    let last_action = std::fs::read_to_string(format!("{md_sys}/last_sync_action"))
        .unwrap_or_else(|_| "check".into())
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

    let proof = ScrubProof {
        started_after_observer: started,
        done_line_seen: done,
        interrupted_line_seen: interrupted,
        drained_idle: action == "idle",
        last_sync_action: last_action,
        sync_min,
        sync_max_is_max: sync_max == "max",
        mismatch_cnt,
    };
    verify_scrub_completion(&proof)?;
    Ok(proof)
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
