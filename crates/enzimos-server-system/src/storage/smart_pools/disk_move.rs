//! Carries the files of a folder over to other disks. This takes hours, and a
//! power cut can stop it anywhere. What is left is read from the disks, so it
//! can always go on, and every step can be repeated.
use super::activation::{self, VerifiedArea, lv_path};
use super::health::{self, Chunk};
use super::linux::{command, mounted};
use super::live_change::{DeviceChangeJob, DeviceChangePhase, parse_chunk_tree_dev_items};
use super::pool_check::STORE_WAIT;
use super::records::Device;
use super::store::IntentMount;
use super::writers::cohort::{Cohort, stopping};
use super::{Area, Layout, Member, Result, Store, invalid, provision, require, unavailable};
use enzimos_server_protocol::{Salvage, SmartArea};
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

fn end(chunks: &[Chunk]) -> u64 {
    let ends = chunks.iter().map(|c| c.logical.saturating_add(c.length));
    ends.max().unwrap_or(0)
}

/// What the disks themselves say about a move.
struct Found {
    legs: BTreeMap<String, Device>,
    paths: Vec<String>,
    /// Listed in the filesystem, but on none of the disks.
    absent: BTreeSet<u64>,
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
    let tree = command(
        "btrfs",
        &["inspect-internal", "dump-tree", "-t", "chunk", &source],
    )?;
    let chunks = health::parse(&tree)?;
    let listed = parse_chunk_tree_dev_items(&tree)?;
    require(
        chunks
            .iter()
            .flat_map(|c| &c.stripes)
            .all(|(id, _)| listed.contains_key(id)),
        "unknown stripe",
    )?;
    let (mut legs, mut paths, mut absent) = (BTreeMap::new(), Vec::new(), BTreeSet::new());
    for (devid, uuid) in listed {
        match seen.remove(&uuid) {
            Some((id, device, lv)) if device.devid == devid => {
                legs.insert(id, device);
                paths.push(lv);
            }
            _ => {
                absent.insert(devid);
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
    let used = |c: &Chunk| c.stripes.iter().any(|(id, _)| found.absent.contains(id));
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
        .iter()
        .try_for_each(|_| command("btrfs", &["device", "remove", "missing", &dir]).map(drop));
    super::guard::verified_unmount(&dir, &area.fs_uuid)?;
    removed?;
    tracing::info!(pool, area = %area.fs_uuid, "took a new disk off the list that a power cut left empty");
    Ok(true)
}

/// How far a move got. Takes an empty new disk off the list first.
pub(super) fn stage(pool: &str, layout: &Layout, job: &DeviceChangeJob) -> Result<Stage> {
    let mut found = look(pool, layout, job)?;
    if !found.absent.is_empty() && drop_unwritten(pool, layout, job, &found)? {
        found = look(pool, layout, job)?;
    }
    found.stage(layout, job)
}

fn prepare(dir: &str) -> Result<()> {
    activation::private_dir(dir)?;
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
    require(found.absent.is_empty(), "a disk of the folder is missing")?;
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
        let view = found.view(area);
        if recovered {
            super::overlay::mount(&view.paths, &dir, &area.fs_uuid)?;
        } else if rescue {
            view.mount("ro,rescue=nologreplay,nodev,nosuid,noexec,subvolid=5", &dir)?;
        } else {
            view.mount("rw,nodev,nosuid,noexec,subvolid=5", &dir)?;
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
    let percent = job.boundary.filter(|_| !job.undo).and_then(|b| {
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
    serde_json::json!({
        "area": job.area_uuid,
        "folder": folder.map(|f| &f.name),
        "undo": job.undo,
        "open": chunks.is_some(),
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
fn carry(layout: &Layout, job: &DeviceChangeJob) -> Result<()> {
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
    // The old copies stay until the new ones are known to be good.
    make_sound(dir)?;
    for lv in &goal.remove {
        if has(lv)? {
            step(
                &["device", "remove", lv, dir],
                &["device", "remove", "cancel", dir],
            )?;
        }
    }
    command("btrfs", &["filesystem", "sync", dir])?;
    make_sound(dir)?;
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
pub(super) fn rejoin(s: &Store, job: &mut DeviceChangeJob) -> Result<()> {
    job.problem = Some(Problem {
        at: crate::storage::now(),
        kind: Trouble::Disk,
    });
    record(s, job)
}

fn repair(dir: &str) -> Result<()> {
    step(&["scrub", "start", "-B", dir], &["scrub", "cancel", dir])
}

/// Repairs what a disk missed, then reads everything once more. The errors are
/// only forgotten after the repair, so a power cut can't hide them.
fn make_sound(dir: &str) -> Result<()> {
    if sound(dir) {
        return Ok(());
    }
    repair(dir)?;
    command("btrfs", &["device", "stats", "-z", dir])?;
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
        let carried = if job.missed_writes() {
            repair(&activation::path(pool, &job.area_uuid)).and_then(|()| carry(&layout, &job))
        } else {
            carry(&layout, &job)
        };
        require(!stopping(), "the server is stopping")?;
        let mut s = Store::open_wait(mount.clone(), STORE_WAIT)?;
        match carried {
            Ok(()) => {
                if job.missed_writes() {
                    job.problem = None;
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
                return require(!job.undo, NO_ROOM);
            }
            Err(e) if full(&e) && !job.undo && job.removed_lvs.is_empty() => {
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
                && !h.destroyed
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
    use super::policy::{DiskScope, LayoutPolicy, PresetTemplate};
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
        absent: BTreeSet::new(),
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
    absent.absent.insert(4);
    assert_eq!(stage(&job, absent), Stage::Midway);
    job.undo = true;
    assert_eq!(stage(&job, found(3, "raid1c3", 300)), Stage::Midway);
    assert_eq!(stage(&job, found(2, "raid1", 400)), Stage::Before);
}
