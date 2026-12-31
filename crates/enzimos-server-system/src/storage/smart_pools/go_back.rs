//! Takes the old disk of a replacement back after the new disk was lost. btrfs
//! records the switch even if every write to the new disk failed. No folder is
//! open from before the copy until the pool records the new disk, so until then
//! the old disk holds every saved file.
use super::activation::{self, VerifiedArea, lv_path};
use super::jobs::{Job, Step};
use super::journal::Journal;
use super::linux::{command, lvm_on, member, mounted};
use super::records::Device;
use super::writers::recent::{ErrorCounts, errors_of};
use super::{Area, Result, Store, damage, invalid, nonce, overlay, provision, require, topology};
use enzimos_server_protocol::SmartOperation;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// An area right before its copy started, with its folders closed.
#[derive(Clone, Serialize, Deserialize)]
struct Before {
    generation: u64,
    errors: ErrorCounts,
}

#[derive(Default, Serialize, Deserialize)]
struct Started {
    job: String,
    areas: BTreeMap<String, Before>,
}

fn started_path(pool: &str) -> String {
    format!("pools/{pool}/replace-started")
}

fn started(j: &Journal, job: &Job) -> Result<Started> {
    let path = started_path(&job.pool);
    if j.exists(&path)? {
        let found: Started = j.single(&path)?;
        if found.job == job.id {
            return Ok(found);
        }
    }
    Ok(Started {
        job: job.id.clone(),
        ..Default::default()
    })
}

/// Records what the old disk holds. Without this record it is not taken back
/// once the copy has started.
pub(super) fn note_start(j: &Journal, job: &Job, a: &Area, root: &str) -> Result<()> {
    let mut all = started(j, job)?;
    let forgotten = all.areas.remove(&a.fs_uuid).is_some();
    command("btrfs", &["filesystem", "sync", root])?;
    let supers = supers(job, a)?;
    let newest = supers.values().map(|s| s.generation).max();
    if let Some(generation) = newest
        && supers
            .values()
            .all(|s| s.whole && s.generation == generation)
    {
        let errors = errors_of(root)?;
        all.areas
            .insert(a.fs_uuid.clone(), Before { generation, errors });
    } else if !forgotten {
        return Ok(());
    }
    j.replace(&started_path(&job.pool), &all)
}

struct Super {
    /// It carries the btrfs signature.
    whole: bool,
    generation: u64,
}

pub(super) fn field(text: &str, key: &str) -> Result<u64> {
    text.lines()
        .find_map(|line| line.strip_prefix(key)?.trim().parse().ok())
        .ok_or_else(|| invalid(format!("missing {key}")))
}

pub(super) fn evidence_legs<'a>(job: &'a Job, a: &'a Area) -> impl Iterator<Item = &'a String> {
    a.legs
        .iter()
        .filter(|id| !job.layout.retired.iter().any(|m| m.records_guid == **id))
}

fn supers(job: &Job, a: &Area) -> Result<BTreeMap<String, Super>> {
    evidence_legs(job, a)
        .map(|id| {
            let lv = lv_path(&job.pool, member(job, id)?, &a.fs_uuid);
            let recorded = a
                .devices
                .get(id)
                .ok_or_else(|| invalid("missing leg binding"))?;
            let whole = topology::signature(&lv, &a.fs_uuid)?;
            if let Some(found) = &whole {
                require(
                    found.devid == recorded.devid && found.uuid == recorded.uuid,
                    "unexpected filesystem leg",
                )?;
            } else {
                require(
                    topology::lacks_only_signature(&lv, &a.fs_uuid, recorded)?,
                    "damaged superblock",
                )?;
            }
            let text = command("btrfs", &["inspect-internal", "dump-super", "--force", &lv])?;
            Ok((
                id.clone(),
                Super {
                    whole: whole.is_some(),
                    generation: field(&text, "generation\t")?,
                },
            ))
        })
        .collect()
}

/// Whether btrfs recorded that a copy ended on this leg. The entry of an
/// earlier replacement stays, so it only counts once this copy has started.
fn finished(lv: &str) -> Result<bool> {
    let text = command(
        "btrfs",
        &["inspect-internal", "dump-tree", "--noscan", "-t", "dev", lv],
    )?;
    copy_ended(&text)
}

/// The state of the last disk replacement in a device tree.
pub(in crate::storage) fn replace_state(tree: &str) -> Option<&str> {
    let lines = tree.lines().skip_while(|l| !l.contains("DEV_REPLACE"));
    lines
        .skip(1)
        .take(4)
        .find_map(|l| l.trim().strip_prefix("state "))
        .and_then(|l| l.split_whitespace().next())
}

fn copy_ended(tree: &str) -> Result<bool> {
    match replace_state(tree) {
        Some("FINISHED") => Ok(true),
        Some("NEVER_STARTED" | "STARTED" | "SUSPENDED" | "CANCELED") => Ok(false),
        None if !tree.contains("DEV_REPLACE") => Ok(false),
        _ => Err(invalid("unknown replace state")),
    }
}

fn proven(source: &Super, newest: &Super, before: Option<&Before>, finished: bool) -> bool {
    let current = source.whole && source.generation + 1 >= newest.generation;
    match before {
        // After the switch only the final check writes, and only structure of
        // the file system. The other disks have that too, or it is all on the
        // old one.
        Some(before) => {
            source.generation >= before.generation && (current || finished || !source.whole)
        }
        None => current,
    }
}

fn check_area(job: &Job, a: &Area, source: &str, before: Option<&Before>) -> Result<()> {
    let supers = supers(job, a)?;
    let old = supers
        .get(source)
        .ok_or_else(|| invalid("missing source binding"))?;
    require(
        supers.iter().all(|(id, s)| id == source || s.whole),
        "another disk lost its signature",
    )?;
    let newest = supers
        .values()
        .max_by_key(|s| s.generation)
        .ok_or_else(|| invalid("empty area"))?;
    let mut ended = false;
    if before.is_some() {
        for id in supers.iter().filter(|(_, s)| s.whole).map(|(id, _)| id) {
            ended |= finished(&lv_path(&job.pool, member(job, id)?, &a.fs_uuid))?;
        }
    }
    require(
        proven(old, newest, before, ended),
        "the old disk can't be proven complete",
    )
}

fn moves(job: &Job) -> impl Iterator<Item = (&str, &str)> {
    job.steps.iter().filter_map(|step| match step {
        Step::Reconfigure { area, source, .. } => Some((area.as_str(), source.as_str())),
        _ => None,
    })
}

fn area<'a>(job: &'a Job, id: &str) -> Result<&'a Area> {
    let mut areas = job.layout.areas.iter();
    areas
        .find(|a| a.fs_uuid == id)
        .ok_or_else(|| invalid("area not recorded"))
}

/// Reads only. Fails unless every area can go on with the old disk.
pub(super) fn check(j: &Journal, job: &Job) -> Result<()> {
    let started = started(j, job)?;
    for (id, source) in moves(job) {
        let a = area(job, id)?;
        if job.degraded_repair() {
            // The original disk was already gone. The destination of this
            // repair was never published, so it cannot be a source of data.
            let v = activation::probe(&job.pool, &job.layout, a)?;
            require(
                v.status.readable && v.bindings == a.devices,
                "no verified surviving copy",
            )?;
        } else {
            check_area(job, a, source, started.areas.get(id))?;
        }
    }
    Ok(())
}

/// Opens every area with the old disk on scratch copies. The disks themselves
/// are not written.
pub(super) fn try_out(j: &Journal, job: &Job) -> Result<()> {
    check(j, job)?;
    for (id, source) in moves(job) {
        let a = area(job, id)?;
        let old = if job.degraded_repair() {
            None
        } else {
            let lv = lv_path(&job.pool, member(job, source)?, id);
            let old = overlay::snapshot(&lv)?;
            if topology::signature(&old.path(), id)?.is_none() {
                require(
                    topology::restore_signature(&old.path(), id, &a.devices[source])?,
                    "the old disk can't be opened",
                )?;
            }
            command("btrfs", &["device", "scan", "--forget", &lv])?;
            Some(old)
        };
        let dir = format!("/run/enzimos-server/go-back-{}", nonce()?);
        let paths = a
            .legs
            .iter()
            .filter(|leg| !job.layout.lost(leg))
            .map(|leg| {
                if let Some(old) = &old
                    && leg == source
                {
                    Ok(old.path())
                } else {
                    Ok(lv_path(&job.pool, member(job, leg)?, id))
                }
            })
            .collect::<Result<Vec<_>>>()?;
        std::fs::create_dir(&dir).map_err(super::unavailable)?;
        // Without the new disk, btrfs opens an unfinished replacement only so.
        let opened = overlay::mount(&paths, &dir, id, ",degraded").and_then(|()| {
            let mut folders = job.layout.folders.iter().filter(|f| f.area == id);
            let whole = folders.all(|f| std::fs::read_dir(format!("{dir}/f{}", f.id)).is_ok());
            super::guard::verified_unmount(&dir, id)?;
            require(whole, "a folder can't be opened from the old disk")
        });
        let _ = std::fs::remove_dir(&dir);
        drop(old);
        for leg in a.legs.iter().filter(|leg| !job.layout.lost(leg)) {
            let lv = lv_path(&job.pool, member(job, leg)?, id);
            command("blockdev", &["--setrw", &lv])?;
        }
        opened?;
    }
    Ok(())
}

/// Opens an area with the old disk for writing. Every step can be repeated
/// after a power cut.
pub(super) fn reopen(j: &Journal, job: &Job, id: &str, source: &str) -> Result<()> {
    let a = area(job, id)?;
    let root = super::linux::area_path(job, id)?;
    if mounted(&root, id, 5)? {
        command("umount", &[&root])?;
    }
    if job.layout.retired.iter().any(|m| m.records_guid == source) {
        let v = activation::probe(&job.pool, &job.layout, a)?;
        require(
            v.status.readable && v.bindings == a.devices,
            "survivors changed",
        )?;
        activation::mount_point(&root)?;
        topology::forget_replace(&v, &root)?;
        v.mount("ro,degraded,nodev,nosuid,noexec,subvolid=5", &root)?;
        require(
            topology::matching(job, a, &root)?,
            "surviving device map changed",
        )?;
        return damage::drop_copies(j, &job.pool, id);
    }
    let lv = lv_path(&job.pool, member(job, source)?, id);
    let recorded = &a.devices[source];
    if topology::signature(&lv, id)?.is_none() {
        super::pause("restore-signature");
        require(
            topology::restore_signature(&lv, id, recorded)?,
            "the old disk can't be opened",
        )?;
    }
    activation::mount_point(&root)?;
    let legs = activation::probe(&job.pool, &job.layout, a)?;
    require(legs.status.readable, "source not readable")?;
    open(&legs, &root)?;
    super::compact::forget_interrupted(&root, id)?;
    require(
        topology::matching(job, a, &root)?,
        "source membership differs",
    )?;
    damage::drop_copies(j, &job.pool, id)?;
    if let Some(before) = started(j, job)?.areas.get(id) {
        drop_errors(j, job, a, &lv, recorded, before, &root)?;
    }
    Ok(())
}

/// The state of an area that a check of the disks that are left found sound.
#[derive(Clone, PartialEq, Eq)]
struct Checked {
    paths: Vec<String>,
    generation: u64,
    written: u64,
}

static SOUND: Mutex<BTreeMap<(String, String), Checked>> = Mutex::new(BTreeMap::new());
static CHECKING: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());

/// The page and a second request see that this pool is being checked.
struct Checking(String);

impl Drop for Checking {
    fn drop(&mut self) {
        let mut all = CHECKING.lock().unwrap_or_else(|e| e.into_inner());
        all.remove(&self.0);
    }
}

pub(super) fn checking(pool: &str) -> bool {
    let all = CHECKING.lock().unwrap_or_else(|e| e.into_inner());
    all.contains(pool)
}

fn last_state(job: &Job, id: &str) -> Result<Checked> {
    let retired = |source: &str| job.layout.retired.iter().any(|m| m.records_guid == source);
    let back = job.goes_back();
    require(
        moves(job).any(|(area, source)| area == id && retired(source))
            || back.is_some_and(|(areas, source)| areas.contains(id) && retired(source)),
        "file system error while saving",
    )?;
    let a = area(job, id)?;
    require(
        !mounted(&super::linux::area_path(job, id)?, id, 5)?,
        "folder still open",
    )?;
    let v = activation::probe(&job.pool, &job.layout, a)?;
    require(
        v.status.readable && v.bindings == a.devices,
        "survivors changed",
    )?;
    let path = v.paths.first().ok_or_else(|| invalid("no survivor"))?;
    Ok(Checked {
        generation: topology::last_generation(path)?,
        written: sectors(&v.paths)?[1],
        paths: v.paths,
    })
}

/// The sectors read from and written to these volumes since they were opened.
fn sectors(paths: &[String]) -> Result<[u64; 2]> {
    let mut sum = [0; 2];
    for path in paths {
        let device = std::fs::canonicalize(path).map_err(super::unavailable)?;
        let name = device.file_name().ok_or_else(|| invalid("no volume"))?;
        let stat = std::path::Path::new("/sys/class/block")
            .join(name)
            .join("stat");
        let stat = std::fs::read_to_string(stat).map_err(super::unavailable)?;
        for (sum, field) in sum.iter_mut().zip([2, 6]) {
            let value = stat
                .split_whitespace()
                .nth(field)
                .and_then(|n| n.parse::<u64>().ok());
            *sum += value.ok_or_else(|| invalid("no volume statistics"))?;
        }
    }
    Ok(sum)
}

/// Reads all metadata of an area and changes nothing. A disk that doesn't
/// answer can keep the check from ending, even when it is killed.
fn read_through(paths: &[String]) -> Result<()> {
    let mut child = std::process::Command::new("btrfs")
        .args(["check", "--readonly", &paths[0]])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .spawn()
        .map_err(super::unavailable)?;
    // With millions of files it needs a good part of the memory.
    let _ = std::fs::write(format!("/proc/{}/oom_score_adj", child.id()), "1000");
    let mut last = (None, Instant::now());
    let failed = loop {
        match child.try_wait().map_err(super::unavailable)? {
            Some(status) if status.success() => return Ok(()),
            Some(status) => return Err(invalid(status)),
            None => {}
        }
        // It also works for long without reading.
        let stat = std::fs::read_to_string(format!("/proc/{}/stat", child.id())).ok();
        let used = stat.and_then(|s| {
            let fields = s.rsplit_once(')')?.1.split_whitespace().skip(11).take(2);
            Some(fields.collect::<Vec<_>>().join(" "))
        });
        let now = Some((sectors(paths).ok(), used));
        if last.0 != now {
            last = (now, Instant::now());
        } else if last.1.elapsed() > SILENT {
            break invalid("the disk doesn't answer");
        }
        if super::writers::cohort::stopping() {
            break super::unavailable("the server stops");
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    let _ = child.kill();
    std::thread::spawn(move || child.wait());
    Err(failed)
}

/// Whether the disks passed their check and haven't changed since.
fn known_sound(pool: &str, id: &str, now: &Checked) -> bool {
    let all = SOUND.lock().unwrap_or_else(|e| e.into_inner());
    all.get(&(pool.to_owned(), id.to_owned())) == Some(now)
}

impl Store {
    /// btrfs stops a file system that already misses one disk when the new disk
    /// fails too. The disks that are left still hold its last complete state, so
    /// the change can go on or go back if that is sound. Reads only.
    ///
    /// This can take hours, so nothing else waits for it. The caller holds the
    /// lease of the pool.
    pub(super) fn check_survivors_of(&mut self, job: &Job, id: &str) -> Result<()> {
        let pool = &job.pool;
        let before = last_state(job, id)?;
        if known_sound(pool, id, &before) {
            return Ok(());
        }
        let first = (CHECKING.lock().unwrap_or_else(|e| e.into_inner())).insert(pool.clone());
        require(first, STILL_CHECKING)?;
        let _checking = Checking(pool.clone());
        let state = |s: &Self| -> Result<_> {
            let tip = s.history(pool)?.tip().cloned();
            let gone = (s.loss_epoch(pool)?, s.members_gone(pool)?);
            Ok((tip, s.pending_job(pool)?, gone))
        };
        let recorded = state(self)?;
        self.unlocked(|_| {
            // The check finds a half-copied disk by itself and would report its damage.
            let mut target = None;
            if let Some((_, new)) = job.replaced_by() {
                let m = member(job, new)?;
                let lv = lv_path(pool, m, id);
                if std::path::Path::new(&lv).exists() {
                    lvm_on(m, "lvchange", &["-an", &lv])?;
                    target = Some((m, lv));
                }
            }
            let checked = read_through(&before.paths);
            if let Some((m, lv)) = target {
                lvm_on(m, "lvchange", &["-ay", "--activationmode", "complete", &lv])?;
            }
            checked.map_err(|e| {
                tracing::warn!(%pool, area = id, %e, "surviving disk not sound");
                if e.0 == "storage-state-unavailable" {
                    e
                } else {
                    invalid(UNSOUND)
                }
            })
        })?;
        require(
            state(self)? == recorded && last_state(job, id)? == before,
            CHANGED,
        )?;
        let mut all = SOUND.lock().unwrap_or_else(|e| e.into_inner());
        all.insert((pool.clone(), id.to_owned()), before);
        Ok(())
    }

    /// The same for every area that the pool would open again without the new disk.
    pub(super) fn check_survivors_first(&mut self, job: &Job) -> Result<()> {
        let stopped = damage::file_system_errors(&self.journal, &job.pool)?;
        let areas: Vec<_> = moves(job).map(|(id, _)| id).collect();
        // btrfs can stop unnoticed while a folder closes.
        let unsure = |id: &&str| job.degraded_repair() || stopped.contains(*id);
        let mut counted = false;
        for id in areas.into_iter().filter(unsure) {
            let _lease = super::acquire_pool_lease(&job.pool, super::REPLACING)
                .map_err(|_| super::unavailable(super::POOL_BUSY))?;
            if !counted && !known_sound(&job.pool, id, &last_state(job, id)?) {
                topology::tried(job, 1);
                counted = true;
            }
            self.check_survivors_of(job, id)?;
        }
        Ok(())
    }
}

/// How long a check may go on without reading or working.
const SILENT: Duration = Duration::from_secs(120);
pub(super) const CHANGED: &str = "The disks of this pool changed during the check. Try again.";
pub(super) const STILL_CHECKING: &str =
    "The server is still checking the disk that is left. Nothing is changed until that is done.";
pub(super) const UNSOUND: &str = "The disk that is left didn't pass its check, so nothing was changed. Check its cables, then try again. If this comes up again, keep all disks of this pool, also the old one, and copy your files back from a backup.";

fn open(legs: &VerifiedArea, root: &str) -> Result<()> {
    const NORMAL: &str = "rw,nodev,nosuid,noexec,subvolid=5";
    if legs.mount(NORMAL, root).is_err() {
        // btrfs refuses this while it has a replace on record without a target.
        topology::forget_replace(legs, root)?;
        legs.mount(NORMAL, root)?;
    }
    Ok(())
}

/// btrfs counted the failed writes to the lost disk under the ID of the old one.
fn drop_errors(
    j: &Journal,
    job: &Job,
    a: &Area,
    lv: &str,
    old: &Device,
    before: &Before,
    root: &str,
) -> Result<()> {
    let known = damage::settled(j, &job.pool)?
        .remove(&a.fs_uuid)
        .unwrap_or_default();
    let of = |counts: &ErrorCounts| counts.get(&old.devid).copied().unwrap_or_default();
    let (now, then, settled) = (of(&errors_of(root)?), of(&before.errors), of(&known));
    // One copy can't be compared with another.
    if a.legs.len() == 1 || (then[0], then[2]) != (settled[0], settled[2]) {
        damage::report_unproven(j, &job.pool, &a.fs_uuid)?;
    }
    if now != then {
        command("btrfs", &["device", "stats", "-z", lv])?;
        let mut known = known;
        known.insert(old.devid, [0; 5]);
        damage::accept(j, &job.pool, &a.fs_uuid, known)?;
    }
    Ok(())
}

impl Job {
    /// The old and the new disk of a replacement that still has to copy.
    pub(super) fn replaced_by(&self) -> Option<(&str, &str)> {
        self.steps.iter().find_map(|step| match step {
            Step::Reconfigure {
                source,
                target: Some(target),
                ..
            } => Some((source.as_str(), target.as_str())),
            _ => None,
        })
    }

    /// Whether only the new disk of a replacement is gone.
    pub(super) fn lost_target<'a>(&self, lost: impl Iterator<Item = &'a str>) -> bool {
        if self.operation != SmartOperation::SmartPoolDiskReplace {
            return false;
        }
        self.replaced_by().is_some_and(|(source, target)| {
            lost.collect::<Vec<_>>() == [target]
                && (self.layout.members.iter().any(|m| m.records_guid == source)
                    || self.degraded_repair() && !topology::member_in_use(&self.layout, target))
        })
    }

    /// Whether only a disk is gone that lost copies are made again from.
    pub(super) fn lost_source<'a>(&self, lost: impl Iterator<Item = &'a str>) -> bool {
        let [lost] = lost.collect::<Vec<_>>()[..] else {
            return false;
        };
        let moving = self.moving();
        self.native_replacement()
            && self.degraded_repair()
            && self.replaced_by().is_some_and(|(_, target)| target != lost)
            && self.layout.members.iter().any(|m| m.records_guid == lost)
            && (self.layout.areas.iter())
                .any(|a| moving.contains(&a.fs_uuid) && a.legs.iter().any(|leg| leg == lost))
    }

    /// The areas that open with the old disk again, and that disk.
    pub(super) fn goes_back(&self) -> Option<(BTreeSet<String>, &str)> {
        let Some(Step::KeepSource { source }) = self.steps.last() else {
            return None;
        };
        (self.operation == SmartOperation::SmartPoolDiskReplace).then(|| {
            let areas = self.steps.iter().filter_map(|step| match step {
                Step::Scrub { area } => Some(area.clone()),
                _ => None,
            });
            (areas.collect(), source.as_str())
        })
    }

    pub(super) fn go_back(&mut self) {
        self.steps
            .retain(|step| !matches!(step, Step::Reconfigure { .. }));
        if let Some(last) = self.steps.last_mut()
            && let Step::RetireMember { source } = last
        {
            *last = Step::KeepSource {
                source: std::mem::take(source),
            };
        }
    }
}

impl Store {
    /// Makes the volumes of the disks that are left readable, so that the old
    /// disk can be checked. Nothing is mounted.
    pub(super) fn open_for_review(&self, pool: &str) -> Result<()> {
        let h = self.history(pool)?;
        let (Some(job), Some(head)) = (self.pending_job(pool)?, &h.head) else {
            return Ok(());
        };
        let absent: Vec<_> = head.absent().map(|m| m.records_guid.as_str()).collect();
        if job.base.as_ref() != h.tip() || !job.lost_target(absent.iter().copied()) {
            return Ok(());
        }
        let left: Vec<_> = head
            .required
            .iter()
            .filter(|m| !absent.contains(&m.records_guid.as_str()))
            .cloned()
            .collect();
        super::crypto::open_members(&self.journal, pool, &left)?;
        for m in &left {
            provision::report(pool, m)?;
            super::linux::lvm_on(
                m,
                "vgchange",
                &[
                    "-ay",
                    "--activationmode",
                    "complete",
                    &provision::vg(pool, m),
                ],
            )?;
        }
        Ok(())
    }
}

#[test]
fn the_old_disk_counts_only_with_everything_that_was_saved() {
    let on = |whole, generation| Super { whole, generation };
    let before = Before {
        generation: 40,
        errors: ErrorCounts::new(),
    };
    let new = on(true, 49);
    // The copy never started.
    assert!(proven(&on(true, 48), &new, None, true));
    assert!(!proven(&on(true, 47), &new, None, false));
    assert!(!proven(&on(false, 49), &new, None, false));
    // Before the switch.
    assert!(proven(&on(true, 48), &new, Some(&before), false));
    assert!(!proven(&on(true, 45), &new, Some(&before), false));
    // After it.
    assert!(proven(&on(false, 45), &new, Some(&before), true));
    assert!(!proven(&on(false, 39), &new, Some(&before), true));

    let entry = |state: &str| {
        format!(
            "\titem 2 key (0 DEV_REPLACE 0) itemoff 1 itemsize 72\n\t\tsrc devid -1 cursor left 1\n\t\tstate {state} write errors 0\n"
        )
    };
    assert!(copy_ended(&entry("FINISHED")).unwrap());
    assert!(!copy_ended(&entry("SUSPENDED")).unwrap());
    assert!(copy_ended(&entry("OTHER")).is_err());
}
