//! Carries the files of a folder over to other disks. This takes hours, and a
//! power cut can stop it anywhere. What is left is read from the disks, so it
//! can always go on, and every step can be repeated.
use super::activation::{self, VerifiedArea, lv_path};
use super::health::{self, Chunk};
use super::journal::Journal;
use super::linux::{command, mounted};
use super::live_change::{
    DeviceChangeJob, DeviceChangePhase, ReclaimEntry, parse_chunk_tree_dev_items,
};
use super::policy::{DiskScope, LayoutPolicy};
use super::pool_check::STORE_WAIT;
use super::records::Device;
use super::store::IntentMount;
use super::writers::cohort::{Cohort, stopping};
use super::writers::recent::errors_of;
use super::{Area, Layout, Member, Result, Store, invalid, provision, require, unavailable};
use enzimos_server_protocol::{Salvage, SmartArea, SmartPreset};
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::os::unix::fs::FileExt;
use std::path::Path;
use std::sync::{Mutex, mpsc};
use std::time::Duration;

pub(super) const OWNER: &str = "smart-folder-device-change";
pub(super) const BUSY: &str =
    "The files of a folder are moving to other disks. Try again when that has finished.";
const NO_ROOM: &str = "There was too little free space to move the folder's files, so its disks stay as they were. Delete files you don't need and try again.";
/// btrfs copies a group of files before it frees the old one.
const ROOM: u64 = 2 << 30;
/// Every program that knows this feature may keep moved groups at their old
/// address, which would look like nothing was moved.
const REMAP_TREE: u64 = 1 << 17;

/// Why a move doesn't go on by itself.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum Trouble {
    /// A disk of the folder can't be read, so the folder is closed.
    Disk,
    Space,
    Failed,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Problem {
    pub at: i64,
    pub kind: Trouble,
}

impl Problem {
    fn rests(&self, now: i64) -> bool {
        let wait = match self.kind {
            Trouble::Disk => 10 * 60,
            _ => 6 * 3600,
        };
        (self.at..self.at + wait).contains(&now)
    }
}

/// Pools whose files move at the moment.
static RUNNING: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());

struct Running<'a>(&'a str);

impl<'a> Running<'a> {
    fn new(pool: &'a str) -> Result<Self> {
        RUNNING.lock().map_err(unavailable)?.insert(pool.into());
        Ok(Self(pool))
    }
}

impl Drop for Running<'_> {
    fn drop(&mut self) {
        if let Ok(mut pools) = RUNNING.lock() {
            pools.remove(self.0);
        }
    }
}

/// Whether files of this pool move at the moment. The job on record keeps the
/// folder closed for editing, and the others stay open.
pub(super) fn running(pool: &str) -> bool {
    RUNNING.lock().is_ok_and(|pools| pools.contains(pool))
}

/// Whether files of this area still have to move. An unreadable record counts.
pub(super) fn moves(s: &Store, pool: &str, area: &str) -> bool {
    !matches!(open_job(s, pool), Ok(job) if job.as_ref().is_none_or(|j| j.area_uuid != area))
}

fn path(pool: &str) -> String {
    format!("pools/{pool}/device-change-job")
}

pub(super) fn open_job(s: &Store, pool: &str) -> Result<Option<DeviceChangeJob>> {
    let path = path(pool);
    if !s.journal.exists(&path)? {
        return Ok(None);
    }
    s.journal.single(&path)
}

pub(super) fn record(s: &Store, job: &DeviceChangeJob) -> Result<()> {
    s.journal.replace(&path(&job.pool), &Some(job))
}

/// The pool without the area whose files move. Nothing else waits for that one.
pub(super) fn others<'a>(s: &Store, pool: &str, layout: &'a Layout) -> Result<Cow<'a, Layout>> {
    let mut layout = Cow::Borrowed(layout);
    if let Some(job) = open_job(s, pool)? {
        let areas = &mut layout.to_mut().areas;
        areas.retain(|a| a.fs_uuid != job.area_uuid);
    }
    Ok(layout)
}

/// The pool with the new disks of a move counted as disks of its folder.
pub(super) fn spread(s: &Store, pool: &str, layout: &Layout) -> Result<Layout> {
    let mut layout = layout.clone();
    if let Some(job) = open_job(s, pool)?
        && let Some(a) = layout.areas.iter_mut().find(|a| a.fs_uuid == job.area_uuid)
    {
        let new = job.target_members.into_iter();
        let new: Vec<_> = new.filter(|id| !a.legs.contains(id)).collect();
        a.legs.extend(new);
    }
    Ok(layout)
}

fn area_of<'a>(layout: &'a Layout, job: &DeviceChangeJob) -> Result<&'a Area> {
    let mut areas = layout.areas.iter();
    areas
        .find(|a| a.fs_uuid == job.area_uuid)
        .ok_or_else(|| invalid("unknown area"))
}

fn member<'a>(layout: &'a Layout, id: &str) -> Result<&'a Member> {
    let mut members = layout.members.iter();
    members
        .find(|m| m.records_guid == id)
        .ok_or_else(|| invalid("a disk of the folder is missing"))
}

/// Where the files go, or back to if there was too little room.
struct Goal {
    data: &'static str,
    metadata: &'static str,
    members: BTreeSet<String>,
    add: Vec<String>,
    remove: Vec<String>,
}

impl Goal {
    fn new(layout: &Layout, job: &DeviceChangeJob) -> Result<Self> {
        let old: BTreeSet<_> = area_of(layout, job)?.legs.iter().cloned().collect();
        let new: BTreeSet<_> = job.target_members.iter().cloned().collect();
        if !job.lost.is_empty() {
            let (data, metadata) =
                super::live_change::target_profiles(&job.target_policy.recipe, new.len())?;
            return Ok(Self {
                data,
                metadata,
                members: new,
                add: Vec::new(),
                remove: Vec::new(),
            });
        }
        let paths = |ids: Vec<&String>| -> Result<Vec<String>> {
            ids.into_iter()
                .map(|id| Ok(lv_path(&job.pool, member(layout, id)?, &job.area_uuid)))
                .collect()
        };
        let added = paths(new.difference(&old).collect())?;
        if job.undo {
            let (data, metadata) = Self::before(layout, job)?;
            return Ok(Self {
                data,
                metadata,
                members: old,
                add: Vec::new(),
                remove: added,
            });
        }
        let (data, metadata) =
            super::live_change::target_profiles(&job.target_policy.recipe, new.len())?;
        Ok(Self {
            data,
            metadata,
            add: added,
            remove: paths(old.difference(&new).collect())?,
            members: new,
        })
    }

    fn before(layout: &Layout, job: &DeviceChangeJob) -> Result<(&'static str, &'static str)> {
        let area = area_of(layout, job)?;
        health::profiles(area.preset, area.legs.len())
    }

    fn fits(&self, c: &Chunk) -> bool {
        c.profile
            == if c.kind == "DATA" {
                self.data
            } else {
                self.metadata
            }
    }
}

fn given_up<'a>(layout: &'a Layout, id: &str) -> Option<&'a Member> {
    layout.retired.iter().find(|m| m.records_guid == id)
}

/// What becomes of a folder whose move lost a disk for good.
pub(super) enum Settle {
    /// The remaining disks hold everything at the level from before.
    Here,
    /// Everything is readable, but the folder needs a new disk. The volumes
    /// hold nothing any more.
    NeedsDisk(Area, Vec<ReclaimEntry>),
    /// Parts of the files were only on the lost disk.
    Lost(Area, Vec<ReclaimEntry>),
}

/// The disks of this move that the owner has given up.
pub(super) fn lost(layout: &Layout, job: &DeviceChangeJob) -> Result<Vec<String>> {
    let area = area_of(layout, job)?;
    let ids: BTreeSet<_> = area
        .legs
        .iter()
        .chain(&job.target_members)
        .chain(&job.lost)
        .filter(|id| given_up(layout, id).is_some())
        .cloned()
        .collect();
    Ok(ids.into_iter().collect())
}

/// Points a move that lost disks for good at the remaining ones. Changes no
/// disk, only the job. `None` means it has been decided already.
pub(super) fn settle(
    pool: &str,
    layout: &Layout,
    open: &mut DeviceChangeJob,
) -> Result<Option<Settle>> {
    let mut job = open.clone();
    let area = area_of(layout, open)?;
    let gone = lost(layout, open)?;
    let copies = super::placement::copies(area.preset);
    let full = job.problem.as_ref().map(|p| p.kind) == Some(Trouble::Space) && copies > 1;
    if job.lost == gone && !full {
        return Ok(None);
    }
    job.lost = gone;
    let found = look(pool, layout, &job)?;
    require(
        found.only_lost(layout, &job)?,
        "a disk of the folder is missing",
    )?;
    // What was made for the move but holds nothing goes away with it.
    let all = job.added_lvs.drain(..).chain(job.removed_lvs.drain(..));
    let (used, unused): (Vec<_>, Vec<_>) = all
        .filter(|lv| !job.lost.contains(&lv.disk_guid))
        .partition(|lv| found.legs.contains_key(&lv.disk_guid));
    (job.added_lvs, job.removed_lvs) = (used, unused);
    let here: Vec<String> = found.legs.keys().cloned().collect();
    let spread = |preset, legs: Vec<String>| {
        let mut next = area.clone();
        next.preset = preset;
        next.policy = Some(policy(area, preset, &legs));
        next.exclusive_folder = Some(open.folder_id.clone());
        next.legs = legs;
        next
    };
    if !found.readable()? {
        let mut next = spread(SmartPreset::Fast, here);
        found.add_lost(layout, &job, &mut next)?;
        return Ok(Some(Settle::Lost(next, job.removed_lvs)));
    }
    let fits = || -> Result<bool> {
        // Without copies, everything is where it can stay.
        if copies == 1 {
            return Ok(true);
        }
        let sizes: Vec<_> = found.legs.values().map(|d| d.bytes).collect();
        let (data, metadata) = found.used(pool, area)?;
        Ok(holds(&sizes, copies, data, metadata))
    };
    if here.len() >= copies && !full && fits()? {
        job.target_policy = policy(area, area.preset, &here);
        job.target_members = here;
        job.undo = false;
        // A disk that came back earlier still has to be repaired.
        if !job.missed_writes() {
            job.problem = None;
        }
        *open = job;
        return Ok(Some(Settle::Here));
    }
    let width = here.len() + found.absent.len();
    let preset = if width >= copies {
        area.preset
    } else {
        // Only a move to fewer copies has let go of so many disks.
        super::live_change::preset_for_policy(&job.target_policy, area.preset)
    };
    let mut next = spread(preset, here);
    found.add_lost(layout, &job, &mut next)?;
    Ok(Some(Settle::NeedsDisk(next, job.removed_lvs)))
}

fn policy(area: &Area, preset: SmartPreset, legs: &[String]) -> LayoutPolicy {
    let of = |preset| LayoutPolicy::from_stage_a_area(preset, legs.len());
    LayoutPolicy {
        recipe: of(preset).recipe,
        scope: DiskScope::Exact {
            members: legs.iter().cloned().collect(),
        },
        ..area.policy.clone().unwrap_or_else(|| of(preset))
    }
}

/// Whether disks of these sizes hold the files and leave room on each.
fn holds(sizes: &[u64], copies: usize, data: u64, metadata: u64) -> bool {
    let mut sizes: Vec<_> = sizes.iter().map(|s| s.saturating_sub(ROOM)).collect();
    sizes.sort_unstable();
    // Btrfs keeps up to three copies of its own lists.
    let need = data.saturating_add(metadata.saturating_mul(3));
    sizes.len() >= copies
        && (0..copies).all(|largest| {
            let rest: u64 = sizes[..sizes.len() - largest].iter().sum();
            rest / (copies - largest) as u64 >= need
        })
}

impl Found {
    /// Whether every group of files can be read from the disks that are there.
    fn readable(&self) -> Result<bool> {
        for c in &self.chunks {
            let missing = c.stripes.iter();
            let missing = missing
                .filter(|(id, _)| self.absent.contains_key(id))
                .count();
            let spare = match c.profile.as_str() {
                "raid1" => 1,
                "raid1c3" => 2,
                "raid0" | "single" | "dup" => 0,
                _ => return Err(invalid("unknown layout of files")),
            };
            if missing > spare {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// Whether every absent device belongs to a disk that was given up.
    fn only_lost(&self, layout: &Layout, job: &DeviceChangeJob) -> Result<bool> {
        let area = area_of(layout, job)?;
        let mut unknown = 0;
        for (devid, uuid) in &self.absent {
            let mut known = area.devices.iter();
            match known.find(|(_, d)| d.devid == *devid && d.uuid == *uuid) {
                Some((id, _)) if job.lost.contains(id) => {}
                Some(_) => return Ok(false),
                None => unknown += 1,
            }
        }
        let new = |id: &&String| !area.devices.contains_key(*id);
        Ok(unknown <= job.lost.iter().filter(new).count())
    }

    /// Records the given up disks that still hold a part of the folder.
    fn add_lost(&self, layout: &Layout, job: &DeviceChangeJob, next: &mut Area) -> Result<()> {
        let area = area_of(layout, job)?;
        next.devices.clone_from(&self.legs);
        for (devid, uuid) in &self.absent {
            let mut known = area.devices.iter();
            let (id, device) = match known.find(|(_, d)| d.uuid == *uuid) {
                Some((id, d)) => (id.clone(), d.clone()),
                None => {
                    let new: Vec<_> = job
                        .lost
                        .iter()
                        .filter(|id| !area.devices.contains_key(*id))
                        .collect();
                    let [id] = new[..] else {
                        return Err(invalid("more than one new disk is lost"));
                    };
                    let device = Device {
                        devid: *devid,
                        uuid: uuid.clone(),
                        bytes: self
                            .legs
                            .values()
                            .map(|d| d.bytes)
                            .min()
                            .unwrap_or_default(),
                    };
                    (id.clone(), device)
                }
            };
            next.legs.push(id.clone());
            next.devices.insert(id, device);
        }
        if let Some(LayoutPolicy {
            scope: DiskScope::Exact { members },
            recipe,
            ..
        }) = &mut next.policy
        {
            *members = next.legs.iter().cloned().collect();
            *recipe = super::live_change::spread(recipe, next.legs.len());
        }
        Ok(())
    }

    /// The bytes of files and of the filesystem's own lists.
    fn used(&self, pool: &str, area: &Area) -> Result<(u64, u64)> {
        let dir = activation::path(pool, &area.fs_uuid);
        let open = mounted(&dir, &area.fs_uuid, 5)?;
        if !open {
            prepare(&dir)?;
            let mut view = self.view(area);
            view.status.readable = true;
            view.mount(
                "ro,degraded,rescue=nologreplay,nodev,nosuid,noexec,subvolid=5",
                &dir,
            )?;
        }
        let text = command("btrfs", &["filesystem", "df", "--raw", &dir]);
        if !open {
            super::guard::verified_unmount(&dir, &area.fs_uuid)?;
        }
        used(&text?)
    }
}

fn used(df: &str) -> Result<(u64, u64)> {
    let (mut data, mut metadata) = (0u64, 0u64);
    for line in df.lines().filter(|l| !l.starts_with("GlobalReserve")) {
        let bytes: u64 = line
            .rsplit_once("used=")
            .ok_or_else(|| invalid("unknown space report"))?
            .1
            .trim()
            .parse()
            .map_err(invalid)?;
        if line.starts_with("Data") {
            data += bytes;
        } else {
            metadata += bytes;
        }
    }
    require(data + metadata > 0, "empty space report")?;
    Ok((data, metadata))
}

/// How many devices of an open folder the kernel misses.
fn missing(area: &str) -> Result<usize> {
    let mut count = 0;
    let list = std::fs::read_dir(format!("/sys/fs/btrfs/{area}/devinfo")).map_err(unavailable)?;
    for entry in list {
        let state = entry.map_err(unavailable)?.path().join("missing");
        match std::fs::read_to_string(state).map_err(unavailable)?.trim() {
            "0" => {}
            "1" => count += 1,
            _ => return Err(invalid("unknown device state")),
        }
    }
    Ok(count)
}

/// What going on without some disks means for the folder that is moving: the
/// disks it would lose, and whether its files are certain to survive that.
pub(super) fn without(
    s: &Store,
    pool: &str,
    layout: &Layout,
    keep: &[&String],
) -> Result<Option<(String, serde_json::Value)>> {
    let Some(job) = open_job(s, pool)? else {
        return Ok(None);
    };
    let area = area_of(layout, &job)?;
    let lost: BTreeSet<_> = area
        .legs
        .iter()
        .chain(&job.target_members)
        .filter(|id| !keep.contains(id))
        .collect();
    if lost.is_empty() {
        return Ok(None);
    }
    Ok(Some((
        area.fs_uuid.clone(),
        serde_json::json!({"lost": lost, "survives": survives(area, &job, &lost)}),
    )))
}

fn survives(area: &Area, job: &DeviceChangeJob, lost: &BTreeSet<&String>) -> bool {
    let after = super::live_change::preset_for_policy(&job.target_policy, area.preset);
    let copies = super::placement::copies(area.preset).min(super::placement::copies(after));
    let bad: BTreeSet<_> = lost.iter().copied().chain(&job.returned).collect();
    // Before the boundary is set, nothing has moved to a new disk.
    bad.len() < copies || job.boundary.is_none() && bad.iter().all(|id| !area.legs.contains(id))
}

fn end(chunks: &[Chunk]) -> u64 {
    let ends = chunks.iter().map(|c| c.logical.saturating_add(c.length));
    ends.max().unwrap_or(0)
}

/// What the disks themselves say about a move.
struct Found {
    legs: BTreeMap<String, Device>,
    paths: Vec<String>,
    /// Listed in the filesystem, but on none of the disks.
    absent: BTreeMap<u64, String>,
    chunks: Vec<Chunk>,
    tree: String,
    source: String,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Stage {
    Before,
    Midway,
    Done,
}

impl Found {
    fn stage(&self, layout: &Layout, job: &DeviceChangeJob) -> Result<Stage> {
        let area = area_of(layout, job)?;
        let on = |ids: &mut dyn Iterator<Item = &String>| {
            self.absent.is_empty() && self.legs.keys().collect::<BTreeSet<_>>() == ids.collect()
        };
        if !job.undo {
            let goal = Goal::new(layout, job)?;
            let moved = goal.add.is_empty()
                || job
                    .boundary
                    .is_some_and(|b| self.chunks.iter().all(|c| c.logical >= b));
            if moved && on(&mut goal.members.iter()) && self.chunks.iter().all(|c| goal.fits(c)) {
                return Ok(Stage::Done);
            }
        }
        let (data, metadata) = Goal::before(layout, job)?;
        let old = |c: &Chunk| c.profile == if c.kind == "DATA" { data } else { metadata };
        Ok(
            if on(&mut area.legs.iter()) && self.chunks.iter().all(old) {
                Stage::Before
            } else {
                Stage::Midway
            },
        )
    }
}

/// Reads the old and the new disks of a folder. While its files move, any of
/// its chunks may have the old or the new layout.
fn look(pool: &str, layout: &Layout, job: &DeviceChangeJob) -> Result<Found> {
    let area = area_of(layout, job)?;
    let mut seen = BTreeMap::new();
    let mut newest: Option<(u64, String, String)> = None;
    for id in area
        .legs
        .iter()
        .chain(&job.target_members)
        .collect::<BTreeSet<_>>()
    {
        if let Some(m) = given_up(layout, id) {
            // It may come back with old files on it.
            let lv = lv_path(pool, m, &area.fs_uuid);
            require(
                !Path::new(&lv).try_exists().map_err(unavailable)?,
                "a disk that was given up is active",
            )?;
            continue;
        }
        let m = member(layout, id)?;
        provision::report(pool, m)?;
        let lv = lv_path(pool, m, &area.fs_uuid);
        if !Path::new(&lv).try_exists().map_err(unavailable)? {
            continue;
        }
        activation::verify_lv(m, &lv)?;
        let Ok(text) = command("btrfs", &["inspect-internal", "dump-super", &lv]) else {
            continue;
        };
        let Ok(found) = activation::read_super(&text, &area.fs_uuid) else {
            continue;
        };
        let bytes = command("blockdev", &["--getsize64", &lv])?;
        let device = Device {
            devid: found.devid,
            uuid: found.uuid.clone(),
            bytes: bytes.trim().parse().map_err(invalid)?,
        };
        if let Some(known) = area.devices.get(id) {
            require(
                known.devid == device.devid
                    && known.uuid == device.uuid
                    && device.bytes >= known.bytes,
                "unexpected filesystem leg",
            )?;
        }
        if newest.as_ref().is_none_or(|(g, ..)| found.generation > *g) {
            newest = Some((found.generation, lv.clone(), text));
        }
        require(
            seen.insert(found.uuid, (id.clone(), device, lv)).is_none(),
            "duplicate filesystem device",
        )?;
    }
    // A cut can leave the newest state on only some of the disks.
    let (_, source, text) = newest.ok_or_else(|| invalid("no disk of the folder is readable"))?;
    plain(&text)?;
    let dir = activation::path(pool, &area.fs_uuid);
    if mounted(&dir, &area.fs_uuid, 5)? {
        command("btrfs", &["filesystem", "sync", &dir])?;
    }
    let others = (seen.values().map(|(_, _, lv)| lv)).filter(|lv| **lv != source);
    let tree = activation::chunk_tree([&source].into_iter().chain(others).map(String::as_str))?;
    let chunks = health::parse(&tree)?;
    let listed = parse_chunk_tree_dev_items(&tree)?;
    require(
        chunks
            .iter()
            .flat_map(|c| &c.stripes)
            .all(|(id, _)| listed.contains_key(id)),
        "unknown stripe",
    )?;
    let (mut legs, mut paths, mut absent) = (BTreeMap::new(), Vec::new(), BTreeMap::new());
    for (devid, uuid) in listed {
        match seen.remove(&uuid) {
            Some((id, device, lv)) if device.devid == devid => {
                legs.insert(id, device);
                paths.push(lv);
            }
            _ => {
                absent.insert(devid, uuid);
            }
        }
    }
    Ok(Found {
        legs,
        paths,
        absent,
        chunks,
        tree,
        source,
    })
}

/// Refuses a filesystem on which moved groups keep their address.
fn plain(dump_super: &str) -> Result<()> {
    let flags = dump_super
        .lines()
        .find_map(|l| l.strip_prefix("incompat_flags"))
        .and_then(|v| u64::from_str_radix(v.trim().trim_start_matches("0x"), 16).ok())
        .ok_or_else(|| invalid("missing incompat_flags"))?;
    require(
        flags & REMAP_TREE == 0,
        "The files of this folder can't be moved to other disks because its filesystem uses a feature the server doesn't know yet.",
    )
}

/// What a move needs, before anything is changed.
pub(super) fn check(
    pool: &str,
    layout: &Layout,
    area: &Area,
    add: &[String],
    copies: bool,
) -> Result<()> {
    let first = area.legs.first().ok_or_else(|| invalid("empty area"))?;
    let lv = lv_path(pool, member(layout, first)?, &area.fs_uuid);
    plain(&command("btrfs", &["inspect-internal", "dump-super", &lv])?)?;
    let gb = |bytes: u64| format!("{:.1} GB", bytes as f64 / 1e9);
    let need = area.devices.values().map(|d| d.bytes).min().unwrap_or(0);
    for id in add {
        let m = member(layout, id)?;
        let free = provision::report(pool, m)?.1 * super::placement::EXTENT;
        require(
            free >= need,
            &format!(
                "The new disk {} has too little free space. This folder needs {} on each disk, and {} is free. Choose a larger disk.",
                m.disk.serial,
                gb(need),
                gb(free)
            ),
        )?;
    }
    // A copy needs room on two disks, and only one of them is new.
    let dir = activation::path(pool, &area.fs_uuid);
    if !mounted(&dir, &area.fs_uuid, 5)? {
        return Ok(());
    }
    super::keep::require_room_to_move(&dir)?;
    if copies
        && !add.is_empty()
        && let Some((_, free)) = super::telemetry::fs_space(true, &dir)
    {
        require(
            free >= ROOM,
            &format!(
                "This folder is too full to move its files. Delete at least {} and try again.",
                gb((ROOM - free.min(ROOM)).max(100_000_000))
            ),
        )?;
    }
    Ok(())
}

/// Whether a volume lacks the start of a filesystem. An unreadable one is no
/// answer.
fn unwritten(lv: &str) -> Result<bool> {
    let mut magic = [0; 8];
    std::fs::File::open(lv)
        .and_then(|f| f.read_exact_at(&mut magic, (64 << 10) + 64))
        .map_err(unavailable)?;
    Ok(&magic != b"_BHRfS_M")
}

/// A cut while a disk is added can leave it listed without anything on it.
/// Takes it off the list again, but only if the disks prove that it is empty.
fn drop_unwritten(
    pool: &str,
    layout: &Layout,
    job: &DeviceChangeJob,
    found: &Found,
) -> Result<bool> {
    let area = area_of(layout, job)?;
    let dir = activation::path(pool, &area.fs_uuid);
    let mut empty = 0;
    for id in job
        .target_members
        .iter()
        .filter(|id| !area.legs.contains(id))
    {
        if !found.legs.contains_key(id) {
            let lv = lv_path(pool, member(layout, id)?, &area.fs_uuid);
            require(unwritten(&lv)?, "a new disk of the folder is unreadable")?;
            empty += 1;
        }
    }
    let used = |c: &Chunk| {
        c.stripes
            .iter()
            .any(|(id, _)| found.absent.contains_key(id))
    };
    if found.absent.len() != empty
        || found.chunks.iter().any(used)
        || !area.legs.iter().all(|id| found.legs.contains_key(id))
        || mounted(&dir, &area.fs_uuid, 5)?
    {
        return Ok(false);
    }
    prepare(&dir)?;
    let mut view = found.view(area);
    // Every group of files is on the disks that are there.
    view.status.readable = true;
    view.mount("rw,degraded,nodev,nosuid,noexec,subvolid=5", &dir)?;
    let removed = found
        .absent
        .keys()
        .try_for_each(|_| command("btrfs", &["device", "remove", "missing", &dir]).map(drop));
    super::guard::verified_unmount(&dir, &area.fs_uuid)?;
    removed?;
    tracing::info!(pool, area = %area.fs_uuid, "took a new disk off the list that a power cut left empty");
    Ok(true)
}

/// How far a move got. Takes an empty new disk off the list first.
pub(super) fn stage(pool: &str, layout: &Layout, job: &DeviceChangeJob) -> Result<Stage> {
    let mut found = look(pool, layout, job)?;
    if !found.absent.is_empty() && job.lost.is_empty() && drop_unwritten(pool, layout, job, &found)?
    {
        found = look(pool, layout, job)?;
    }
    found.stage(layout, job)
}

fn prepare(dir: &str) -> Result<()> {
    activation::mount_point(dir)?;
    require(
        std::fs::read_dir(dir)
            .map_err(unavailable)?
            .next()
            .is_none(),
        "area path occupied",
    )
}

impl Found {
    fn view(&self, area: &Area) -> VerifiedArea {
        VerifiedArea {
            paths: self.paths.clone(),
            tree: self.tree.clone(),
            source: self.source.clone(),
            bindings: self.legs.clone(),
            status: SmartArea {
                id: area.fs_uuid.clone(),
                preset: area.preset,
                readable: self.absent.is_empty(),
                writable: false,
                redundancy: 0,
                salvage: Salvage::Unknown,
            },
            devices: self
                .legs
                .iter()
                .map(|(id, d)| (d.devid, id.clone()))
                .collect(),
        }
    }
}

/// Opens a folder in the middle of a move. Nobody may edit it, but the move
/// itself has to write.
pub(super) fn open(
    pool: &str,
    layout: &Layout,
    job: &DeviceChangeJob,
    rescue: bool,
    recovered: bool,
) -> Result<()> {
    let area = area_of(layout, job)?;
    let dir = activation::path(pool, &area.fs_uuid);
    let found = look(pool, layout, job)?;
    let degraded = if found.absent.is_empty() {
        ""
    } else {
        require(
            !job.lost.is_empty()
                && !recovered
                && found.only_lost(layout, job)?
                && found.readable()?,
            "a disk of the folder is missing",
        )?;
        "degraded,"
    };
    if mounted(&dir, &area.fs_uuid, 5)? {
        let paths: Vec<_> = found.paths.iter().map(String::as_str).collect();
        require(
            !rescue && super::readiness::verify_mount_backing_device_in_set(&dir, &paths)?,
            "reused area backing device mismatch",
        )?;
        if activation::option(&dir, "ro")? {
            command("mount", &["-o", "remount,rw", &dir])?;
        }
    } else {
        prepare(&dir)?;
        let mut view = found.view(area);
        view.status.readable = true;
        if recovered {
            super::overlay::mount(&view.paths, &dir, &area.fs_uuid, "")?;
        } else if rescue {
            view.mount(
                &format!("ro,{degraded}rescue=nologreplay,nodev,nosuid,noexec,subvolid=5"),
                &dir,
            )?;
        } else {
            view.mount(
                &format!("rw,{degraded}nodev,nosuid,noexec,subvolid=5"),
                &dir,
            )?;
        }
    }
    require(
        activation::option(&dir, if rescue { "ro" } else { "rw" })?,
        "unexpected area write policy",
    )
}

/// Whether the folder is open so that its files can move.
fn ready(job: &DeviceChangeJob) -> Result<bool> {
    let dir = activation::path(&job.pool, &job.area_uuid);
    Ok(mounted(&dir, &job.area_uuid, 5)? && activation::option(&dir, "rw")?)
}

/// The devices behind a folder whose files move, if it is open.
pub(super) fn devices(pool: &str, layout: &Layout, job: &DeviceChangeJob) -> Result<Vec<String>> {
    let area = area_of(layout, job)?;
    require(
        mounted(&activation::path(pool, &area.fs_uuid), &area.fs_uuid, 5)?,
        "area unavailable",
    )?;
    area.legs
        .iter()
        .chain(&job.target_members)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .filter(|id| !job.lost.contains(id))
        .map(|id| Ok(lv_path(pool, member(layout, id)?, &area.fs_uuid)))
        .collect()
}

/// The chunks of an open folder, as the kernel knows them.
fn live(dir: &str) -> Result<Vec<Chunk>> {
    let root = std::fs::File::open(dir).map_err(unavailable)?;
    health::parse(&super::writers::extents::chunks(&root)?)
}

pub(super) fn status(pool: &str, layout: &Layout, job: &DeviceChangeJob) -> serde_json::Value {
    let dir = activation::path(pool, &job.area_uuid);
    let chunks = mounted(&dir, &job.area_uuid, 5)
        .and_then(|open| {
            require(open, "area unavailable")?;
            live(&dir)
        })
        .ok();
    let percent = job
        .boundary
        .filter(|_| !job.undo && job.lost.is_empty())
        .and_then(|b| {
            let sum = |only: &dyn Fn(&Chunk) -> bool| -> u64 {
                let chunks = chunks.iter().flatten().filter(|c| only(c));
                chunks.map(|c| c.length).sum()
            };
            // The end is only reached once it is recorded.
            let moved = sum(&|c| c.logical >= b).saturating_mul(100);
            Some(moved.checked_div(sum(&|_| true))?.min(99))
        });
    let folder = layout.folders.iter().find(|f| f.id == job.folder_id);
    let problem = job.problem.as_ref().and_then(|p| {
        if !ready(job).unwrap_or(false) {
            // Whatever stopped it, the folder needs its disks first.
            return Some(Trouble::Disk);
        }
        // The disk is back once the folder can be written again.
        (p.kind != Trouble::Disk).then_some(p.kind)
    });
    let mut others = layout.clone();
    others.areas.retain(|a| a.fs_uuid != job.area_uuid);
    serde_json::json!({
        "area": job.area_uuid,
        "folder": folder.map(|f| &f.name),
        "undo": job.undo,
        "lost": !job.lost.is_empty(),
        // Another folder needs a new disk, which has to wait for this one.
        "repairs": activation::degraded(&others),
        "open": chunks.is_some() && layout.home_readable(&job.area_uuid, |id| layout.lost(id)),
        "percent": percent,
        "problem": problem,
    })
}

/// What the pool says about a move, and what to do.
pub(super) fn guidance(change: &serde_json::Value) -> (String, &'static str) {
    let folder = change["folder"].as_str().unwrap_or("A folder");
    let opens = "You can open its files. Editing in it comes back when it's done. You can go on editing in the other folders.";
    match change["problem"].as_str() {
        Some("disk") => (
            format!("One of the disks of {folder} can't be read."),
            "Check that all disks are connected, then restart the server. Don't erase any disk of this pool.",
        ),
        Some("space") => (
            format!("There is too little free space to move {folder} any further."),
            "You can open its files. Copy the important ones to another place. The server tries again every few hours.",
        ),
        Some(_) => (
            format!("{folder} can't be moved any further."),
            "Copy its important files to another place, then check the disks for errors. The server tries again every few hours.",
        ),
        None if change["undo"] == true => (
            format!(
                "There was too little free space, so {folder} is moving back to its old disks."
            ),
            opens,
        ),
        None if change["lost"] == true && change["open"] == false => (
            format!("{folder} is moving to the disks that are left."),
            "Its files are kept. It opens again when it's done.",
        ),
        None if change["lost"] == true => (
            format!("{folder} is moving to the disks that are left."),
            "You can open its files. Editing in it comes back when it's done.",
        ),
        None if change["open"] == false => (
            format!("{folder} is closed until its disks are checked."),
            "Editing in it comes back when that is done.",
        ),
        None => (format!("{folder} is moving to other disks."), opens),
    }
}

fn full(e: &crate::operation::Refusal) -> bool {
    e.1.contains("No space left")
}

/// Runs one step of the move after everyone else's disk access, and stops it
/// when the service stops.
fn step(args: &[&str], cancel: &[&str]) -> Result<()> {
    let (done, finished) = mpsc::channel::<()>();
    let result = std::thread::scope(|scope| {
        scope.spawn(move || {
            let mut told = false;
            while let Err(mpsc::RecvTimeoutError::Timeout) =
                finished.recv_timeout(Duration::from_millis(200))
            {
                if !told && stopping() {
                    // Fails until the step has started, or once it ended.
                    told = command("btrfs", cancel).is_ok();
                }
            }
        });
        let result = command("ionice", &[&["-c", "3", "btrfs"], args].concat());
        drop(done);
        result
    });
    require(!stopping(), "the server is stopping")?;
    result.map(drop)
}

fn balance(dir: &str, filters: &[String]) -> Result<()> {
    let mut args = vec!["balance", "start", "-f"];
    args.extend(filters.iter().map(String::as_str));
    args.push(dir);
    step(&args, &["balance", "cancel", dir])
}

/// Repeats a pass while it gets somewhere. What it moves makes room for more.
fn repeat(dir: &str, filters: &[String], left: impl Fn(&Chunk) -> bool) -> Result<()> {
    let count = || -> Result<usize> { Ok(live(dir)?.iter().filter(|c| left(c)).count()) };
    let (mut before, mut tidied) = (count()?, 0);
    while before > 0 {
        let result = balance(dir, filters);
        require(!stopping(), "the server is stopping")?;
        let now = count()?;
        match result {
            Err(e) if full(&e) && now >= before && tidied < 8 => {
                // The groups moved so far can be half empty. Fewer full ones
                // leave room for the rest.
                tidied += 1;
                if balance(dir, &["-dusage=75,limit=4".into()]).is_err() {
                    return Err(e);
                }
            }
            Err(e) if !full(&e) || now >= before => return Err(e),
            Ok(()) if now >= before => return Err(invalid("the files don't move")),
            _ => {}
        }
        before = now;
    }
    Ok(())
}

/// Does what is left of a move. The folder is open, and nobody edits it.
fn carry(mount: &IntentMount, layout: &Layout, job: &DeviceChangeJob) -> Result<()> {
    let goal = Goal::new(layout, job)?;
    let area = &job.area_uuid;
    let dir = &activation::path(&job.pool, area);
    // What an earlier service left paused or running. Fails if there is nothing.
    let _ = command("btrfs", &["balance", "cancel", dir]);
    let has = |lv: &String| -> Result<bool> {
        let real = std::fs::canonicalize(lv).map_err(unavailable)?;
        let text = command("btrfs", &["filesystem", "show", "--raw", dir])?;
        Ok(text.lines().any(|l| {
            let path = l.split_once(" path ").map(|(_, p)| p.trim());
            path.is_some_and(|p| std::fs::canonicalize(p).is_ok_and(|p| p == real))
        }))
    };
    for lv in &goal.add {
        if !has(lv)? {
            command("btrfs", &["device", "add", "-f", lv, dir])?;
        }
    }
    super::failpoint("device-change-after-add")?;
    // Files first: they make the room on the old disks that the rest needs.
    let kinds = [true, false];
    let filters = |data: bool, filter: &str| -> Vec<String> {
        if data {
            vec![format!("-dconvert={}{filter}", goal.data)]
        } else {
            let to = goal.metadata;
            vec![
                format!("-mconvert={to}{filter}"),
                format!("-sconvert={to}{filter}"),
            ]
        }
    };
    if !goal.add.is_empty() {
        let b = job.boundary.ok_or_else(|| invalid("missing boundary"))?;
        for data in kinds {
            let filters = filters(data, &format!(",vrange=0..{b}"));
            let left = |c: &Chunk| c.logical < b && (c.kind == "DATA") == data;
            repeat(dir, &filters, left)?;
        }
    }
    for data in kinds {
        let left = |c: &Chunk| (c.kind == "DATA") == data && !goal.fits(c);
        repeat(dir, &filters(data, ",soft"), left)?;
    }
    let width = goal.members.len();
    if !goal.add.is_empty() && goal.data == "raid0" {
        // Full disks took no part at first. This only spreads files better.
        let narrow = |c: &Chunk| c.profile == "raid0" && c.stripes.len() < width;
        let filters = filters(true, &format!(",stripes=1..{}", width - 1));
        if let Err(e) = repeat(dir, &filters, narrow) {
            require(!stopping(), "the server is stopping")?;
            tracing::info!(pool = %job.pool, %area, %e, "some files are on fewer disks");
        }
    }
    let check = || {
        make_sound(
            dir,
            || keep_errors(mount, layout, job),
            || super::damage::forget(&Journal::pin(mount.clone(), false)?, &job.pool, area),
        )
    };
    if job.lost.is_empty() {
        // The old copies stay until the new ones are known to be good.
        check()?;
    }
    while missing(area)? > 0 {
        let left = missing(area)?;
        step(
            &["device", "remove", "missing", dir],
            &["device", "remove", "cancel", dir],
        )?;
        require(missing(area)? < left, "a lost disk stays on the list")?;
    }
    for lv in &goal.remove {
        if has(lv)? {
            step(
                &["device", "remove", lv, dir],
                &["device", "remove", "cancel", dir],
            )?;
        }
    }
    command("btrfs", &["filesystem", "sync", dir])?;
    check()?;
    super::failpoint("device-change-before-commit")
}

/// Whether no disk of an open folder has failed to read or write. Btrfs calls
/// a move done when one of two copies was written.
pub(super) fn sound(dir: &str) -> bool {
    command("btrfs", &["device", "stats", "-c", dir]).is_ok()
}

impl DeviceChangeJob {
    /// Whether a disk was away since the move last went on.
    pub(super) fn missed_writes(&self) -> bool {
        let problem = self.problem.as_ref();
        problem.is_some_and(|p| p.kind == Trouble::Disk)
    }
}

/// Accepts a disk that is back although the move wrote to the others without
/// it. People could not edit in the meantime, so the others hold the newest
/// state, and the move repairs this one before it goes on.
pub(super) fn rejoin(s: &Store, job: &mut DeviceChangeJob, disk: &str) -> Result<()> {
    if !job.returned.iter().any(|g| g == disk) {
        job.returned.push(disk.to_owned());
    }
    job.problem = Some(Problem {
        at: crate::storage::now(),
        kind: Trouble::Disk,
    });
    record(s, job)
}

fn repair(dir: &str) -> Result<()> {
    step(&["scrub", "start", "-B", dir], &["scrub", "cancel", dir])
}

/// The owner hears of the errors before the disks forget them.
fn keep_errors(mount: &IntentMount, layout: &Layout, job: &DeviceChangeJob) -> Result<()> {
    let (pool, area) = (&job.pool, &job.area_uuid);
    let counts = errors_of(&activation::path(pool, area))?;
    let legs = look(pool, layout, job)?.legs;
    let journal = Journal::pin(mount.clone(), false)?;
    let home = super::damage::Home {
        pool,
        area,
        layout,
        root: &activation::path(pool, area),
    };
    super::damage::accept_new(&journal, &home, counts, |devid| {
        let mut legs = legs.iter();
        legs.find(|(_, d)| d.devid == devid)
            .map(|(id, _)| id.clone())
    })
}

/// Repairs what a disk missed, then reads everything once more. The errors are
/// only forgotten after the repair, so a power cut can't hide them.
pub(super) fn make_sound(
    dir: &str,
    keep: impl Fn() -> Result<()>,
    forget: impl Fn() -> Result<()>,
) -> Result<()> {
    if sound(dir) {
        return forget();
    }
    repair(dir)?;
    let errors = command("btrfs", &["device", "stats", dir])?;
    tracing::warn!(%errors, "disk errors after repairing a moved folder");
    keep()?;
    command("btrfs", &["device", "stats", "-z", dir])?;
    forget()?;
    repair(dir)?;
    require(sound(dir), "a disk of the folder has errors")
}

/// Brings an open move to its end. The caller holds the pool.
pub(super) fn finish(mount: &IntentMount, pool: &str) -> Result<()> {
    let _running = Running::new(pool)?;
    loop {
        let (layout, mut job) = {
            let mut s = Store::open_wait(mount.clone(), STORE_WAIT)?;
            require(!stopping(), "the server is stopping")?;
            let Some(mut job) = open_job(&s, pool)? else {
                return Ok(());
            };
            let dir = activation::path(pool, &job.area_uuid);
            if job.phase == DeviceChangePhase::Prepared || !ready(&job)? {
                // Settles what a cut left half done.
                let opened = if Cohort::lookup_all(pool).is_empty() {
                    s.activate(pool, false).map(drop)
                } else {
                    // Other folders are open for editing.
                    s.verified_layout(pool).and_then(|mut layout| {
                        if job.phase == DeviceChangePhase::Prepared {
                            return s.settle_device_change(pool, &mut layout).map(drop);
                        }
                        self::open(pool, &layout, &job, false, false)
                    })
                };
                let Some(still) = open_job(&s, pool)? else {
                    return opened;
                };
                job = still;
                if job.phase == DeviceChangePhase::Prepared || !ready(&job)? {
                    stop(&s, &mut job, Trouble::Disk)?;
                    opened?;
                    return Err(unavailable("a disk of the folder is unreadable"));
                }
            }
            // Missed writes stay on record until they are repaired.
            let over = job.problem.is_some() && !job.missed_writes();
            if over {
                job.problem = None;
            }
            if job.boundary.is_none() {
                job.boundary = Some(end(&live(&dir)?));
                record(&s, &job)?;
            } else if over {
                record(&s, &job)?;
            }
            (s.verified_layout(pool)?, job)
        };
        let dir = activation::path(pool, &job.area_uuid);
        let carried = if !job.missed_writes() {
            carry(mount, &layout, &job)
        } else if job.lost.is_empty() {
            repair(&dir).and_then(|()| carry(mount, &layout, &job))
        } else {
            // Everything needs its second copy before a repair can use it.
            carry(mount, &layout, &job).and_then(|()| repair(&dir))
        };
        require(!stopping(), "the server is stopping")?;
        let mut s = Store::open_wait(mount.clone(), STORE_WAIT)?;
        match carried {
            Ok(()) => {
                if job.missed_writes() {
                    job.problem = None;
                    job.returned.clear();
                    record(&s, &job)?;
                }
                let mut layout = s.verified_layout(pool)?;
                if let Some(mut job) = s.settle_device_change(pool, &mut layout)? {
                    // The end can't be recorded without every disk of the pool.
                    let kind = match s.loss_epoch(pool)? {
                        Some(_) => Trouble::Disk,
                        None => Trouble::Failed,
                    };
                    stop(&s, &mut job, kind)?;
                    return Err(invalid("the moved files did not verify"));
                }
                activation::read_ahead(&s.journal, pool, &layout);
                if !job.lost.is_empty() && Cohort::lookup_all(pool).is_empty() {
                    // The lost disk kept the whole pool read-only.
                    s.after_repair(pool)?;
                }
                return require(!job.undo, NO_ROOM);
            }
            Err(e)
                if full(&e) && !job.undo && job.lost.is_empty() && job.removed_lvs.is_empty() =>
            {
                tracing::warn!(pool, area = %job.area_uuid, "too little room to move a folder's files, going back");
                job.undo = true;
                record(&s, &job)?;
            }
            Err(e) => {
                let kind = if !ready(&job).unwrap_or(false) {
                    Trouble::Disk
                } else if full(&e) {
                    Trouble::Space
                } else {
                    Trouble::Failed
                };
                stop(&s, &mut job, kind)?;
                if kind == Trouble::Space && !job.lost.is_empty() {
                    // The folder asks for a new disk instead.
                    let layout = s.verified_layout(pool)?;
                    if super::placement::copies(area_of(&layout, &job)?.preset) > 1 {
                        super::readiness::stop_pool(pool)?;
                        Cohort::retire_all(pool, &mut s)?;
                        s.activate(pool, false)?;
                    }
                }
                return Err(e);
            }
        }
    }
}

fn stop(s: &Store, job: &mut DeviceChangeJob, kind: Trouble) -> Result<()> {
    TRIED.lock().map_err(unavailable)?.insert(job.pool.clone());
    job.problem = Some(Problem {
        at: crate::storage::now(),
        kind,
    });
    record(s, job)
}

/// Pools whose move was tried since the service started. A restart is a new
/// chance, for example with a cable plugged in again.
static TRIED: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());

/// Goes on with every move that a power cut or a restart stopped.
pub(super) fn resume_all(mount: &IntentMount) -> Result<()> {
    let s = Store::open_wait(mount.clone(), Duration::from_secs(30))?;
    let now = crate::storage::now();
    for pool in s.enrolled_pools()? {
        let waits = || -> Result<bool> {
            let Some(job) = open_job(&s, &pool)? else {
                return Ok(false);
            };
            // The end is recorded on every disk of the pool.
            if s.member_gone(&pool)? {
                return Ok(false);
            }
            let h = s.history(&pool)?;
            if h.destroyed {
                return Ok(false);
            }
            // A folder that opened again has its disk back.
            let back = |p: &Problem| p.kind == Trouble::Disk && ready(&job).unwrap_or(false);
            let rests = job
                .problem
                .as_ref()
                .is_some_and(|p| p.rests(now) && !back(p));
            let tried = TRIED.lock().map_err(unavailable)?.contains(&pool);
            // Editing in the other folders comes back first.
            let layout = s.verified_layout(&pool)?;
            Ok(!super::pool_busy(&pool)
                && (layout.unverified_homes().is_empty() || !Cohort::lookup_all(&pool).is_empty())
                && !(tried && rests)
                && h.settled()
                && s.pending_job(&pool)?.is_none())
        };
        match waits() {
            Ok(false) => continue,
            Ok(true) => {}
            Err(e) => {
                tracing::warn!(%pool, %e, "interrupted move of files can't go on");
                continue;
            }
        }
        TRIED.lock().map_err(unavailable)?.insert(pool.clone());
        let mount = mount.clone();
        std::thread::Builder::new()
            .name("pool-move".into())
            .spawn(move || {
                let result = super::acquire_pool_lease(&pool, OWNER)
                    .and_then(|_lease| finish(&mount, &pool));
                match result {
                    Ok(()) => tracing::info!(%pool, "interrupted move of files settled"),
                    Err(e) => tracing::warn!(%pool, %e, "move of files stopped"),
                }
            })
            .map_err(unavailable)?;
    }
    Ok(())
}

#[test]
fn a_move_is_only_done_once_nothing_is_left_below_the_boundary() {
    use super::live_change::spread;
    use super::policy::PresetTemplate;
    let members = [1, 2, 3].map(super::tests::member);
    let ids = members.clone().map(|m| m.records_guid);
    let area = "00000000-0000-0000-0000-0000000000aa";
    let fast = LayoutPolicy::from_template(PresetTemplate::Fast);
    let layout = Layout {
        name: "p".into(),
        members: members.to_vec(),
        retired: vec![],
        areas: vec![Area {
            fs_uuid: area.into(),
            preset: enzimos_server_protocol::SmartPreset::Fast,
            legs: ids[..2].to_vec(),
            devices: BTreeMap::new(),
            policy: Some(fast.clone()),
            exclusive_folder: None,
        }],
        folders: vec![],
        writers_active: None,
        active_writer_homes: Default::default(),
        parity_sets: vec![],
        fast_mirrors: vec![],
        cache_attachments: vec![],
        local: Default::default(),
    };
    let mut job = DeviceChangeJob {
        job_id: String::new(),
        base_txid: String::new(),
        base_digest: String::new(),
        pool: String::new(),
        folder_id: String::new(),
        area_uuid: area.into(),
        target_policy: LayoutPolicy {
            recipe: spread(&fast.recipe, 3),
            scope: DiskScope::Exact {
                members: ids.iter().cloned().collect(),
            },
            ..fast
        },
        target_members: ids.to_vec(),
        added_lvs: vec![],
        removed_lvs: vec![],
        phase: DeviceChangePhase::Mutating,
        decision_txid: None,
        boundary: Some(300),
        undo: false,
        problem: None,
        returned: vec![],
        lost: vec![],
    };
    let found = |legs: usize, metadata: &str, from: u64| Found {
        legs: (1..=legs as u64)
            .map(|devid| {
                let device = Device {
                    devid,
                    uuid: String::new(),
                    bytes: 1,
                };
                (ids[devid as usize - 1].clone(), device)
            })
            .collect(),
        paths: vec![],
        absent: BTreeMap::new(),
        chunks: [
            ("SYSTEM", metadata),
            ("METADATA", metadata),
            ("DATA", "raid0"),
        ]
        .into_iter()
        .zip(0..)
        .map(|((kind, profile), n)| Chunk {
            kind: kind.into(),
            profile: profile.into(),
            stripes: vec![(1, 0)],
            length: 100,
            logical: from + n * 100,
        })
        .collect(),
        tree: String::new(),
        source: String::new(),
    };
    let stage = |job: &DeviceChangeJob, f: Found| f.stage(&layout, job).unwrap();
    assert_eq!(stage(&job, found(2, "raid1", 0)), Stage::Before);
    assert_eq!(stage(&job, found(3, "raid1", 0)), Stage::Midway);
    // Files that still have to move look the same as those that have.
    assert_eq!(stage(&job, found(3, "raid1c3", 200)), Stage::Midway);
    assert_eq!(stage(&job, found(3, "raid1c3", 300)), Stage::Done);
    let mut absent = found(3, "raid1c3", 300);
    absent.absent.insert(4, String::new());
    assert_eq!(stage(&job, absent), Stage::Midway);
    job.undo = true;
    assert_eq!(stage(&job, found(3, "raid1c3", 300)), Stage::Midway);
    assert_eq!(stage(&job, found(2, "raid1", 400)), Stage::Before);

    let lost = BTreeSet::from([&ids[2]]);
    job.boundary = None;
    assert!(survives(&layout.areas[0], &job, &lost));
    // The disk that would stay is not repaired yet.
    job.returned = vec![ids[0].clone()];
    assert!(!survives(&layout.areas[0], &job, &lost));
}

#[test]
fn after_a_loss_files_only_stay_where_every_part_is_left_and_fits() {
    let chunk = |profile: &str, on: &[u64]| Chunk {
        kind: "DATA".into(),
        profile: profile.into(),
        stripes: on.iter().map(|id| (*id, 0)).collect(),
        length: 1,
        logical: 0,
    };
    let readable = |chunks| {
        let found = Found {
            legs: BTreeMap::new(),
            paths: vec![],
            absent: BTreeMap::from([(3, String::new())]),
            chunks,
            tree: String::new(),
            source: String::new(),
        };
        found.readable().unwrap_or(false)
    };
    assert!(readable(vec![
        chunk("raid1", &[1, 3]),
        chunk("raid0", &[1, 2])
    ]));
    assert!(!readable(vec![
        chunk("raid1", &[1, 3]),
        chunk("raid0", &[2, 3])
    ]));
    assert!(!readable(vec![chunk("single", &[3])]));
    assert!(!readable(vec![chunk("raid5", &[1, 2])]));

    let gb = 1 << 30;
    let disks = [12 * gb, 12 * gb, 7 * gb];
    assert!(holds(&disks, 2, 12 * gb, gb / 10));
    assert!(!holds(&disks, 2, 13 * gb, 0));
    assert!(holds(&disks, 3, 5 * gb, 0));
    assert!(!holds(&disks, 3, 5 * gb, gb));
    assert!(!holds(&disks[..1], 2, 0, 0));
    let df = "Data, RAID1: total=8, used=5\nMetadata, RAID1: total=4, used=2\nGlobalReserve, single: total=9, used=9\n";
    assert_eq!(used(df).unwrap(), (5, 2));
}
