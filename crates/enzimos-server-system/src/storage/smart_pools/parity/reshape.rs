//! Offline parity changes. Only the pinned intent mount may hold the reshape backup.
//! Neither command success nor a completed reshape is a write permit.
use super::super::{
    Layout, RecordDisk, Store, guard,
    journal::Journal,
    policy::{DiskScope, Recipe},
};
use super::rebuild::blank_header;
use super::*;
use serde_json::Value;
pub(in super::super) mod live;
mod swap;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
enum Change {
    Grow,
    Shrink,
    Replace,
    Dual,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(in super::super) struct Job {
    before: ParitySet,
    change: Change,
    incoming: Option<String>,
    outgoing: Option<String>,
    progress: Option<ZeroProofProgress>,
    added: Option<ParityMember>,
    prepared: bool,
    // Preserve the canonical encoding of jobs written before cancellation existed.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    cancelling: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    failed: bool,
    /// The server was stopped in an orderly way before md had begun.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    stopped: bool,
    /// A lost disk made the change pointless. The array keeps its old disks.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    abandoned: bool,
    digest: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    swap: Option<swap::Swap>,
}

fn path(pool: &str) -> String {
    format!("pools/{pool}/parity-reshape-job")
}

pub(in super::super) fn pending_job(j: &Journal, pool: &str) -> Result<Option<Job>> {
    let key = path(pool);
    if j.exists(&key)? {
        let job: Option<Job> = j.single(&key)?;
        if let Some(job) = &job {
            job.validate_swap(pool)?;
        }
        Ok(job)
    } else {
        Ok(None)
    }
}

impl Job {
    pub(in super::super) fn reservation(&self, set: &ParitySet) -> usize {
        if self.before.home_id == set.home_id {
            self.before.total_slice_count() + usize::from(self.incoming.is_some())
        } else {
            set.total_slice_count()
        }
    }

    fn check_budget(&self, layout: &Layout) -> Result<()> {
        let mut projected = layout.clone();
        let slot = projected
            .parity_sets
            .iter_mut()
            .find(|s| **s == self.before)
            .ok_or_else(|| invalid("original parity home changed"))?;
        let mut proposal = self.clone();
        if let Some(guid) = &self.incoming
            && self.added.is_none()
        {
            // LVM's formatted UUID is 38 bytes. Bound the full mapper UUID,
            // including the optional name suffix, by the kernel's DM_UUID_LEN.
            proposal.added = Some(ParityMember {
                absent: Default::default(),
                member_guid: guid.clone(),
                lv_uuid: "0".repeat(38),
                dm_uuid: "0".repeat(129),
                provided_data_sectors: self.before.member_bytes / 512,
                sector_size: 4096,
                tag_size: 4,
                journal_size: self.before.members[0].journal_size,
                verified: true,
            });
        }
        *slot = proposal.target()?;
        super::super::policy::check_record_budget(&projected, true)
    }

    pub(in super::super) fn check_cancel(&self, layout: &Layout) -> Result<()> {
        require(
            !self.prepared,
            "md may already have changed. Resume the reshape instead",
        )?;
        require(
            layout.parity_sets.contains(&self.before)
                && self.before.state == ParitySetState::Ready
                && layout.writer_epoch_for(&self.before.fs_uuid).is_none()
                && !layout
                    .cache_attachments
                    .iter()
                    .any(|c| c.home_id == self.before.home_id),
            "original parity home is no longer available for cancellation",
        )?;
        require(
            self.incoming.is_some() == (self.change != Change::Shrink),
            "unexpected incoming membership",
        )?;
        if let Some(guid) = &self.incoming {
            require(
                !self.before.members.iter().any(|m| &m.member_guid == guid)
                    && self.added.as_ref().is_none_or(|m| &m.member_guid == guid),
                "incoming slice conflicts with original membership",
            )?;
        }
        Ok(())
    }

    pub(in super::super) fn request_cancel(
        &mut self,
        s: &Store,
        pool: &str,
        layout: &Layout,
    ) -> Result<()> {
        self.check_cancel(layout)?;
        self.cancelling = true;
        self.save(&s.journal, pool)
    }

    pub(in super::super) fn retry(&mut self, s: &Store, pool: &str) -> Result<()> {
        self.failed = false;
        self.save(&s.journal, pool)
    }

    /// Only the array is changed in between, so its folders stay closed.
    pub(in super::super) fn holds(&self, set: &ParitySet) -> bool {
        self.prepared && *set == self.before
    }

    pub(in super::super) fn uses(&self, disk: &str) -> bool {
        self.before.has_member(disk)
    }

    /// The other folders of the pool stay in use.
    pub(in super::super) fn closes(&self, area: &str) -> bool {
        self.before.fs_uuid == area && !live::active(self)
    }

    /// The disk that leaves and the one that comes.
    fn pair(&self) -> Result<(ParityMember, ParityMember)> {
        let (_, old) = self.leaving()?;
        let new = self.added.clone();
        Ok((old.clone(), new.ok_or_else(|| invalid("missing new disk"))?))
    }

    /// The disk that leaves, and its slot.
    fn leaving(&self) -> Result<(usize, &ParityMember)> {
        let mut members = self.before.members.iter().enumerate();
        members
            .find(|(_, m)| Some(&m.member_guid) == self.outgoing.as_ref())
            .ok_or_else(|| invalid("missing outgoing disk"))
    }

    fn partner(&self) -> Result<partner::Partner> {
        let (old, new) = self.pair()?;
        Ok(partner::Partner {
            old: old.member_guid,
            new,
        })
    }

    /// Whether the change goes on without the owner. After a crash before md
    /// has changed anything the owner can still cancel it.
    pub(in super::super) fn unattended(&self) -> bool {
        !self.failed && (self.prepared || self.cancelling || self.stopped)
    }

    fn lost<'a>(layout: &'a Layout, set: &'a ParitySet) -> impl Iterator<Item = &'a ParityMember> {
        set.members.iter().filter(|m| !present(layout, m))
    }

    fn pointless(&self, layout: &Layout, pool: &str) -> Result<bool> {
        let new = self.added.as_ref();
        if self.change == Change::Replace {
            let Some(new) = new.filter(|m| present(layout, m)) else {
                return Ok(true);
            };
            let others = Self::lost(layout, &self.before)
                .any(|m| Some(&m.member_guid) != self.outgoing.as_ref());
            // md would rebuild a waiting disk into the place of the lost one.
            return Ok(others && !self.takes_part(layout, pool, new)?);
        }
        let old = self
            .before
            .members
            .iter()
            .find(|m| present(layout, m))
            .ok_or_else(|| invalid("no parity disk is left"))?;
        open_member(pool, layout, &self.before, old, false)?;
        let header = command("mdadm", &["--examine", &mapper(pool, &self.before, old)])?;
        Ok(field(&header, "Raid Devices")? != self.target()?.members.len().to_string())
    }

    fn takes_part(&self, layout: &Layout, pool: &str, new: &ParityMember) -> Result<bool> {
        open_member(pool, layout, &self.before, new, false)?;
        let dev = mapper(pool, &self.before, new);
        if blank_header(&dev)? {
            return Ok(false);
        }
        let header = command("mdadm", &["--examine", &dev])?;
        Ok(field(&header, "Device Role")? != "spare")
    }

    /// Frees a new disk whose format was killed.
    pub(in super::super) fn tidy(&self, pool: &str, layout: &Layout) -> Result<()> {
        let Some(disk) = layout
            .members
            .iter()
            .find(|m| self.added.is_none() && Some(&m.records_guid) == self.incoming.as_ref())
        else {
            return Ok(());
        };
        let lv = parity_lv_path(pool, disk, &self.before.home_id);
        if !Path::new(&lv).try_exists().map_err(unavailable)? {
            return Ok(());
        }
        let tags = lvm_on(disk, "lvs", &["--noheadings", "-o", "lv_tags", &lv])?;
        require(
            tags.trim()
                .split(',')
                .any(|t| t == format!("enz_pc_{}", self.before.home_id)),
            "unexpected volume on the new disk",
        )?;
        guard::close_unfinished_format(&lv)
    }

    fn save(&self, j: &Journal, pool: &str) -> Result<()> {
        let mut job = self.clone();
        job.stopped = super::super::writers::cohort::stopping();
        j.replace(&path(pool), &Some(job))
    }
    fn target(&self) -> Result<ParitySet> {
        let mut set = self.before.clone();
        if let Some(old) = &self.outgoing {
            let slot = set
                .members
                .iter()
                .position(|m| &m.member_guid == old)
                .ok_or_else(|| invalid("missing outgoing slot"))?;
            if self.change == Change::Replace {
                set.members[slot] = self
                    .added
                    .clone()
                    .ok_or_else(|| invalid("replacement is not proven"))?;
            } else {
                require(
                    slot + 1 == set.members.len(),
                    "only the final md slot can be removed",
                )?;
                set.members.pop();
            }
        } else {
            set.members.push(
                self.added
                    .clone()
                    .ok_or_else(|| invalid("new member is not proven"))?,
            );
        }
        if self.change == Change::Dual {
            set.policy.recipe = Recipe::Parity { p: 2 };
        }
        set.policy.scope = DiskScope::Exact {
            members: set.members.iter().map(|m| m.member_guid.clone()).collect(),
        };
        Ok(set)
    }
}

fn validate_change(
    change: &Change,
    width: usize,
    is_dual: bool,
    slot: Option<usize>,
) -> Result<()> {
    match change {
        Change::Grow | Change::Dual => {
            require(width < 6, "parity homes support at most six members")?;
            require(
                *change != Change::Dual || !is_dual,
                "home already has dual parity",
            )
        }
        Change::Shrink => {
            require(
                width > if is_dual { 4 } else { 3 },
                "cannot remove a member below the minimum parity width",
            )?;
            require(
                slot == Some(width - 1),
                "shrink can remove only the last md slot. Use replacement for a different slot",
            )
        }
        Change::Replace => require(slot.is_some(), "replacement requires an existing member"),
    }
}

pub(in super::super) fn plan(
    s: &Store,
    pool: &str,
    layout: &Layout,
    v: &Value,
    digest: String,
) -> Result<Job> {
    require(
        layout.writers_active.is_none()
            && layout.active_writer_homes.is_empty()
            && !s.has_active_job(pool)?,
        "close all writers and finish pending jobs before offline reshape",
    )?;
    let job = project(layout, v, digest)?;
    let set = &job.before;
    s.check_parity_admitted(pool, &set.home_id)?;
    let backup = s.journal.reshape_backup(pool, &set.home_id, &set.fs_uuid)?;
    require(
        !Path::new(&backup).try_exists().map_err(unavailable)?,
        "unresolved md reshape backup already exists",
    )?;
    if matches!(job.change, Change::Grow | Change::Dual) {
        s.admission_ledger()?.require_room_to_change(
            &format!("{pool}:{}:steady", set.home_id),
            job.reservation(set),
            "This server can't add a disk to this Parity folder.",
        )?;
    }
    let dir = mount_path(pool, &set.home_id);
    if job.change == Change::Shrink && super::super::linux::mounted(&dir, &set.fs_uuid, 5)? {
        super::super::keep::require_room_to_move(&dir)?;
    }
    if let Some(guid) = &job.incoming {
        let m = layout
            .members
            .iter()
            .find(|m| &m.records_guid == guid)
            .ok_or_else(|| invalid("missing incoming disk"))?;
        require(
            !Path::new(&parity_lv_path(pool, m, &set.home_id))
                .try_exists()
                .map_err(unavailable)?,
            "unexpected existing parity volume",
        )?;
        let free = lvm_on(
            m,
            "vgs",
            &[
                "--noheadings",
                "--units",
                "b",
                "--nosuffix",
                "-o",
                "vg_free",
                &vg(pool, m),
            ],
        )?;
        require(
            free.trim().parse::<u64>().map_err(invalid)? >= set.member_bytes,
            "new member lacks space for the parity slice",
        )?;
    }
    session::validate(&s.journal, pool, set, || {
        check_source(pool, set, None)?;
        healthy(pool, set, true, false)
    })?;
    if job.change == Change::Shrink {
        let bytes = shrink_bytes(&md_device_path(pool, &set.home_id), set)?;
        let used = command(
            "btrfs",
            &["filesystem", "usage", "-b", &mount_path(pool, &set.home_id)],
        )?;
        let used = field(&used, "Used")?.parse::<u64>().map_err(invalid)?;
        let bytes = file_system_bytes(set, bytes);
        require(
            used < bytes,
            "data does not fit the smaller parity home. Free space before shrinking",
        )?;
    }
    Ok(job)
}

fn project(layout: &Layout, v: &Value, digest: String) -> Result<Job> {
    let set = layout
        .parity_sets
        .iter()
        .find(|p| v["homeId"] == p.home_id && p.state == ParitySetState::Ready)
        .ok_or_else(|| invalid("unknown or non-ready parity home"))?;
    require(
        !layout
            .cache_attachments
            .iter()
            .any(|c| c.home_id == set.home_id),
        "detach the cache before changing parity membership",
    )?;
    let change = match v["action"].as_str() {
        Some("grow") => Change::Grow,
        Some("shrink") => Change::Shrink,
        Some("replace") => Change::Replace,
        Some("dual") => Change::Dual,
        _ => return Err(invalid("expected grow, shrink, replace or dual")),
    };
    let slot = set
        .members
        .iter()
        .position(|m| v["removeMember"] == m.member_guid);
    validate_change(&change, set.members.len(), dual(set), slot)?;
    let outgoing = if matches!(change, Change::Replace | Change::Shrink) {
        Some(
            set.members[slot.ok_or_else(|| invalid("missing outgoing member"))?]
                .member_guid
                .clone(),
        )
    } else {
        require(v["removeMember"].is_null(), "unexpected outgoing member")?;
        None
    };
    let incoming = if change != Change::Shrink {
        let m = layout
            .members
            .iter()
            .find(|m| v["addMember"] == m.records_guid)
            .ok_or_else(|| invalid("choose a new active pool member"))?;
        require(
            !set.members.iter().any(|x| x.member_guid == m.records_guid),
            "disk already belongs to this parity home",
        )?;
        Some(m.records_guid.clone())
    } else {
        require(v["addMember"].is_null(), "unexpected incoming member")?;
        None
    };
    let job = Job {
        before: set.clone(),
        change,
        incoming,
        outgoing,
        progress: None,
        added: None,
        prepared: false,
        cancelling: false,
        failed: false,
        stopped: false,
        abandoned: false,
        digest,
        swap: None,
    };
    job.check_budget(layout)?;
    Ok(job)
}

fn field<'a>(out: &'a str, key: &str) -> Result<&'a str> {
    out.lines()
        .filter_map(|l| l.split_once(':'))
        .find(|(k, _)| k.trim() == key)
        .map(|(_, v)| v.trim())
        .ok_or_else(|| invalid(format!("missing {key}")))
}
pub(in super::super) fn sys(md: &str, key: &str) -> Result<String> {
    let real = std::fs::canonicalize(md).map_err(unavailable)?;
    let name = real
        .file_name()
        .ok_or_else(|| invalid("invalid md device"))?;
    std::fs::read_to_string(Path::new("/sys/block").join(name).join("md").join(key))
        .map(|s| s.trim().to_owned())
        .map_err(unavailable)
}
fn shrink_bytes(md: &str, set: &ParitySet) -> Result<u64> {
    let kib = sys(md, "component_size")?.parse::<u64>().map_err(invalid)?;
    let data = set.members.len() - if dual(set) { 3 } else { 2 };
    capacity_bytes(kib, data)
}

// md/component_size and mdadm --array-size are both in KiB.
fn capacity_bytes(kib: u64, data: usize) -> Result<u64> {
    kib.checked_mul(1024 * data as u64)
        .filter(|n| *n > 0 && n.is_multiple_of(4096))
        .ok_or_else(|| invalid("invalid shrink size"))
}
fn mapper(pool: &str, set: &ParitySet, m: &ParityMember) -> String {
    format!(
        "/dev/mapper/{}",
        dm_name(pool, &m.member_guid, &set.home_id)
    )
}

fn present(layout: &Layout, m: &ParityMember) -> bool {
    layout
        .members
        .iter()
        .any(|d| d.records_guid == m.member_guid)
}

/// Opens one slice. Once md has begun, errors on it must not end the change.
/// md repairs them, and the check at the end judges the disks.
fn open_member(
    pool: &str,
    layout: &Layout,
    set: &ParitySet,
    m: &ParityMember,
    strict: bool,
) -> Result<()> {
    let disk = layout
        .members
        .iter()
        .find(|d| d.records_guid == m.member_guid)
        .ok_or_else(|| invalid("missing parity disk"))?;
    let lv = parity_lv_path(pool, disk, &set.home_id);
    require(
        lvm_on(disk, "lvs", &["--noheadings", "-o", "lv_uuid", &lv])?.trim() == m.lv_uuid,
        "parity volume identity changed",
    )?;
    let name = dm_name(pool, &m.member_guid, &set.home_id);
    if !guard::verify_dm_identity(&name, Some(&m.dm_uuid), Some(&lv))? {
        checksums::open_marked(&lv, &name, set.marks.as_ref())?;
        require(
            guard::verify_dm_identity(&name, Some(&m.dm_uuid), Some(&lv))?,
            "missing integrity mapping",
        )?;
    }
    checksums::settle(&[Volume {
        disk: disk.clone(),
        path: lv,
        name: name.clone(),
        marks: set.marks.clone(),
    }])?;
    if strict {
        super::verify_checksums(None, &name)?;
    }
    Ok(())
}

pub(super) fn wait(md: &str, lost: usize) -> Result<()> {
    let mut previous = String::new();
    let mut updated = Instant::now();
    loop {
        let action = sys(md, "sync_action")?;
        // The level can change before the kernel starts rebuilding Q.
        // During that gap sync_action is idle but the array is degraded.
        let idle = action == "idle" && sys(md, "reshape_position")? == "none";
        if idle && sys(md, "degraded")? == lost.to_string() {
            return Ok(());
        }
        require(
            !idle || updated.elapsed() < Duration::from_secs(30),
            "a disk dropped out of the array",
        )?;
        require(
            matches!(action.as_str(), "reshape" | "resync" | "recover" | "idle"),
            "unexpected sync action during reshape",
        )?;
        let progress = progress(md)?;
        if progress != previous {
            previous = progress;
            updated = Instant::now();
        }
        require(
            updated.elapsed() < STALL_TIMEOUT,
            "reshape stalled. Retaining job and backup",
        )?;
        std::thread::sleep(Duration::from_millis(250));
    }
}

/// How much of a smaller array its file system uses.
fn file_system_bytes(set: &ParitySet, bytes: u64) -> u64 {
    if set.is_spanned() {
        bytes
    } else {
        super::super::keep::without_tail(bytes)
    }
}

/// Without a size, the file system gets what the array has.
fn resize_fs(pool: &str, set: &ParitySet, size: Option<u64>) -> Result<()> {
    let md = md_device_path(pool, &set.home_id);
    let dir = mount_path(pool, &set.home_id);
    require(
        command("blkid", &["-s", "UUID", "-o", "value", &md])?.trim() == set.fs_uuid,
        "unexpected filesystem on parity array",
    )?;
    mount_root(&md, &dir, "rw")?;
    let result = check_source(pool, set, None).and_then(|()| match size {
        None => super::super::keep::fill_device(&dir, false),
        Some(size) => {
            super::super::keep::require_room_to_move(&dir)?;
            command("btrfs", &["filesystem", "resize", &size.to_string(), &dir]).map(drop)
        }
    });
    guard::verified_unmount_opt(&dir, Some(&set.fs_uuid), Some(&md))?;
    result
}

/// The disks with blocks on record that they failed to write. They may still
/// return older data.
pub(super) fn with_bad_blocks<'a>(devices: &[(String, &'a str)]) -> Result<Vec<&'a str>> {
    let mut found = Vec::new();
    for (dev, disk) in devices {
        let header = command("mdadm", &["--examine", dev])?;
        match field(&header, "Feature Map")? {
            "0x0" => (),
            "0x8" => found.push(*disk),
            _ => return Err(invalid("unexpected superblock features")),
        }
    }
    Ok(found)
}

/// The chunks with blocks on record, as sectors of each member.
fn bad_chunks(md: &str, chunk: u64) -> Result<BTreeSet<(u64, u64)>> {
    let mut chunks = BTreeSet::new();
    let dir = super::md_dir(md)?;
    for slot in 0..sys(md, "raid_disks")?.parse().map_err(invalid)? {
        let disk = super::md_slot(&dir, slot)?;
        let start: u64 = sys(md, &format!("{disk}/offset"))?
            .parse()
            .map_err(invalid)?;
        let listed = dir.join(disk).join("bad_blocks");
        let listed = std::fs::read_to_string(listed).map_err(unavailable)?;
        // A list that is too long for one page ends in the middle of a line.
        for line in listed
            .split_inclusive('\n')
            .filter_map(|l| l.strip_suffix('\n'))
        {
            let (at, len) = line.split_once(' ').ok_or_else(|| invalid(line))?;
            let at = at.parse::<u64>().map_err(invalid)?;
            let len = len.trim().parse::<u64>().map_err(invalid)?;
            let from = at.checked_sub(start).ok_or_else(|| invalid(line))?;
            chunks.insert((from / chunk * chunk, (from + len).div_ceil(chunk) * chunk));
        }
    }
    Ok(chunks)
}

/// Lets md compute the blocks on record from the other disks and write them
/// again. A repair would also derive parity from files nobody has checked yet.
pub(super) fn rewrite_bad_blocks(md: &str, chunk_bytes: u64) -> Result<()> {
    if sys(md, "array_state")?.starts_with("read") {
        command("mdadm", &["--readwrite", md])?;
    }
    // md looks for more work for a moment after each range and is busy then.
    let put = |key: &str, value: &str| {
        let path = super::rebuild::sysfs(md, key)?;
        let started = Instant::now();
        loop {
            match std::fs::write(&path, value) {
                Err(_) if started.elapsed() < Duration::from_secs(10) => {
                    std::thread::sleep(Duration::from_millis(50));
                }
                done => return done.map_err(unavailable),
            }
        }
    };
    let mut before = BTreeSet::new();
    loop {
        // The kernel lists only as many blocks as fit into one page.
        let chunks = bad_chunks(md, chunk_bytes / 512)?;
        if chunks.is_empty() || chunks == before {
            return Ok(());
        }
        for (from, to) in &chunks {
            require(
                !super::super::writers::cohort::stopping(),
                "the server is stopping",
            )?;
            put("sync_max", "max")?;
            put("sync_min", &from.to_string())?;
            put("sync_max", &to.to_string())?;
            put("sync_action", "check")?;
            // md waits at the end of the range until it is told to stop, but
            // it ends by itself at the end of the disks.
            let started = Instant::now();
            loop {
                std::thread::sleep(Duration::from_millis(50));
                let done = sys(md, "sync_completed")?;
                let at = done.split('/').next().unwrap_or_default().trim();
                if at.parse::<u64>().is_ok_and(|at| at >= *to) || sys(md, "sync_action")? == "idle"
                {
                    break;
                }
                require(
                    started.elapsed() < Duration::from_secs(120),
                    "the damaged blocks could not be written again",
                )?;
            }
            put("sync_action", "idle")?;
        }
        before = chunks;
    }
}

pub(super) fn note_unreadable(disks: &[Member], bad: &[&str]) -> crate::operation::Refusal {
    let names: Vec<_> = disks
        .iter()
        .filter(|m| bad.contains(&m.records_guid.as_str()))
        .map(|m| format!("{} ({})", m.disk.model.trim(), m.disk.serial))
        .collect();
    invalid(format!(
        "Some blocks can’t be stored anymore on {}. The other disks still have their contents. Shut the server down, take out what is named here and start again",
        names.join(" and ")
    ))
}

/// A change that was given up leaves an array without its write protection,
/// and every check would refuse it. After a repair it still has the slow one.
/// The caller has made sure that no disk of the set is lost.
pub(super) fn restore_protection(
    journal: &Journal,
    pool: &str,
    layout: &Layout,
    set: &ParitySet,
) -> Result<()> {
    let groups = super::protection::groups(journal, pool, &layout.members, set);
    for (tier, members) in set.groups() {
        let extra = set.extra_tiers.iter().find(|t| t.tier_index == tier);
        for m in members {
            super::open_closed(pool, set, &layout.members, extra, m)?;
        }
    }
    let mut unfit = Vec::new();
    let mut safe = true;
    for group in &groups {
        let headers = group.headers()?;
        if !group.fits(&headers) {
            safe &= headers.iter().all(|m| m.protected);
            unfit.push(group);
        }
    }
    if unfit.is_empty() {
        return Ok(());
    }
    let dir = mount_path(pool, &set.home_id);
    if let Err(e) = guard::verified_unmount_opt(&dir, Some(&set.fs_uuid), None) {
        require(safe, &e.1)?;
        tracing::warn!(pool, home = %set.home_id, %e, "saving stays slow until the next start");
        return Ok(());
    }
    for group in unfit {
        group.switch()?;
        command("btrfs", &["device", "scan", &group.md])?;
    }
    Ok(())
}

struct Array<'a> {
    journal: &'a Journal,
    layout: &'a Layout,
    pool: &'a str,
    md: String,
    backup: String,
    allowed: BTreeSet<String>,
    job: &'a Job,
    target: ParitySet,
}

impl Array<'_> {
    fn detail(&self) -> Result<String> {
        let out = command("mdadm", &["--detail", &self.md])?;
        guard::validate_md_components(&self.md, &out, Some(&self.target.md_uuid), &self.allowed)?;
        Ok(out)
    }
    fn contains(&self, guid: &str) -> Result<Option<Option<usize>>> {
        let name = dm_name(self.pool, guid, &self.target.home_id);
        for (slot, path) in guard::parse_md_detail_components(&self.detail()?)? {
            if guard::resolve_md_component_dm_name(&path)? == name {
                return Ok(Some(slot));
            }
        }
        Ok(None)
    }
    fn assemble(&self, devices: &[String], update: Option<&str>) -> Result<()> {
        let uuid = format!("--uuid={}", self.target.md_uuid);
        let mut args = vec!["--assemble", &self.md, &uuid];
        if self.any_lost() {
            args.push("--run");
            if (self.job.swap.is_none() || self.job.abandoned) && self.unclean(devices)? {
                // Without the lost disk md can't tell which of the last writes
                // are complete. The check at the end names damaged files.
                super::rebuild::note_forced(self.journal, self.pool, &self.target.home_id)?;
                args.push("--force");
            }
        } else if self.job.promoted() || (self.job.swap.is_some() && self.job.abandoned) {
            // md counts both copies of a replacing slot. The original
            // members still cover every slot even without the partial copy.
            args.push("--run");
        }
        if update.is_some() {
            args.extend(update);
        } else if Path::new(&self.backup).try_exists().map_err(unavailable)? {
            args.extend(["--backup-file", &self.backup]);
        }
        args.extend(devices.iter().map(String::as_str));
        missed::before_assembly(
            self.journal,
            self.pool,
            &self.target.home_id,
            0,
            &self.target.members,
            &args,
        );
        command("mdadm", &args)?;
        self.detail()?;
        Ok(())
    }
    fn any_lost(&self) -> bool {
        self.lost(&self.job.before) + self.lost(&self.target) > 0
    }
    fn lost(&self, set: &ParitySet) -> usize {
        Job::lost(self.layout, set).count()
    }
    /// The write journal of single parity covers this case on its own.
    fn unclean(&self, devices: &[String]) -> Result<bool> {
        for dev in devices {
            let header = command("mdadm", &["--examine", dev])?;
            if header.lines().any(|l| l.trim_start().starts_with("PPL :")) {
                return Ok(false);
            }
            if field(&header, "State")? != "clean" {
                return Ok(true);
            }
        }
        Ok(false)
    }
    fn complete(&self) -> Result<()> {
        let set = &self.target;
        let lost = self.lost(set);
        verify_running_md_geometry(
            self.pool,
            &self.md,
            set,
            set.members.len() - lost,
            lost == 0,
        )?;
        let policy = sys(&self.md, "consistency_policy")?;
        let given_up = lost > 0 && policy == "resync";
        check_sync(
            |policy| given_up || protects(set, policy),
            |key| sys(&self.md, key),
            false,
        )?;
        if lost == 0 {
            events(self.pool, set)?;
        }
        Ok(())
    }
    fn reopen(&self) -> Result<()> {
        let before = &self.job.before;
        let mut devices = vec![];
        if self.any_lost() {
            // It can still run with the lost disk, or not run without it.
            guard::verified_md_stop(&self.md, Some(&before.md_uuid), &self.allowed)?;
        }
        for pm in self.job.components(self.layout) {
            open_member(self.pool, self.layout, before, pm, !self.job.prepared)?;
            let dev = mapper(self.pool, before, pm);
            // Only a freshly zero-proven incoming member can lack a superblock.
            // A failed examine on a nonempty header must never become --add.
            if Some(pm) == self.job.added.as_ref() && blank_header(&dev)? {
                continue;
            }
            let header = command("mdadm", &["--examine", &dev])?;
            require(
                field(&header, "Array UUID")? == before.md_uuid,
                "unexpected component array UUID",
            )?;
            devices.push(dev);
        }
        if !Path::new(&self.md).try_exists().map_err(unavailable)?
            && let Err(e) = self.assemble(&devices, None)
        {
            if self.job.swap.is_none() || self.any_lost() {
                return Err(e);
            }
            self.finish_orphan(true)?;
            self.assemble(&devices, None)?;
        }
        self.detail()?;
        if self.job.swap.is_some() {
            live::thaw(&self.md)?;
        }
        // The file system of a grown home needs all of its groups.
        for tier in &before.extra_tiers {
            super::span::assemble_extra_tier(
                self.journal,
                self.pool,
                &before.home_id,
                tier,
                before.marks.as_ref(),
                &self.layout.members,
                false,
                false,
            )?;
        }
        if self.any_lost() || self.job.promoted() {
            // What is missing now depends on how far the change got.
            return Ok(());
        }
        wait(&self.md, 0)
    }
    /// Takes the new disk out again.
    fn withdraw(&self) -> Result<()> {
        if let Some(new) = &self.job.added
            && let Some(slot) = self.contains(&new.member_guid)?
        {
            let dev = mapper(self.pool, &self.job.before, new);
            if slot.is_some() {
                command("mdadm", &["--manage", &self.md, "--fail", &dev])?;
            }
            command("mdadm", &["--manage", &self.md, "--remove", &dev])?;
        }
        wait(&self.md, self.lost(&self.target))?;
        if self.job.change == Change::Shrink {
            resize_fs(self.pool, &self.target, None)?;
        }
        Ok(())
    }
    fn reshape(&self) -> Result<()> {
        let md = &self.md;
        let before = &self.job.before;
        let width = self.target.members.len();
        // A running reshape reads as "4 (3)".
        let disks = sys(md, "raid_disks")?;
        let current = disks.split(' ').next().unwrap_or_default();
        let current = current.parse::<usize>().map_err(invalid)?;
        let replacing = self.job.change == Change::Replace;
        require(
            current == width || current == before.members.len(),
            "unexpected intermediate array width",
        )?;
        let lost = self.lost(&self.target);
        if current != width || replacing {
            require(
                self.any_lost() || self.job.promoted() || sys(md, "degraded")? == "0",
                "cannot change degraded parity home",
            )?;
            if !replacing {
                super::protection::unprotect(md, || {
                    guard::verified_md_stop(md, Some(&before.md_uuid), &self.allowed)?;
                    self.reopen()
                })?;
            }
            if let Some(new) = &self.job.added
                && self.job.swap.is_none()
            {
                let dev = mapper(self.pool, before, new);
                if self.contains(&new.member_guid)?.is_none() {
                    command("mdadm", &["--manage", md, "--add", &dev])?;
                }
                let old = self.job.outgoing.is_some().then(|| self.job.leaving());
                if replacing
                    && self.contains(&new.member_guid)? == Some(None)
                    && let Some((_, old)) = old.transpose()?
                    && present(self.layout, old)
                {
                    command(
                        "mdadm",
                        &[
                            "--manage",
                            md,
                            "--replace",
                            &mapper(self.pool, before, old),
                            "--with",
                            &dev,
                        ],
                    )?;
                }
            }
            if !replacing {
                if self.job.change == Change::Shrink {
                    let kib = shrink_bytes(md, before)? / 1024;
                    command("mdadm", &["--grow", md, &format!("--array-size={kib}")])?;
                }
                let count = format!("--raid-devices={width}");
                let mut args = vec!["--grow", md, &count, "--backup-file", &self.backup];
                if self.job.change == Change::Dual {
                    args.push("--level=6");
                }
                if dual(&self.target) {
                    // Preserve existing stripe layout while building Q on the new device (avoids rolling backup).
                    args.push("--layout=preserve");
                }
                command("mdadm", &args)?;
            }
            if let Err(e) = wait(md, lost) {
                if self.job.swap.is_none() || lost != 0 || !(self.any_lost() || self.job.promoted())
                {
                    return Err(e);
                }
                self.finish_orphan(false)?;
            }
        }
        if lost > 0 {
            wait(md, lost)?;
        }
        require(
            sys(md, "raid_disks")? == width.to_string() && sys(md, "degraded")? == lost.to_string(),
            "incomplete parity reshape",
        )?;
        for (slot, m) in self.target.members.iter().enumerate() {
            require(
                !present(self.layout, m) || self.contains(&m.member_guid)? == Some(Some(slot)),
                "target member is not in the expected slot",
            )?;
        }
        if self.job.outgoing.is_some() {
            let (_, old) = self.job.leaving()?;
            if let Some(slot) = self.contains(&old.member_guid)? {
                require(slot.is_none(), "outgoing disk is still active")?;
                command(
                    "mdadm",
                    &["--manage", md, "--remove", &mapper(self.pool, before, old)],
                )?;
            }
        }
        if self.job.promoted() && lost == 0 {
            self.refresh_swap_roles()?;
        }
        if self.job.change == Change::Shrink && sys(md, "consistency_policy")? == "resync" {
            command("mdadm", &["--grow", md, "--array-size=max"])?;
        }
        let devices: Vec<_> = self
            .target
            .members
            .iter()
            .filter(|m| present(self.layout, m))
            .map(|m| (mapper(self.pool, &self.target, m), m.member_guid.as_str()))
            .collect();
        let group = super::protection::Group {
            journal: Some(self.journal),
            members: &self.target.members,
            tier: 0,
            pool: self.pool,
            home: &self.target.home_id,
            layout: &self.layout.members,
            md: md.clone(),
            uuid: &self.target.md_uuid,
            devices,
            lost,
            spare: 1 + usize::from(dual(&self.target)),
            chunk_bytes: self.target.chunk_bytes,
            want: if lost == 0 || dual(&self.target) {
                "bitmap"
            } else {
                "ppl"
            },
        };
        // While degraded, keep bad-block records so stale data never stands in for missing blocks.
        let bare = sys(md, "consistency_policy")? == "resync"
            && (lost == 0 || with_bad_blocks(&group.devices)?.is_empty());
        if bare || (lost == 0 && !group.fits(&group.headers()?)) {
            let restart = |update: Option<&str>| {
                guard::verified_md_stop(md, Some(&before.md_uuid), &self.allowed)?;
                let devices: Vec<_> = group.devices.iter().map(|(dev, _)| dev.clone()).collect();
                self.assemble(&devices, update)
            };
            super::protection::unprotect(md, || restart(None))?;
            group.protect(&restart)?;
        }
        wait(md, lost)?;
        self.complete()?;
        if matches!(self.job.change, Change::Grow | Change::Shrink) {
            resize_fs(self.pool, &self.target, None)?;
        }
        Ok(())
    }
}

/// `existing` is for a folder that must open again, also at the limit for new
/// ones.
pub(super) fn reserve(
    s: &mut Store,
    pool: &str,
    set: &ParitySet,
    count: usize,
    existing: bool,
) -> Result<()> {
    let key = format!("{pool}:{}:steady", set.home_id);
    let mut ledger = s.admission_ledger()?;
    let mut entry = ledger
        .mappings
        .remove(&key)
        .ok_or_else(|| invalid("missing parity reservation"))?;
    let mut trial = ledger.clone();
    for (k, v) in super::super::ledger::reconcile_host_rescue_ledger()? {
        trial.mappings.entry(k).or_insert(v);
    }
    entry.count = count;
    ledger.existing = existing;
    trial.existing = existing;
    trial.admit_slices(key.clone(), entry.clone())?;
    ledger.admit_slices(key, entry)?;
    ledger.existing = false;
    s.save_admission_ledger(&ledger)
}

// Before the first zero-proof checkpoint only the exact disk and job tag
// identify this slice. Bind cleanup to the recorded UUIDs once available.
pub(super) fn remove_incoming_slice(
    pool: &str,
    layout: &Layout,
    disk: &Member,
    set: &ParitySet,
    tier: u32,
    added: Option<&ParityMember>,
    progress: Option<&ZeroProofProgress>,
) -> Result<()> {
    let ids = BTreeSet::from([disk.records_guid.clone()]);
    let lv = span::tier_lv_name(&set.home_id, tier);
    let binding = added
        .map(|m| (&m.lv_uuid, &m.dm_uuid))
        .or_else(|| progress.map(|p| (&p.lv_uuid, &p.dm_uuid)));
    if let (Some(m), Some(p)) = (added, progress) {
        require(
            m.lv_uuid == p.lv_uuid && m.dm_uuid == p.dm_uuid,
            "incoming proof identity changed",
        )?;
    }
    let known = binding
        .map(|(lv, _)| (disk.records_guid.clone(), lv.clone()))
        .into_iter()
        .collect();
    let rows = guard::inventory_job_lvs(pool, &layout.members, &ids, &lv, None, &known)?;
    let name = span::tier_dm_name(pool, &disk.records_guid, &set.home_id, tier);
    if rows.is_empty() {
        return require(
            !Path::new(&format!("/dev/mapper/{name}"))
                .try_exists()
                .map_err(unavailable)?,
            "orphan incoming mapper",
        );
    }
    require(
        rows.len() == 1
            && !layout
                .parity_sets
                .iter()
                .any(|p| p.members.iter().any(|m| m.lv_uuid == rows[0].lv_uuid)),
        "ambiguous incoming volume",
    )?;
    let tag = match tier {
        0 => format!("enz_pc_{}", set.home_id),
        _ => span::tier_lv_tag(&set.home_id, tier),
    };
    let plan = guard::validate_lv_removal_batch(
        pool,
        &layout.members,
        &ids,
        &lv,
        Some(&tag),
        &known,
        &rows,
        Some(layout),
        None,
    )?;
    guard::close_unfinished_format(&span::tier_lv_path(pool, disk, &set.home_id, tier))?;
    guard::verified_dm_close(
        &name,
        binding.map(|(_, dm)| dm.as_str()),
        Some(&span::tier_lv_path(pool, disk, &set.home_id, tier)),
    )?;
    guard::execute_validated_lv_removals(&layout.members, &plan)?;
    require(
        guard::inventory_job_lvs(pool, &layout.members, &ids, &lv, None, &known)?.is_empty(),
        "incoming volume still present",
    )
}

// Saved progress is only a hint: an interrupted format can report success, so a failed read restarts format.
pub(super) fn prepare_slice(
    pool: &str,
    layout: &Layout,
    disk: &Member,
    set: &ParitySet,
    front: Option<u64>,
    progress: Option<ZeroProofProgress>,
    save: &mut dyn FnMut(Option<&ZeroProofProgress>) -> Result<()>,
) -> Result<ParityMember> {
    let clear = || remove_incoming_slice(pool, layout, disk, set, 0, None, None);
    let prove = |progress, save: &mut dyn FnMut(Option<&ZeroProofProgress>) -> Result<()>| {
        provision_and_prove_member(
            pool,
            disk,
            &set.home_id,
            set.member_bytes,
            set.members[0].journal_size,
            set.marks.as_ref(),
            front,
            progress,
            |p| save(Some(p)),
        )
    };
    if let Some(progress) = progress.filter(|p| p.wiped > 0 || p.next_offset > 0) {
        match prove(Some(progress), save) {
            Err(e) if super::super::writers::cohort::ended_by_stop() => return Err(e),
            Err(e) => tracing::warn!(pool, %e, "formatting the new disk again"),
            proven => return proven,
        }
        save(None)?;
    }
    clear()?;
    prove(None, save)
}

fn reclaim(pool: &str, layout: &Layout, job: &Job) -> Result<()> {
    let Some(guid) = &job.outgoing else {
        return Ok(());
    };
    let set = &job.before;
    let old = set
        .members
        .iter()
        .find(|m| &m.member_guid == guid)
        .ok_or_else(|| invalid("missing outgoing identity"))?;
    require(
        !layout
            .parity_sets
            .iter()
            .any(|s| s.members.iter().any(|m| m.lv_uuid == old.lv_uuid)),
        "outgoing volume still referenced",
    )?;
    let Some(member) = layout.members.iter().find(|m| &m.records_guid == guid) else {
        // A lost disk took its slice along.
        return Ok(());
    };
    let ids = BTreeSet::from([guid.clone()]);
    let uuids = std::collections::BTreeMap::from([(guid.clone(), old.lv_uuid.clone())]);
    let name = parity_lv_name(&set.home_id);
    let rows = guard::inventory_job_lvs(pool, &layout.members, &ids, &name, None, &uuids)?;
    let plan = guard::validate_lv_removal_batch(
        pool,
        &layout.members,
        &ids,
        &name,
        Some(&format!("enz_pc_{}", set.home_id)),
        &uuids,
        &rows,
        Some(layout),
        None,
    )?;
    guard::verified_dm_close(
        &dm_name(pool, guid, &set.home_id),
        Some(&old.dm_uuid),
        Some(&parity_lv_path(pool, member, &set.home_id)),
    )?;
    guard::execute_validated_lv_removals(&layout.members, &plan)?;
    require(
        guard::inventory_job_lvs(pool, &layout.members, &ids, &name, None, &uuids)?.is_empty(),
        "outgoing volume still present",
    )
}

struct Work {
    index: usize,
    committed: bool,
}

fn begin(s: &mut Store, pool: &str, layout: &Layout, job: &Job) -> Result<Work> {
    let before = job.before.clone();
    let index = layout
        .parity_sets
        .iter()
        .position(|p| p.home_id == before.home_id)
        .ok_or_else(|| invalid("missing parity home"))?;
    job.check_base(s, pool, layout)?;
    let replay = pending_job(&s.journal, pool)?.is_some();
    let committed = layout.parity_sets[index] != before;
    if committed {
        require(
            layout.parity_sets[index] == job.target()?,
            "parity layout changed during reshape",
        )?;
    }
    if !replay {
        job.check_budget(layout)?;
    }
    s.check_parity_admitted(pool, &before.home_id)?;

    let count = job.reservation(&before);
    let existing = replay || matches!(job.change, Change::Replace | Change::Shrink);
    reserve(s, pool, &before, count, existing)?;
    job.save(&s.journal, pool)?;
    session::fence(&s.journal, pool, &layout.parity_sets[index])?;
    Ok(Work { index, committed })
}

fn offline(
    journal: &Journal,
    installation: &str,
    pool: &str,
    layout: &Layout,
    job: &mut Job,
    work: &Work,
) -> Result<Layout> {
    let Work { index, committed } = *work;
    let before = job.before.clone();
    let mut next = layout.clone();
    let md = md_device_path(pool, &before.home_id);
    let dir = mount_path(pool, &before.home_id);
    if job.swap.is_some() && super::rebuild::reading(pool, &before.fs_uuid).is_some() {
        super::super::readiness::stop_area_folders(pool, &before.fs_uuid)?;
        super::super::readiness::detach_area_folders(layout, &before.fs_uuid)?;
        guard::verified_unmount_opt(&dir, Some(&before.fs_uuid), Some(&md))?;
        let names = before
            .members
            .iter()
            .map(|m| dm_name(pool, &m.member_guid, &before.home_id))
            .collect();
        guard::verified_md_stop(&md, Some(&before.md_uuid), &names)?;
        super::rebuild::note_reading(pool, &before.fs_uuid, None);
    }
    guard::verified_unmount_opt(&dir, Some(&before.fs_uuid), Some(&md))?;
    if !committed {
        let allowed = before
            .members
            .iter()
            .chain(job.added.iter())
            .map(|m| dm_name(pool, &m.member_guid, &before.home_id))
            .collect();
        if let Some(guid) = job.incoming.clone()
            && job.added.is_none()
        {
            let disk = layout
                .members
                .iter()
                .find(|m| m.records_guid == guid)
                .ok_or_else(|| invalid("missing incoming disk"))?;
            let pm = prepare_slice(
                pool,
                layout,
                disk,
                &before,
                before.ready.as_ref().map(|r| r.bytes),
                job.progress.clone(),
                &mut |progress| {
                    job.progress = progress.cloned();
                    job.save(journal, pool)
                },
            )?;
            job.added = Some(pm);
            job.save(journal, pool)?;
        }
        if job.swap.is_some() {
            swap::close_orphan(&before, &allowed)?;
            if job.abandoned {
                // An array that still runs would go on with the copy.
                guard::verified_md_stop(&md, Some(&before.md_uuid), &allowed)?;
                job.recheck_abandoned(pool, layout);
            }
            job.recover_swap(pool, layout)?;
            job.save(journal, pool)?;
        } else if job.prepared
            && !job.abandoned
            && before
                .members
                .iter()
                .chain(job.added.iter())
                .any(|m| !present(layout, m))
            && job.pointless(layout, pool)?
        {
            job.abandoned = true;
            job.save(journal, pool)?;
        }
        let target = if job.abandoned {
            before.clone()
        } else {
            job.target()?
        };
        next.parity_sets[index] = target.clone();
        next.validate(installation)?;
        super::super::policy::check_record_budget(&next, true)?;
        let backup = journal.reshape_backup(pool, &before.home_id, &before.fs_uuid)?;
        let array = Array {
            journal,
            layout,
            pool,
            md,
            backup,
            allowed,
            job,
            target,
        };
        array.reopen()?;
        if job.abandoned {
            array.withdraw()?;
            if job.swap.is_some() && !array.any_lost() {
                array.refresh_swap_roles()?;
                array.complete()?;
            }
            return Ok(next);
        }
        if !job.prepared {
            healthy(pool, &before, true, false)?;
            if job.change == Change::Shrink {
                let bytes = shrink_bytes(&array.md, &before)?;
                resize_fs(pool, &before, Some(file_system_bytes(&before, bytes)))?;
            }
            super::super::failpoint("reshape-before-prepare")?;
            let mut prepared = job.clone();
            prepared.prepared = true;
            prepared.save(journal, pool)?;
        }
        array.reshape()?;
    }
    Ok(next)
}

fn record(s: &mut Store, pool: &str, target: &ParitySet, job: &Job) -> Result<Layout> {
    s.check_loss(pool)?;
    // Other folders can have changed since the change began.
    let mut next = (*s.verified_layout(pool)?).clone();
    if !next.parity_sets.contains(target) {
        let slot = next
            .parity_sets
            .iter_mut()
            .find(|p| **p == job.before)
            .ok_or_else(|| invalid("parity layout changed during reshape"))?;
        *slot = target.clone();
        next.validate(s.installation())?;
        super::super::policy::check_record_budget(&next, true)?;
        let disks = next
            .members
            .iter()
            .cloned()
            .map(RecordDisk::open)
            .collect::<Result<Vec<_>>>()?;
        let base = s
            .history(pool)?
            .tip()
            .cloned()
            .ok_or_else(|| invalid("missing pool head"))?;
        let head = s.commit(
            pool,
            Some(&base),
            enzimos_server_protocol::SmartOperation::SmartPoolAreaCreate,
            &job.digest,
            &next,
            &disks,
        )?;
        use super::super::writers::cohort::Cohort;
        if !Cohort::lookup_all(pool).is_empty() {
            super::super::readiness::advance_writers(&base, &head, &next)?;
            Cohort::advance_pool_heads(pool, &head);
        }
    }
    Ok(next)
}

fn commit(s: &mut Store, pool: &str, target: &ParitySet, job: &Job) -> Result<Layout> {
    let next = record(s, pool, target, job)?;
    if job.abandoned {
        remove_incoming(pool, &next, job)?;
    } else {
        reclaim(pool, &next, job)?;
    }
    reserve(s, pool, target, target.total_slice_count(), true)?;
    Ok(next)
}
fn clear(s: &Store, pool: &str, set: &ParitySet) -> Result<()> {
    s.journal
        .consume(&format!("pools/{pool}/reshape-{}.backup", set.home_id))?;
    s.journal.replace(&path(pool), &None::<Job>)?;
    super::super::store::set_cached_pool_pending_job(pool, s.has_active_job(pool)?);
    Ok(())
}

fn hand_over(s: &Store, pool: &str, layout: &Layout, set: &ParitySet, job: &Job) -> Result<()> {
    super::rebuild::check_all(&s.journal, pool, layout, set, &job.digest)?;
    clear(s, pool, set)
}

fn remove_incoming(pool: &str, layout: &Layout, job: &Job) -> Result<()> {
    // A new disk that is gone took its slice along.
    let Some(disk) = layout
        .members
        .iter()
        .find(|d| Some(&d.records_guid) == job.incoming.as_ref())
    else {
        return Ok(());
    };
    remove_incoming_slice(
        pool,
        layout,
        disk,
        &job.before,
        0,
        job.added.as_ref(),
        job.progress.as_ref(),
    )
}

fn rollback(mut s: Store, pool: &str, layout: &Layout, job: &Job) -> Result<()> {
    job.check_cancel(layout)?;
    let set = &job.before;
    s.check_parity_admitted(pool, &set.home_id)?;
    session::fence(&s.journal, pool, set)?;
    let backup = s.journal.reshape_backup(pool, &set.home_id, &set.fs_uuid)?;
    require(
        !Path::new(&backup).try_exists().map_err(unavailable)?,
        "reshape backup prevents cancellation",
    )?;
    // Without one of its old disks the array can't be checked. Replacing that
    // disk does so later, and has to wait for the end of this change.
    let complete = Job::lost(layout, set).next().is_none();
    if complete {
        for m in &set.members {
            open_member(pool, layout, set, m, true)?;
        }
        assemble_readonly(&s.journal, pool, set, &layout.members)?;
        check_source(pool, set, None)?;
        healthy(pool, set, true, false)?;
    }
    // The entire original array is accounted for. Only the unused incoming
    // slice can be removed, and the cancellation remains durable throughout.
    remove_incoming(pool, layout, job)?;
    if job.change == Change::Shrink {
        // A crash can land after Btrfs relocation but before the md prepare
        // barrier. Return the filesystem to the original array capacity.
        let restore = || -> Result<()> {
            if !complete {
                assemble_readonly(&s.journal, pool, set, &layout.members)?;
            }
            let dir = mount_path(pool, &set.home_id);
            let md = md_device_path(pool, &set.home_id);
            guard::verified_unmount_opt(&dir, Some(&set.fs_uuid), Some(&md))?;
            resize_fs(pool, set, None)
        };
        match restore() {
            // Only space is missing until the lost disk is replaced.
            Err(e) if !complete => tracing::warn!(pool, %e, "the parity home stays smaller"),
            result => result?,
        }
    }
    reserve(&mut s, pool, set, set.total_slice_count(), true)?;
    hand_over(&s, pool, layout, set, job)
}

/// A long wait for the store costs less than doing hours of work again.
const STORE_WAIT: Duration = Duration::from_secs(15 * 60);

/// Changes the array. The caller holds the pool's lease. The store is free
/// while the disks are formatted, rebuilt and checked.
pub(in super::super) fn start(
    mut s: Store,
    mount: super::super::journal::IntentMount,
    pool: &str,
    layout: &Layout,
    mut job: Job,
) -> Result<Store> {
    let work = begin(&mut s, pool, layout, &job)?;
    let installation = s.installation().to_owned();
    let journal = Journal::pin(mount.clone(), false)?;
    drop(s);
    let next = offline(&journal, &installation, pool, layout, &mut job, &work)?;
    let target = &next.parity_sets[work.index];
    let mut s = Store::open_wait(mount.clone(), STORE_WAIT)?;
    let next = commit(&mut s, pool, target, &job)?;
    hand_over(&s, pool, &next, target, &job)?;
    drop(s);
    super::rebuild::run(&mount, pool)?;
    Store::open_wait(mount, STORE_WAIT)
}

/// Finishes or cancels a change that was interrupted.
fn resume(mount: &super::super::journal::IntentMount, pool: &str) -> Result<()> {
    let s = Store::open_wait(mount.clone(), STORE_WAIT)?;
    let Some(mut job) = pending_job(&s.journal, pool)? else {
        return Ok(());
    };
    s.check_pool_admitted(pool)?;
    let layout = (*s.verified_layout(pool)?).clone();
    // Older versions could enroll an over-budget job before checking the
    // actual member proof. Recover it without attempting allocation again.
    if job.cancelling || (!job.prepared && job.check_budget(&layout).is_err()) {
        job.request_cancel(&s, pool, &layout)?;
        rollback(s, pool, &layout, &job)?;
        return super::rebuild::run(mount, pool);
    }
    require(
        job.prepared || !super::super::activation::degraded(&layout),
        "offline parity change requires all members",
    )?;
    start(s, mount.clone(), pool, &layout, job).map(drop)
}

pub(in super::super) fn settle(
    mount: &super::super::journal::IntentMount,
    pool: &str,
) -> Result<()> {
    if super::super::writers::cohort::ended_by_stop() {
        return note_stop(&Journal::for_dispatch(mount.clone())?, pool);
    }
    let mut s = Store::open_wait(mount.clone(), STORE_WAIT)?;
    if let Some(mut job) = pending_job(&s.journal, pool)? {
        job.failed = true;
        job.save(&s.journal, pool)?;
    }
    s.after_repair(pool)
}

/// Lets a running change go on by itself after the next start.
pub(in super::super) fn note_stop(j: &Journal, pool: &str) -> Result<()> {
    match pending_job(j, pool)? {
        Some(job) if !job.failed && super::super::pool_busy(pool) => job.save(j, pool),
        _ => Ok(()),
    }
}

pub(in super::super) fn spawn(
    mount: &super::super::journal::IntentMount,
    pool: &str,
) -> Result<()> {
    let (mount, pool) = (mount.clone(), pool.to_owned());
    std::thread::Builder::new()
        .name("parity-change".into())
        .spawn(move || {
            let result =
                super::super::acquire_pool_lease(&pool, super::super::REPAIR).and_then(|_lease| {
                    resume(&mount, &pool).inspect_err(|_| {
                        if let Err(e) = settle(&mount, &pool) {
                            tracing::warn!(pool, %e, "folders stay closed after a parity change");
                        }
                    })
                });
            if let Err(e) = result {
                tracing::warn!(pool, %e, "parity change stopped");
            }
        })
        .map(drop)
        .map_err(unavailable)
}

/// Continues changes that a restart interrupted after md had begun.
pub(in super::super) fn resume_all(mount: &super::super::journal::IntentMount) -> Result<()> {
    let s = Store::open_wait(mount.clone(), Duration::from_secs(30))?;
    let mut waiting = s.enrolled_pools()?;
    waiting.retain(|pool| !super::super::pool_busy(pool));
    let mut copies = waiting.clone();
    copies.retain(|pool| {
        pending_job(&s.journal, pool)
            .and_then(|job| live::waits(&s, pool, job.as_ref()))
            .unwrap_or(false)
    });
    waiting.retain(|pool| {
        pending_job(&s.journal, pool).is_ok_and(|job| {
            job.is_some_and(|job| {
                job.unattended()
                    && !live::owns(&s.journal, pool, &job).unwrap_or_else(|_| live::active(&job))
            })
        }) && s.verified_layout(pool).is_ok()
    });
    drop(s);
    copies
        .iter()
        .try_for_each(|pool| live::spawn(mount, pool))?;
    waiting.iter().try_for_each(|pool| spawn(mount, pool))
}

pub(in super::super) fn status(pool: &str, layout: &Layout, job: &Job) -> Value {
    let set = &job.before;
    let folders: Vec<&str> = layout
        .folders
        .iter()
        .filter(|f| f.retained_until.is_none() && f.area == set.fs_uuid)
        .map(|f| f.name.as_str())
        .collect();
    let md = md_device_path(pool, &set.home_id);
    let part = |done: u64, total: u64| (total > 0).then(|| done.saturating_mul(100) / total);
    let (stage, percent) = if job.cancelling {
        ("cancel", None)
    } else if !job.prepared {
        let p = job.progress.as_ref();
        ("prepare", p.and_then(|p| part(p.next_offset, p.size_bytes)))
    } else if sys(&md, "sync_action").is_ok_and(|a| a != "check" && a != "idle") {
        let done = sys(&md, "sync_completed").ok().and_then(|s| {
            let (done, total) = s.split_once('/')?;
            part(done.trim().parse().ok()?, total.trim().parse().ok()?)
        });
        ("change", done)
    } else {
        ("check", None)
    };
    serde_json::json!({
        "change": job.change,
        "folders": folders,
        "stage": stage,
        "percent": percent,
        "failed": job.failed,
        "running": super::super::pool_busy(pool) || job.unattended(),
        "prepared": job.prepared,
        "canCancel": job.check_cancel(layout).is_ok(),
        "incomplete": Job::lost(layout, set).next().is_some(),
    })
}

/// The connected disks that the set of this change doesn't use now, and
/// whether they stopped working.
pub(in super::super) fn unused(pool: &str, job: &Job) -> std::collections::BTreeMap<String, bool> {
    session::unused_members(pool, &job.before)
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::storage::smart_pools::{
        self as sp,
        policy::{LayoutPolicy, MediaFilter},
        records::Folder,
    };
    pub(in super::super) fn fixture(units: usize) -> Layout {
        let members: Vec<_> = (1..=4).map(sp::tests::member).collect();
        let fs_uuid = "20000000-0000-0000-0000-000000000001".to_string();
        let set = ParitySet {
            home_id: "1".repeat(32),
            md_uuid: "md".into(),
            fs_uuid: fs_uuid.clone(),
            data_offset_sectors: 4096,
            chunk_bytes: RAID5_CHUNK_BYTES,
            member_bytes: 512 << 20,
            state: ParitySetState::Ready,
            policy: LayoutPolicy {
                recipe: Recipe::Parity { p: 1 },
                scope: DiskScope::Exact {
                    members: members[..3]
                        .iter()
                        .map(|m| m.records_guid.clone())
                        .collect(),
                },
                media: MediaFilter::Any,
                cache: None,
            },
            members: members[..3]
                .iter()
                .enumerate()
                .map(|(i, m)| ParityMember {
                    absent: Default::default(),
                    member_guid: m.records_guid.clone(),
                    lv_uuid: format!("lv-{i}"),
                    dm_uuid: format!("dm-{i}"),
                    provided_data_sectors: 123456,
                    sector_size: 4096,
                    tag_size: 4,
                    journal_size: DEFAULT_JOURNAL_BYTES,
                    verified: true,
                })
                .collect(),
            extra_tiers: vec![],
            ready: None,
            marks: None,
        };
        let mut layout = Layout {
            local: Default::default(),
            writers_active: None,
            active_writer_homes: Default::default(),
            name: "pool".into(),
            members,
            retired: vec![],
            areas: vec![],
            parity_sets: vec![set],
            fast_mirrors: vec![],
            cache_attachments: vec![],
            folders: vec![],
        };
        let count = units - sp::policy::physical_units(&layout);
        layout.folders = (1..=count as u64)
            .map(|i| Folder {
                id: format!("{i:032x}"),
                name: format!("folder{i}"),
                area: fs_uuid.clone(),
                subvolume_id: 256 + i,
                subvolume_uuid: format!("30000000-0000-0000-0000-{i:012x}"),
                retained_until: Some(100),
                retained_from: None,
                previous_versions: None,
                snapshots: vec![],
                grants: vec![],
            })
            .collect();
        assert_eq!(sp::policy::physical_units(&layout), units);
        layout
    }
    fn request(layout: &Layout, action: &str) -> Value {
        serde_json::json!({"action":action,"homeId":layout.parity_sets[0].home_id,"addMember":layout.members[3].records_guid})
    }

    #[test]
    fn only_a_disk_dedicated_to_dual_parity_can_wait_for_return() {
        let mut layout = fixture(8);
        let id = layout.members[0].records_guid.clone();
        layout.local.missing.insert(id.clone());
        assert_eq!(sp::absence::dual_only(&layout), None);
        layout.parity_sets[0].policy.recipe = Recipe::Parity { p: 2 };
        assert_eq!(sp::absence::dual_only(&layout), Some(id.as_str()));
        layout
            .local
            .missing
            .insert(layout.members[1].records_guid.clone());
        assert_eq!(sp::absence::dual_only(&layout), None);
        layout.local.missing.remove(&layout.members[1].records_guid);
        layout.parity_sets.push(fixture(8).parity_sets.remove(0));
        assert_eq!(sp::absence::dual_only(&layout), None);
    }

    #[test]
    fn a_parity_check_waits_only_for_its_own_disks() {
        let mut layout = fixture(8);
        let id = layout.parity_sets[0].home_id.clone();
        layout
            .local
            .missing
            .insert(layout.members[3].records_guid.clone());
        assert!(sp::pool_check::checkable_set(&layout, &id).is_ok());
        layout.parity_sets[0].members[0].absent.0 = true;
        assert!(sp::pool_check::checkable_set(&layout, &id).is_err());
    }

    #[test]
    fn a_lost_disk_closes_a_home_only_if_saving_is_not_safe_without_it() {
        let mut l = fixture(8);
        let home = l.parity_sets[0].fs_uuid.clone();
        let lost: Vec<_> = l.members.clone();
        l.retired.push(lost[3].clone());
        assert!(!l.home_degraded(&home));

        // Until the loss is on record, nobody saves.
        l.local.missing.insert(lost[0].records_guid.clone());
        assert!(l.home_closed(&home));
        l.local.missing.clear();
        l.retired.push(lost[0].clone());
        assert!(l.home_degraded(&home) && l.home_exposed(&home));
        assert!(!l.home_closed(&home));

        // Two parities have no log that repairs an interrupted write.
        l.parity_sets[0].policy.recipe = Recipe::Parity { p: 2 };
        assert!(l.home_closed(&home) && !l.home_exposed(&home));

        l.parity_sets[0].policy.recipe = Recipe::Parity { p: 1 };
        l.retired.push(lost[1].clone());
        assert!(l.home_closed(&home));
    }

    #[test]
    fn a_repair_leaves_out_only_a_folder_that_lost_too_many_disks() {
        use super::super::rebuild;
        let mut l = fixture(8);
        let id = |n| sp::tests::member(n).records_guid;
        let set = |home: &str, disks: [usize; 3]| {
            let mut set = fixture(8).parity_sets.remove(0);
            set.home_id = home.into();
            set.fs_uuid = home.into();
            for (m, n) in set.members.iter_mut().zip(disks) {
                m.member_guid = id(n);
            }
            set
        };
        l.members = (1..=6).map(sp::tests::member).collect();
        l.parity_sets = vec![set("lost", [1, 2, 3]), set("other", [1, 4, 5])];
        l.retired = l.members.drain(..1).collect();
        assert_eq!(rebuild::affected(&l, &id(1)).len(), 2);
        l.retired.push(l.members.remove(0));

        let homes: Vec<_> = rebuild::affected(&l, &id(1))
            .iter()
            .map(|s| &*s.home_id)
            .collect();
        assert_eq!(homes, ["other"]);
        assert!(rebuild::refusal(&l, &id(1)).is_none());
        assert!(rebuild::affected(&l, &id(2)).is_empty());
        let mut request =
            serde_json::json!({"member":id(1),"target":id(6),"confirm":l.retired[0].disk.serial});
        assert!(sp::topology::plan(&l, &request, "smart-pool-disk-replace").is_ok());
        // The last part of the lost folder never leaves the pool.
        request["member"] = id(3).into();
        request["confirm"] = l.members[0].disk.serial.clone().into();
        let refused = sp::topology::plan(&l, &request, "smart-pool-disk-remove").unwrap_err();
        assert!(refused.1.contains("Parity folder"));
    }

    #[test]
    fn growth_preserves_recovery_reserve_before_intent_or_allocation() {
        let temp = tempfile::tempdir().unwrap();
        let mut s = Store::fixture(temp.path(), true).unwrap();
        let pool = s.new_pool().unwrap();
        let fits = fixture(495);
        let full = fixture(496);
        full.validate(s.installation()).unwrap();
        let admission =
            || sp::writers::cohort::check_no_blocking_intent_jobs(&s, &pool, "").unwrap();
        admission();
        sp::linux::fixture::without_commands(|| {
            for action in ["grow", "dual"] {
                project(&fits, &request(&fits, action), String::new()).unwrap();
                let err =
                    plan(&s, &pool, &full, &request(&full, action), String::new()).unwrap_err();
                assert!(err.1.contains("497"), "{err:?}");
                assert!(!s.journal.exists(&path(&pool)).unwrap());
                assert!(!s.has_active_job(&pool).unwrap());
                admission();
            }
        });
    }

    #[test]
    fn old_jobs_keep_their_encoding_and_swap_extensions_survive_replay() {
        let layout = fixture(495);
        let job = project(&layout, &request(&layout, "grow"), String::new()).unwrap();
        let mut raw = serde_json::to_string(&job).unwrap();
        assert!(!raw.contains(r#""swap""#));
        raw.pop();
        raw.push_str(r#","swap":{"version":1,"base":{"pool":"p","installation":"i","generation":1,"writer_epoch":1,"grant_epoch":1,"txid":"t","parent":null,"digest":"d","min_reader":4,"min_writer":4},"devices":[2,0,1],"future":{"flag":true}}}"#);
        let replay: Job = sp::records::decode(raw.as_bytes()).unwrap();
        assert_eq!(serde_json::to_string(&replay).unwrap(), raw);
    }

    #[test]
    fn cancellation_survives_restart_and_stops_at_prepare() {
        let temp = tempfile::tempdir().unwrap();
        let mut s = Store::fixture(temp.path(), true).unwrap();
        let pool = s.new_pool().unwrap();
        let mut layout = fixture(495);
        let job = project(&layout, &request(&layout, "grow"), String::new()).unwrap();
        assert!(
            serde_json::to_value(&job)
                .unwrap()
                .get("cancelling")
                .is_none()
        );
        job.save(&s.journal, &pool).unwrap();
        let mut job = pending_job(&s.journal, &pool).unwrap().unwrap();
        job.request_cancel(&s, &pool, &layout).unwrap();
        assert!(pending_job(&s.journal, &pool).unwrap().unwrap().cancelling);
        job.prepared = true;
        assert!(job.check_cancel(&layout).is_err());
        job.prepared = false;
        layout.parity_sets[0].md_uuid = "other".into();
        assert!(job.check_cancel(&layout).is_err());
    }
    #[test]
    fn an_interrupted_change_waits_for_the_owner_until_md_has_begun() {
        let layout = fixture(495);
        let before = &layout.parity_sets[0];
        let mut job = project(&layout, &request(&layout, "grow"), String::new()).unwrap();
        let ask = |job: &Job| status("0", &layout, job);
        assert!(!job.unattended() && !job.holds(before));
        assert_eq!(ask(&job)["canCancel"], true);
        job.stopped = true;
        assert!(job.unattended());
        job.stopped = false;
        job.prepared = true;
        assert!(job.unattended() && job.holds(before));
        assert_eq!(ask(&job)["canCancel"], false);
        job.failed = true;
        assert!(!job.unattended() && job.holds(before));
        assert!(job.closes(&before.fs_uuid) && !job.closes("other"));
    }

    #[test]
    fn shrink_capacity_uses_kib_per_data_member() {
        assert_eq!(capacity_bytes(513664, 2).unwrap(), 1_051_983_872);
        assert!(capacity_bytes(u64::MAX, 3).is_err());
        assert!(capacity_bytes(0, 2).is_err());
    }

    #[test]
    fn projection_includes_incoming_proof_bytes() {
        let mut layout = fixture(495);
        // Pad the encoded layout up to the byte limit independently of slot count.
        let bytes = sp::records::encode(&layout).unwrap().len();
        layout
            .name
            .push_str(&"x".repeat(sp::policy::MAX_PROJECTED_RECORD_BYTES - bytes));
        sp::policy::check_record_budget(&layout, true).unwrap();
        let err = project(&layout, &request(&layout, "dual"), String::new()).unwrap_err();
        assert!(err.1.contains("serialized size"), "{err:?}");
    }

    #[test]
    fn width_and_slot_limits() {
        for (dual, min) in [(false, 3), (true, 4)] {
            assert!(validate_change(&Change::Shrink, min, dual, Some(min - 1)).is_err());
            assert!(validate_change(&Change::Shrink, min + 1, dual, Some(min)).is_ok());
            assert!(validate_change(&Change::Shrink, min + 1, dual, Some(0)).is_err());
            assert!(validate_change(&Change::Grow, 6, dual, None).is_err());
            assert!(validate_change(&Change::Replace, min, dual, None).is_err());
            assert!(validate_change(&Change::Replace, min, dual, Some(1)).is_ok());
            assert_eq!(
                validate_change(&Change::Dual, min, dual, None).is_ok(),
                !dual
            );
        }
    }
}
