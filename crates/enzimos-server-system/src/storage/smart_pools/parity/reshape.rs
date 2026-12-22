//! Offline parity changes. Only the pinned intent mount may hold the reshape backup.
//! Neither command success nor a completed reshape is a write permit.
use super::super::{
    Layout, RecordDisk, Store, guard,
    journal::Journal,
    policy::{DiskScope, Recipe},
};
use super::*;
use serde_json::Value;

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
    digest: String,
}

fn path(pool: &str) -> String {
    format!("pools/{pool}/parity-reshape-job")
}

pub(in super::super) fn pending_job(j: &Journal, pool: &str) -> Result<Option<Job>> {
    let key = path(pool);
    if j.exists(&key)? {
        j.single(&key)
    } else {
        Ok(None)
    }
}

impl Job {
    pub(in super::super) fn reservation(&self, set: &ParitySet) -> usize {
        if self.before.home_id == set.home_id {
            self.before.members.len() + usize::from(self.incoming.is_some())
        } else {
            set.members.len()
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
                && layout.writers_active.is_none()
                && layout.active_writer_homes.is_empty()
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

    fn save(&self, j: &Journal, pool: &str) -> Result<()> {
        j.replace(&path(pool), &Some(self))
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
        let free = lvm(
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
        digest,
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
pub(super) fn sys(md: &str, key: &str) -> Result<String> {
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

fn open_member(pool: &str, layout: &Layout, set: &ParitySet, m: &ParityMember) -> Result<()> {
    let disk = layout
        .members
        .iter()
        .find(|d| d.records_guid == m.member_guid)
        .ok_or_else(|| invalid("missing parity disk"))?;
    let lv = parity_lv_path(pool, disk, &set.home_id);
    require(
        lvm("lvs", &["--noheadings", "-o", "lv_uuid", &lv])?.trim() == m.lv_uuid,
        "parity volume identity changed",
    )?;
    let name = dm_name(pool, &m.member_guid, &set.home_id);
    if !guard::verify_dm_identity(&name, Some(&m.dm_uuid), Some(&lv))? {
        command(
            "integritysetup",
            &["open", "--buffer-sectors", "128", &lv, &name],
        )?;
        require(
            guard::verify_dm_identity(&name, Some(&m.dm_uuid), Some(&lv))?,
            "missing integrity mapping",
        )?;
    }
    super::super::ssd_tier::verify_dm_integrity_zero_mismatches(&name)
}

fn wait(md: &str) -> Result<()> {
    let mut previous = String::new();
    let mut updated = Instant::now();
    loop {
        let action = sys(md, "sync_action")?;
        // The level can change before the kernel starts rebuilding Q.
        // During that gap sync_action is idle but the array is degraded.
        if action == "idle" && sys(md, "reshape_position")? == "none" && sys(md, "degraded")? == "0"
        {
            return Ok(());
        }
        require(
            matches!(action.as_str(), "reshape" | "resync" | "recover" | "idle"),
            "unexpected sync action during reshape",
        )?;
        let progress = sys(md, "sync_completed")?;
        if progress != previous {
            previous = progress;
            updated = Instant::now();
        }
        require(
            updated.elapsed() < SCRUB_STALL_TIMEOUT,
            "reshape stalled. Retaining job and backup",
        )?;
        std::thread::sleep(Duration::from_millis(250));
    }
}

fn resize_fs(pool: &str, set: &ParitySet, size: &str) -> Result<()> {
    let md = md_device_path(pool, &set.home_id);
    let dir = mount_path(pool, &set.home_id);
    require(
        command("blkid", &["-s", "UUID", "-o", "value", &md])?.trim() == set.fs_uuid,
        "unexpected filesystem on parity array",
    )?;
    mount_root(&md, &dir, "rw")?;
    let result = check_source(pool, set, None)
        .and_then(|()| command("btrfs", &["filesystem", "resize", size, &dir]));
    guard::verified_unmount_opt(&dir, Some(&set.fs_uuid), Some(&md))?;
    result.map(|_| ())
}

struct Array<'a> {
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
    fn assemble(&self, devices: &[String], remove_empty_bbl: bool) -> Result<()> {
        let uuid = format!("--uuid={}", self.target.md_uuid);
        let mut args = vec!["--assemble", &self.md, &uuid];
        if remove_empty_bbl {
            args.push("--update=no-bbl");
        } else if Path::new(&self.backup).try_exists().map_err(unavailable)? {
            args.extend(["--backup-file", &self.backup]);
        }
        args.extend(devices.iter().map(String::as_str));
        command("mdadm", &args)?;
        self.detail()?;
        Ok(())
    }
    fn reopen(&self, layout: &Layout) -> Result<()> {
        let before = &self.job.before;
        let mut devices = vec![];
        for pm in before.members.iter().chain(self.job.added.iter()) {
            open_member(self.pool, layout, before, pm)?;
            let dev = mapper(self.pool, before, pm);
            // Only a freshly zero-proven incoming member can lack a superblock.
            // A failed examine on a nonempty header must never become --add.
            if Some(pm) == self.job.added.as_ref() {
                let mut header = [0u8; 4096];
                std::fs::File::open(&dev)
                    .and_then(|f| f.read_exact_at(&mut header, 4096))
                    .map_err(unavailable)?;
                if header.iter().all(|b| *b == 0) {
                    continue;
                }
            }
            let header = command("mdadm", &["--examine", &dev])?;
            require(
                field(&header, "Array UUID")? == before.md_uuid,
                "unexpected component array UUID",
            )?;
            devices.push(dev);
        }
        if !Path::new(&self.md).try_exists().map_err(unavailable)? {
            self.assemble(&devices, false)?;
        }
        self.detail()?;
        wait(&self.md)
    }
    fn reshape(&self) -> Result<()> {
        let md = &self.md;
        let before = &self.job.before;
        let width = self.target.members.len();
        let current = sys(md, "raid_disks")?.parse::<usize>().map_err(invalid)?;
        let replacing = self.job.change == Change::Replace;
        require(
            current == width || current == before.members.len(),
            "unexpected intermediate array width",
        )?;
        if current != width || replacing {
            require(
                sys(md, "degraded")? == "0",
                "cannot change degraded parity home",
            )?;
            if !replacing {
                match sys(md, "consistency_policy")?.as_str() {
                    "ppl" => {
                        command("mdadm", &["--grow", md, "--consistency-policy=resync"])?;
                    }
                    "bitmap" => {
                        command("mdadm", &["--grow", md, "--bitmap=none"])?;
                    }
                    "resync" => (),
                    _ => return Err(invalid("unexpected reshape policy")),
                }
            }
            if let Some(new) = &self.job.added {
                let dev = mapper(self.pool, before, new);
                if self.contains(&new.member_guid)?.is_none() {
                    command("mdadm", &["--manage", md, "--add", &dev])?;
                }
                if replacing && self.contains(&new.member_guid)? == Some(None) {
                    let old = self.outgoing()?;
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
                    // Build Q on the final device. A normalizing RAID6 conversion
                    // would rewrite every existing stripe and require a rolling
                    // critical-section backup even though data width is unchanged.
                    args.push("--layout=preserve");
                }
                command("mdadm", &args)?;
            }
            wait(md)?;
        }
        require(
            sys(md, "raid_disks")? == width.to_string() && sys(md, "degraded")? == "0",
            "incomplete parity reshape",
        )?;
        for (slot, m) in self.target.members.iter().enumerate() {
            require(
                self.contains(&m.member_guid)? == Some(Some(slot)),
                "target member is not in the expected slot",
            )?;
        }
        if self.job.outgoing.is_some() {
            let old = self.outgoing()?;
            if let Some(slot) = self.contains(&old.member_guid)? {
                require(slot.is_none(), "outgoing disk is still active")?;
                command(
                    "mdadm",
                    &["--manage", md, "--remove", &mapper(self.pool, before, old)],
                )?;
            }
        }
        if self.job.change == Change::Shrink && sys(md, "consistency_policy")? == "resync" {
            command("mdadm", &["--grow", md, "--array-size=max"])?;
        }
        if sys(md, "consistency_policy")? == "resync" {
            // New spares can reserve a bad-block log at sector 16, leaving no
            // room for PPL. Require an empty feature map before clearing this reservation.
            let devices: Vec<_> = self
                .target
                .members
                .iter()
                .map(|m| mapper(self.pool, &self.target, m))
                .collect();
            for d in &devices {
                let header = command("mdadm", &["--examine", d])?;
                require(
                    field(&header, "Feature Map")? == "0x0",
                    "unexpected superblock features or active bad-block log prevent policy restoration",
                )?;
            }
            guard::verified_md_stop(md, Some(&before.md_uuid), &self.allowed)?;
            self.assemble(&devices, true)?;
            if dual(&self.target) {
                command("mdadm", &["--grow", md, "--bitmap=internal"])?;
            } else {
                command("mdadm", &["--grow", md, "--consistency-policy=ppl"])?;
            }
            // Reopen from disk to verify durable policy on all members.
            guard::verified_md_stop(md, Some(&before.md_uuid), &self.allowed)?;
            self.assemble(&devices, false)?;
        }
        wait(md)?;
        healthy(self.pool, &self.target, true, false)?;
        if matches!(self.job.change, Change::Grow | Change::Shrink) {
            resize_fs(self.pool, &self.target, "max")?;
        }
        Ok(())
    }
    fn outgoing(&self) -> Result<&ParityMember> {
        self.job
            .before
            .members
            .iter()
            .find(|m| Some(&m.member_guid) == self.job.outgoing.as_ref())
            .ok_or_else(|| invalid("missing outgoing disk"))
    }
}

pub(super) fn reserve(s: &mut Store, pool: &str, set: &ParitySet, count: usize) -> Result<()> {
    let key = format!("{pool}:{}:steady", set.home_id);
    let mut ledger = s.admission_ledger()?;
    let mut entry = ledger
        .mappings
        .remove(&key)
        .ok_or_else(|| invalid("missing parity reservation"))?;
    entry.count = count;
    let mut trial = ledger.clone();
    for (k, v) in super::super::ledger::reconcile_host_rescue_ledger()? {
        trial.mappings.entry(k).or_insert(v);
    }
    trial.admit_slices(key.clone(), entry.clone())?;
    ledger.admit_slices(key, entry)?;
    s.save_admission_ledger(&ledger)
}

// Before the first zero-proof checkpoint only the exact disk and job tag
// identify this slice. Bind cleanup to the recorded UUIDs once available.
pub(super) fn remove_incoming_slice(
    pool: &str,
    layout: &Layout,
    disk: &Member,
    set: &ParitySet,
    added: Option<&ParityMember>,
    progress: Option<&ZeroProofProgress>,
) -> Result<()> {
    let ids = BTreeSet::from([disk.records_guid.clone()]);
    let lv = parity_lv_name(&set.home_id);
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
    let name = dm_name(pool, &disk.records_guid, &set.home_id);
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
    let plan = guard::validate_lv_removal_batch(
        pool,
        &layout.members,
        &ids,
        &lv,
        Some(&format!("enz_pc_{}", set.home_id)),
        &known,
        &rows,
        Some(layout),
        None,
    )?;
    guard::verified_dm_close(
        &name,
        binding.map(|(_, dm)| dm.as_str()),
        Some(&parity_lv_path(pool, disk, &set.home_id)),
    )?;
    guard::execute_validated_lv_removals(&layout.members, &plan)?;
    require(
        guard::inventory_job_lvs(pool, &layout.members, &ids, &lv, None, &known)?.is_empty(),
        "incoming volume still present",
    )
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
    let member = layout
        .members
        .iter()
        .find(|m| &m.records_guid == guid)
        .ok_or_else(|| invalid("missing outgoing disk"))?;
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

fn verify(journal: &Journal, pool: &str, set: &ParitySet, members: &[Member]) -> Result<()> {
    let generation = session::begin(journal, pool, set)?;
    assemble_readonly(pool, set, members)?;
    let dir = mount_path(pool, &set.home_id);
    check_source(pool, set, None)?;
    verify_scrub_completion(&session::check(pool, set, None)?)?;
    command("btrfs", &["scrub", "start", "-B", "-r", &dir])?;
    require(
        super::super::linux::clean_scrub(&command("btrfs", &["scrub", "status", &dir])?),
        "filesystem scrub failed after reshape",
    )?;
    session::finish(journal, pool, set, generation, None, || restore(pool, set))
}

struct Work {
    index: usize,
    replay: bool,
    committed: bool,
}

fn begin(s: &mut Store, pool: &str, layout: &Layout, job: &Job) -> Result<Work> {
    let before = job.before.clone();
    let index = layout
        .parity_sets
        .iter()
        .position(|p| p.home_id == before.home_id)
        .ok_or_else(|| invalid("missing parity home"))?;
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
    reserve(s, pool, &before, count)?;
    job.save(&s.journal, pool)?;
    session::fence(&s.journal, pool, &layout.parity_sets[index])?;
    Ok(Work {
        index,
        replay,
        committed,
    })
}

fn offline(
    journal: &Journal,
    installation: &str,
    pool: &str,
    layout: &Layout,
    job: &mut Job,
    work: &Work,
) -> Result<Layout> {
    let Work {
        index,
        replay,
        committed,
    } = *work;
    let before = job.before.clone();
    let mut next = layout.clone();
    let md = md_device_path(pool, &before.home_id);
    let dir = mount_path(pool, &before.home_id);
    guard::verified_unmount_opt(&dir, Some(&before.fs_uuid), Some(&md))?;
    if !committed {
        if let Some(guid) = job.incoming.clone()
            && job.added.is_none()
        {
            let disk = layout
                .members
                .iter()
                .find(|m| m.records_guid == guid)
                .ok_or_else(|| invalid("missing incoming disk"))?;
            if replay && job.progress.is_none() && !job.prepared {
                remove_incoming_slice(
                    pool,
                    layout,
                    disk,
                    &before,
                    job.added.as_ref(),
                    job.progress.as_ref(),
                )?;
            }
            let pm = provision_and_prove_member(
                pool,
                disk,
                &before.home_id,
                before.member_bytes,
                before.members[0].journal_size,
                job.progress.clone(),
                |progress| {
                    job.progress = Some(progress.clone());
                    job.save(journal, pool)
                },
            )?;
            job.added = Some(pm);
            job.save(journal, pool)?;
        }
        let target = job.target()?;
        next.parity_sets[index] = target.clone();
        next.validate(installation)?;
        super::super::policy::check_record_budget(&next, true)?;
        let allowed = before
            .members
            .iter()
            .chain(job.added.iter())
            .map(|m| dm_name(pool, &m.member_guid, &before.home_id))
            .collect();
        let backup = journal.reshape_backup(pool, &before.home_id, &before.fs_uuid)?;
        let array = Array {
            pool,
            md,
            backup,
            allowed,
            job,
            target,
        };
        array.reopen(layout)?;
        if !job.prepared {
            healthy(pool, &before, true, false)?;
            if job.change == Change::Shrink {
                let bytes = shrink_bytes(&array.md, &before)?;
                if let Err(e) = resize_fs(pool, &before, &bytes.to_string()) {
                    verify(journal, pool, &before, &layout.members)?;
                    journal.replace(&path(pool), &None::<Job>)?;
                    return Err(invalid(format!(
                        "Btrfs could not fit the smaller home. Array unchanged. {e}"
                    )));
                }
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

fn commit(s: &mut Store, pool: &str, layout: &Layout, job: &Job, work: &Work) -> Result<()> {
    let index = work.index;
    s.check_loss(pool)?;
    if !work.committed {
        let disks = layout
            .members
            .iter()
            .cloned()
            .map(RecordDisk::open)
            .collect::<Result<Vec<_>>>()?;
        let h = s.history(pool)?;
        s.commit(
            pool,
            h.tip(),
            enzimos_server_protocol::SmartOperation::SmartPoolAreaCreate,
            &job.digest,
            layout,
            &disks,
        )?;
    }
    let set = &layout.parity_sets[index];
    reclaim(pool, layout, job)?;
    reserve(s, pool, set, set.members.len())?;
    Ok(())
}
fn clear(s: &Store, pool: &str, set: &ParitySet) -> Result<()> {
    s.journal
        .consume(&format!("pools/{pool}/reshape-{}.backup", set.home_id))?;
    s.journal.replace(&path(pool), &None::<Job>)?;
    super::super::store::set_cached_pool_pending_job(pool, s.has_active_job(pool)?);
    Ok(())
}

fn rollback(s: &mut Store, pool: &str, layout: &Layout, job: &Job) -> Result<()> {
    job.check_cancel(layout)?;
    let set = &job.before;
    s.check_parity_admitted(pool, &set.home_id)?;
    session::fence(&s.journal, pool, set)?;
    let backup = s.journal.reshape_backup(pool, &set.home_id, &set.fs_uuid)?;
    require(
        !Path::new(&backup).try_exists().map_err(unavailable)?,
        "reshape backup prevents cancellation",
    )?;
    for m in &set.members {
        open_member(pool, layout, set, m)?;
    }
    assemble_readonly(pool, set, &layout.members)?;
    check_source(pool, set, None)?;
    healthy(pool, set, true, false)?;
    // The entire original array is accounted for. Only the unused incoming
    // slice can be removed, and the cancellation remains durable throughout.
    if let Some(guid) = &job.incoming {
        let disk = layout
            .members
            .iter()
            .find(|d| &d.records_guid == guid)
            .ok_or_else(|| invalid("missing incoming disk"))?;
        remove_incoming_slice(
            pool,
            layout,
            disk,
            set,
            job.added.as_ref(),
            job.progress.as_ref(),
        )?;
    }
    if job.change == Change::Shrink {
        // A crash can land after Btrfs relocation but before the md prepare
        // barrier. Return the filesystem to the original array capacity.
        let dir = mount_path(pool, &set.home_id);
        let md = md_device_path(pool, &set.home_id);
        guard::verified_unmount_opt(&dir, Some(&set.fs_uuid), Some(&md))?;
        resize_fs(pool, set, "max")?;
    }
    reserve(s, pool, set, set.members.len())?;
    verify(&s.journal, pool, set, &layout.members)?;
    s.check_loss(pool)?;
    clear(s, pool, set)
}

// During startup activation already owns the store. A foreground change keeps
// the pool lease but drops the global lock for zeroing, reshape and scrubbing.
pub(in super::super) fn run(
    s: &mut Store,
    pool: &str,
    layout: &mut Layout,
    mut job: Job,
) -> Result<()> {
    // Older versions could enroll an over-budget job before checking the
    // actual member proof. Recover it without attempting allocation again.
    if job.cancelling || (!job.prepared && job.check_budget(layout).is_err()) {
        job.request_cancel(s, pool, layout)?;
        return rollback(s, pool, layout, &job);
    }
    let work = begin(s, pool, layout, &job)?;
    let next = offline(&s.journal, s.installation(), pool, layout, &mut job, &work)?;
    commit(s, pool, &next, &job, &work)?;
    *layout = next;
    let set = &layout.parity_sets[work.index];
    verify(&s.journal, pool, set, &layout.members)?;
    clear(s, pool, set)
}

pub(in super::super) fn start(
    mut s: Store,
    mount: super::super::journal::IntentMount,
    pool: &str,
    layout: &Layout,
    mut job: Job,
) -> Result<Store> {
    let work = begin(&mut s, pool, layout, &job)?;
    let head = s.history(pool)?.tip().cloned();
    let installation = s.installation().to_owned();
    let journal = Journal::pin(mount.clone(), false)?;
    drop(s);
    let next = offline(&journal, &installation, pool, layout, &mut job, &work)?;
    let mut s = Store::open_wait(mount.clone(), Duration::from_secs(5))?;
    require(
        s.history(pool)?.tip() == head.as_ref() && s.installation() == installation,
        "pool changed during reshape",
    )?;
    commit(&mut s, pool, &next, &job, &work)?;
    let decided = s.history(pool)?.tip().cloned();
    drop(s);
    let set = &next.parity_sets[work.index];
    verify(&journal, pool, set, &next.members)?;
    let s = Store::open_wait(mount, Duration::from_secs(5))?;
    require(
        s.history(pool)?.tip() == decided.as_ref(),
        "pool changed during verification",
    )?;
    s.check_loss(pool)?;
    clear(&s, pool, set)?;
    Ok(s)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::smart_pools::{
        self as sp,
        policy::{LayoutPolicy, MediaFilter},
        records::Folder,
    };
    fn fixture(units: usize) -> Layout {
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
        };
        let mut layout = Layout {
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
    fn shrink_capacity_uses_kib_per_data_member() {
        assert_eq!(capacity_bytes(513664, 2).unwrap(), 1_051_983_872);
        assert!(capacity_bytes(u64::MAX, 3).is_err());
        assert!(capacity_bytes(0, 2).is_err());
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
