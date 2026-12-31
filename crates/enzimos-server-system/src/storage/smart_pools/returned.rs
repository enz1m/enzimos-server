//! Retired disks with the only copy of a folder or newer mirror files. A disk is
//! only ever read, through a volatile overlay, until the owner lets it go.
use super::journal::Journal;
use super::linux::{command, lvm};
use super::ssd_tier::{FastMirrorRecord, NewerCopy, newer_copy, newer_copy_path};
use super::{Layout, Member, RecordDisk, Result, Store, invalid, require, unavailable};
use crate::storage::silent::gone;
use enzimos_server_protocol::{DiskRole, StorageDisk};
use rustix::fs::{AtFlags, FileType, Mode, OFlags};
use rustix::io::Errno;
use serde_json::{Value, json};
use std::cell::OnceCell;
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{CStr, CString};
use std::io::{Read, Write};
use std::os::fd::{AsFd, OwnedFd};
use std::path::Path;
use std::rc::Rc;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};

/// Room that stays free in the folder.
const RESERVE: u64 = 512 << 20;
const TEMP: &str = ".enzimos-recovering";

fn connected(m: &Member) -> bool {
    !gone(format!("/dev/disk/by-partuuid/{}", m.records_guid))
}

/// Every disk that holds the newer files is there again.
pub(super) fn is_back(copy: &NewerCopy) -> bool {
    copy.disks.iter().all(connected)
}

fn named(m: &Member) -> String {
    format!("{} {}", m.disk.model, m.disk.serial)
}

fn find<'a>(
    j: &Journal,
    pool: &str,
    layout: &'a Layout,
    params: &Value,
) -> Result<(&'a FastMirrorRecord, NewerCopy)> {
    let fm = layout
        .fast_mirrors
        .iter()
        .find(|fm| params["homeId"] == fm.home_id)
        .ok_or_else(|| invalid("unknown FastMirror home"))?;
    let copy = newer_copy(pool, &fm.home_id, &layout.members, j)?
        .ok_or_else(|| invalid("this folder has no newer files on record"))?;
    require(is_back(&copy), "Connect the disk first")?;
    Ok((fm, copy))
}

pub(super) fn review(j: &Journal, pool: &str, layout: &Layout, params: &Value) -> Result<()> {
    let (_, copy) = find(j, pool, layout, params)?;
    if params["action"] == "release-newer-files" {
        require(
            params["acceptLoss"] == true,
            &format!(
                "Confirm that the newer files of {} on this disk are no longer needed.",
                copy.folders.join(", ")
            ),
        )?;
    }
    Ok(())
}

/// Lets the disk go. It can then be erased like any other old disk.
pub(super) fn release(j: &Journal, pool: &str, layout: &Layout, params: &Value) -> Result<()> {
    let (fm, _) = find(j, pool, layout, params)?;
    forget(j, pool, &fm.home_id)
}

fn forget(j: &Journal, pool: &str, home_id: &str) -> Result<()> {
    j.replace(&newer_copy_path(pool, home_id), &None::<NewerCopy>)
}

/// Why a disk of `Store::left_before` is not erased.
pub(crate) const LEFT_BEFORE: &str = "may hold newer files than the pool, so it is not erased";

/// Whether one of these disks, which left this pool, still has its old records.
pub(super) fn still_holds(d: &StorageDisk, l: &Layout, before: &BTreeMap<String, String>) -> bool {
    let mut records = l.retired.iter().filter(|m| m.disk.id == d.disk.id);
    records.any(|m| before.contains_key(&m.records_guid))
        && matches!(d.role, DiskRole::InUse { .. })
}

/// Whether a disk that left this pool still holds what the pool wrote on it, or
/// nothing at all. Another computer or a virtual machine may have used it since.
pub(super) fn still_ours(s: &Store, pool: &str, d: &StorageDisk, l: &Layout) -> bool {
    matches!(d.role, DiskRole::Empty)
        || matches_disk(pool, &d.disk.id, &d.by_id, l, true)
        || cut_off(s, pool, &d.disk.id, &d.by_id)
}

/// Whether adding this disk again was cut off after it had been erased, and
/// nothing else was written to it since.
pub(super) fn cut_off(s: &Store, pool: &str, id: &str, path: &str) -> bool {
    let Ok((_, given_up)) = s.disk_jobs(pool) else {
        return false;
    };
    let mut new = given_up.iter().filter(|m| m.disk.id == id).peekable();
    new.peek().is_some()
        && listed(path).is_some_and(|now| {
            new.any(|m| {
                holds_member(pool, &now, m) || only_parts(&now, m) || orphan(pool, &now, m, path)
            })
        })
}

// Power failed between pvcreate and vgcreate on this cancelled addition.
fn orphan(pool: &str, now: &Value, m: &Member, path: &str) -> bool {
    if m.luks.is_some() || !partitions_match(now, m) || m.disk.by_id != path || !m.original_parent()
    {
        return false;
    }
    matches!(super::linux::has_group(pool, m), Ok(false))
}

fn only_parts(now: &Value, m: &Member) -> bool {
    let blank =
        |v: &Value| v.get("fstype") == Some(&Value::Null) && v.get("uuid") == Some(&Value::Null);
    now["pttype"] == "gpt"
        && now["children"].as_array().is_some_and(|parts| {
            parts.len() == 2
                && parts.iter().all(blank)
                && [&m.records_guid, &m.data_guid]
                    .iter()
                    .all(|id| parts.iter().any(|p| p["partuuid"] == **id))
        })
}

pub(super) fn listed(path: &str) -> Option<Value> {
    let columns = "PTTYPE,FSTYPE,UUID,PARTUUID";
    let args = ["--json", "--tree", "--output", columns, path];
    let listing = crate::storage::silent::run("lsblk", &args)?;
    let mut listing: Value = serde_json::from_str(&listing).ok()?;
    Some(listing["blockdevices"][0].take())
}

pub(super) fn matches_disk(
    pool: &str,
    id: &str,
    path: &str,
    l: &Layout,
    allow_blank: bool,
) -> bool {
    listed(path).is_some_and(|now| {
        if allow_blank && is_blank(&now) {
            return true;
        }
        l.retired.iter().filter(|m| m.disk.id == id).any(|m| {
            // The report reads by PARTUUID. Check that it resolves to this disk.
            (m.luks.is_some()
                || crate::storage::erase::verify_partition(&super::crypto::raw(m), path, 2).is_ok())
                && holds_member(pool, &now, m)
        })
    })
}

fn is_blank(now: &Value) -> bool {
    now.get("pttype") == Some(&Value::Null)
        && now.get("fstype") == Some(&Value::Null)
        && now.get("uuid") == Some(&Value::Null)
        && now["children"].is_null()
}

/// Both partitions, and in the second the volume that the pool made there.
pub(super) fn holds_member(pool: &str, now: &Value, m: &Member) -> bool {
    partitions_match(now, m)
        // A PV can join another group without changing its UUID. A locked
        // container exposes only its LUKS identity.
        && (m.luks.is_some() || super::provision::report(pool, m).is_ok())
}

fn partitions_match(now: &Value, m: &Member) -> bool {
    let Some(parts) = now["children"].as_array() else {
        return false;
    };
    // A former member can keep its partition IDs even after someone reuses it.
    if parts.len() != 2 || now["pttype"] != "gpt" || now.get("fstype") != Some(&Value::Null) {
        return false;
    }
    let part = |id: &str| parts.iter().find(|p| p["partuuid"] == id);
    let (kind, id) = match &m.luks {
        Some(c) => ("crypto_LUKS", &c.uuid),
        None => ("LVM2_member", &m.pv_uuid),
    };
    part(&m.records_guid).is_some_and(|p| {
        p.get("fstype") == Some(&Value::Null) && p.get("uuid") == Some(&Value::Null)
    }) && part(&m.data_guid).is_some_and(|p| p["fstype"] == kind && p["uuid"] == *id)
}

impl Store {
    /// Disks that an imported pool went on without on its previous server, and
    /// the name of that pool. Only that server knew whether they hold newer
    /// files.
    pub(crate) fn left_before(&self) -> Result<BTreeMap<String, String>> {
        let mut disks = BTreeMap::new();
        for pool in self.enrolled_pools()? {
            let h = self.history(&pool)?;
            self.collect_left_before(&h, &mut disks)?;
        }
        Ok(disks)
    }

    pub(super) fn collect_left_before(
        &self,
        h: &super::store::History,
        disks: &mut BTreeMap<String, String>,
    ) -> Result<()> {
        if let Some(origin) = h.origin.as_ref().filter(|_| !h.destroyed) {
            let name = self.pool_name(&h.pool)?;
            for m in &origin.retired {
                disks.insert(m.records_guid.clone(), name.clone());
            }
        }
        Ok(())
    }

    /// Leaves out the disks with newer files that the owner has not let go.
    /// They must not be erased or used for anything else.
    pub(super) fn erasable(&self, pool: &str, released: Vec<String>) -> Vec<String> {
        if released.is_empty() {
            return released;
        }
        let kept = (|| {
            let layout = self.verified_layout(pool)?;
            let mut kept = BTreeSet::new();
            for fm in &layout.fast_mirrors {
                if let Some(copy) = newer_copy(pool, &fm.home_id, &layout.members, &self.journal)? {
                    kept.extend(copy.disks.into_iter().map(|m| m.records_guid));
                }
            }
            Ok::<_, super::Refusal>(kept)
        })();
        match kept {
            Ok(kept) => released
                .into_iter()
                .filter(|id| !kept.contains(id))
                .collect(),
            Err(e) => {
                tracing::warn!(pool, %e, "old disks of this pool can't be erased now");
                vec![]
            }
        }
    }
}

pub(super) fn allow_share(pool: &str, folder: &Value) -> Result<()> {
    require(
        !RUNNING
            .lock()
            .map_err(unavailable)?
            .values()
            .any(|r| r.to == pool && folder == &r.destination),
        "This folder is receiving files. Cancel the copy or wait for it to finish before changing sharing.",
    )
}

struct Running {
    to: String,
    destination: String,
    folder: String,
    id: String,
    stop: Arc<AtomicBool>,
}
static RUNNING: Mutex<BTreeMap<String, Running>> = Mutex::new(BTreeMap::new());
pub(crate) fn copying_folder(pool: &str) -> bool {
    RUNNING.lock().is_ok_and(|jobs| jobs.contains_key(pool))
}

struct Copying<'a>(&'a str);
impl Drop for Copying<'_> {
    fn drop(&mut self) {
        RUNNING
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(self.0);
    }
}

pub(super) fn cancel(pool: &str, params: &Value, apply: bool) -> Result<Value> {
    let running = RUNNING.lock().map_err(unavailable)?;
    let job = running
        .get(pool)
        .filter(|r| params["copy"] == r.id)
        .ok_or_else(|| invalid("This copy has already stopped."))?;
    if apply {
        job.stop.store(true, Ordering::Relaxed);
    }
    Ok(json!({"params":params}))
}

fn source<'a>(l: &'a Layout, f: &super::Folder) -> Option<(&'a super::Area, &'a Member)> {
    let a = l.areas.iter().find(|a| a.fs_uuid == f.area)?;
    let [leg] = a.legs.as_slice() else {
        return None;
    };
    let m = l.retired.iter().find(|m| &m.records_guid == leg)?;
    (a.preset == enzimos_server_protocol::SmartPreset::Fast
        && a.exclusive_folder.as_ref() == Some(&f.id)
        && f.retained_until.is_none()
        && f.retained_from.is_none()
        && a.devices.len() == 1
        && a.devices.contains_key(leg)
        && l.caches(&f.area).next().is_none()
        && !l.local.damaged.contains(&f.area)
        && !l.members.iter().any(|other| other.disk.id == m.disk.id))
    .then_some((a, m))
}

fn check_source(
    s: &Store,
    pool: &str,
    f: &super::Folder,
    a: &super::Area,
    m: &Member,
) -> Result<()> {
    let h = s.history(pool)?;
    let mismatch = "This disk no longer matches the folder. Keep the disk and do not erase it.";
    require(
        h.settled() && !h.destroyed && h.head.as_ref().is_some_and(|d| d.kept().any(|k| k == m)),
        mismatch,
    )?;
    super::activation::check_inventory(std::slice::from_ref(m))?;
    let alone = !s.journal.looks();
    let disk = RecordDisk::in_time(m.clone(), Some(s.journal.patience()), false, alone)?;
    require(
        super::assembly::inspect(&h, &disk)?.state == super::MemberState::Stale,
        mismatch,
    )?;
    let mut latest: Option<(usize, Box<super::media::Header>)> = None;
    for i in 0..2 {
        if let super::media::Slot::Valid(header) = disk.slot(i)?
            && header.decided
            && h.decided(&header.revision)
            && latest
                .as_ref()
                .is_none_or(|(_, old)| old.revision.generation < header.revision.generation)
        {
            latest = Some((i, header));
        }
    }
    let (i, header) = latest.ok_or_else(|| invalid(mismatch))?;
    let bytes = disk.body(i, &header)?;
    require(
        header.disk == *m && super::records::digest(&bytes) == header.revision.digest,
        mismatch,
    )?;
    let old: Layout = super::records::decode(&bytes)?;
    require(
        old.members.contains(m)
            && old.areas.contains(a)
            && old.folders.iter().any(|p| {
                p.id == f.id
                    && p.area == f.area
                    && p.subvolume_id == f.subvolume_id
                    && p.subvolume_uuid == f.subvolume_uuid
                    && p.retained_until.is_none()
            })
            && old.caches(&f.area).next().is_none(),
        mismatch,
    )
}

pub(super) fn recovery(s: &Store, pool: &str, l: &Layout, f: &super::Folder) -> Option<Value> {
    let (a, m) = source(l, f)?;
    let running = RUNNING
        .lock()
        .ok()?
        .get(pool)
        .filter(|r| r.folder == f.id)
        .map(|r| r.id.clone());
    if running.is_none() && !connected(m) {
        return gone(&m.disk.by_id)
            .then(|| json!({"disk":named(m),"connected":false,"encrypted":m.luks.is_some()}));
    }
    if running.is_none() {
        check_source(s, pool, f, a, m).ok()?;
        if let Some(reason) = super::crypto::retired_key(&s.journal, pool, m).ok()? {
            return Some(json!({"disk":named(m),"connected":true,"key":reason}));
        }
    }
    Some(json!({"disk":named(m),"connected":true,"copy":running}))
}

fn destination(pool: &str, l: &Layout, f: &super::Folder, recipient: &str) -> Result<OwnedFd> {
    require(
        f.retained_until.is_none()
            && !l.home_degraded(&f.area)
            && super::readiness::publication(pool, &l.name, f)?
                .1
                .iter()
                .any(|name| name == recipient),
        "Choose a shared folder where you can save files.",
    )?;
    super::activation::home_writable(pool, l, &f.area)?;
    let root = super::writers::home_mount_path(pool, l, &f.area)?;
    let path = format!("{root}/f{}", f.id);
    require(
        super::folders::check(&path, f)?,
        "The destination folder changed.",
    )?;
    open_root(&path)
}

fn available(folder: &OwnedFd, area: &str) -> Result<u64> {
    let v = rustix::fs::fstatvfs(folder).map_err(unavailable)?;
    let free = v
        .f_bavail
        .saturating_mul(v.f_frsize)
        .min(super::keep::left(area));
    Ok(free)
}

pub(super) fn survivor<'a>(l: &'a Layout, a: &super::Area) -> Option<&'a Member> {
    let area = &a.fs_uuid;
    let mut live = l
        .members
        .iter()
        .filter(|m| a.legs.contains(&m.records_guid));
    let m = live.next()?;
    (live.next().is_none()
        && a.preset == enzimos_server_protocol::SmartPreset::Safe
        && l.home_given_up(area)
        && !l.home_held(area)
        && !l.local.outdated.contains(area)
        && l.caches(area).next().is_none()
        && super::discard::back(l, a).is_ok_and(|back| back.is_empty()))
    .then_some(m)
}

pub(super) fn survivor_offer(pool: &str, m: &Member, f: &super::Folder) -> Value {
    let copy = RUNNING.lock().ok().and_then(|jobs| {
        jobs.get(pool)
            .filter(|r| r.folder == f.id)
            .map(|r| r.id.clone())
    });
    json!({"disk":named(m),"connected":true,"copy":copy})
}

fn receipt(pool: &str, f: &super::Folder) -> String {
    format!("pools/{pool}/copied-{}", f.id)
}

pub(super) fn copied(j: &Journal, pool: &str, l: &Layout) -> BTreeSet<String> {
    l.folders
        .iter()
        .filter(|f| {
            let Some(m) = l
                .areas
                .iter()
                .find(|a| a.fs_uuid == f.area)
                .and_then(|a| survivor(l, a))
            else {
                return false;
            };
            let path = receipt(pool, f);
            j.exists(&path).unwrap_or(false)
                && j.single::<(String, String, String)>(&path)
                    .is_ok_and(|(area, uuid, disk)| {
                        area == f.area && uuid == f.subvolume_uuid && disk == m.records_guid
                    })
        })
        .map(|f| f.id.clone())
        .collect()
}

fn release_survivor(pool: &str) -> Result<()> {
    let name = format!("ez-survivor-{pool}");
    if !Path::new(&format!("/dev/mapper/{name}"))
        .try_exists()
        .map_err(unavailable)?
    {
        return Ok(());
    }
    require(
        command(
            "dmsetup",
            &["info", "-c", "--noheadings", "-o", "uuid", &name],
        )?
        .trim()
            == name,
        "unexpected recovery mapping",
    )?;
    super::guard::verified_dm_remove_deferred(&name, "ez-survivor-", Some("linear"))
}

// Only the open directory leaves the private mount namespace. Closing it also
// releases the deferred mapping, even if the service stops during the copy.
fn open_survivor(pool: &str, f: &super::Folder, origin: &str) -> Result<OwnedFd> {
    let name = format!("ez-survivor-{pool}");
    let path = format!("/dev/mapper/{name}");
    let dir = format!("/run/enzimos-server/returned/{name}");
    super::activation::private_dir(&dir)?;
    let sectors = command("blockdev", &["--getsz", origin])?
        .trim()
        .parse::<u64>()
        .map_err(invalid)?;
    command(
        "dmsetup",
        &[
            "create",
            &name,
            "--uuid",
            &name,
            "--readonly",
            "--table",
            &format!("0 {sectors} linear {origin} 0"),
        ],
    )?;
    let result = std::thread::scope(|scope| {
        scope
            .spawn(|| survivor_root(f, origin, &path, &dir))
            .join()
            .map_err(|_| invalid("recovery mount stopped"))
    });
    release_survivor(pool)?;
    result?
}

fn survivor_root(f: &super::Folder, origin: &str, path: &str, dir: &str) -> Result<OwnedFd> {
    nix::sched::unshare(nix::sched::CloneFlags::CLONE_NEWNS).map_err(unavailable)?;
    command("mount", &["--make-rprivate", "/"])?;
    super::guard::verify_backing(path, origin)?;
    require(
        command("blockdev", &["--getro", path])?.trim() == "1",
        "recovery mapping is writable",
    )?;
    command("btrfs", &["device", "scan", "--forget", origin])?;
    command(
        "mount",
        &[
            "-t",
            "btrfs",
            "-o",
            "ro,degraded,rescue=nologreplay,skip_balance,nodev,nosuid,noexec,subvolid=5",
            path,
            dir,
        ],
    )?;
    let devices =
        std::fs::read_dir(format!("/sys/fs/btrfs/{}/devices", f.area)).map_err(unavailable)?;
    let found = devices
        .map(|d| d.and_then(|e| e.path().canonicalize()))
        .collect::<std::io::Result<Vec<_>>>()
        .map_err(unavailable)?;
    let mapped = std::fs::canonicalize(path).map_err(unavailable)?;
    let device = mapped
        .file_name()
        .ok_or_else(|| invalid("missing mapping"))?;
    let expected = Path::new("/sys/class/block")
        .join(device)
        .canonicalize()
        .map_err(unavailable)?;
    let root = format!("{dir}/f{}", f.id);
    require(
        super::linux::mounted(dir, &f.area, 5)?
            && super::activation::option(dir, "ro")?
            && found == [expected]
            && super::folders::check(&root, f)?,
        "The surviving disk no longer matches this folder.",
    )?;
    open_root(&root)
}

struct Recovery {
    origin: Option<String>,
    folder: super::Folder,
    area: super::Area,
    member: Member,
    destination: String,
    owner: rustix::fs::Uid,
    dir: OwnedFd,
    share: super::Folder,
}

fn target_pool<'a>(params: &'a Value, pool: &'a str) -> &'a str {
    params["destinationPool"].as_str().unwrap_or(pool)
}

fn prepare(s: &Store, pool: &str, l: &Layout, params: &Value) -> Result<Recovery> {
    let f = l
        .folders
        .iter()
        .find(|f| params["folder"] == f.id)
        .ok_or_else(|| invalid("This folder has been removed."))?;
    let (a, m, origin) = if let Some((a, m)) = source(l, f) {
        check_source(s, pool, f, a, m)?;
        (a, m, None)
    } else {
        let a = l
            .areas
            .iter()
            .find(|a| a.fs_uuid == f.area)
            .ok_or_else(|| invalid("unknown folder"))?;
        let m = survivor(l, a).ok_or_else(|| invalid("The folder is no longer on this disk."))?;
        require(
            f.retained_until.is_none()
                && !s.has_active_job(pool)?
                && !super::linux::in_use(&f.area)?,
            super::BUSY,
        )?;
        let verified = super::activation::probe(pool, l, a)?;
        require(
            verified.status.readable && verified.paths.len() == 1,
            "Parts of this folder are missing.",
        )?;
        (a, m, Some(verified.source))
    };
    let to = target_pool(params, pool);
    let other;
    let layout = if to == pool {
        l
    } else {
        s.check_pool_admitted(to)?;
        other = s.verified_layout(to)?;
        require(
            !other.members.iter().any(|d| d.disk.id == m.disk.id),
            "The disk is in use.",
        )?;
        &other
    };
    let dest = layout
        .folders
        .iter()
        .find(|d| params["destination"] == d.id)
        .ok_or_else(|| invalid("Choose a shared folder."))?;
    let recipient = params["recipient"]
        .as_str()
        .ok_or_else(|| invalid("Sign in again."))?;
    require(
        !super::access::Changing::active(to) && !s.journal.rewrites(to)?.contains(&dest.id),
        "Wait for the sharing change to finish.",
    )?;
    let dir = destination(to, layout, dest, recipient)?;
    let owner = nix::unistd::User::from_name(recipient)
        .map_err(unavailable)?
        .ok_or_else(|| invalid("The account no longer exists."))?;

    Ok(Recovery {
        origin,
        folder: f.clone(),
        area: a.clone(),
        member: m.clone(),
        owner: rustix::fs::Uid::from_raw(owner.uid.as_raw()),
        destination: format!("{}/{}", layout.name, dest.name),
        dir,
        share: dest.clone(),
    })
}

pub(super) fn review_folder(s: &Store, pool: &str, l: &Layout, params: &Value) -> Result<()> {
    prepare(s, pool, l, params).map(drop)
}

#[derive(serde::Serialize, serde::Deserialize)]
struct Partial {
    folder: String,
    uuid: String,
    name: String,
    inode: u64,
    uid: u32,
}

fn partial_path(pool: &str) -> String {
    format!("pools/{pool}/partial-copy")
}

pub(super) fn finish_partial(s: &Store, pool: &str) -> Result<()> {
    let path = partial_path(pool);
    if !s.journal.exists(&path)? {
        return Ok(());
    }
    let record: Partial = s.journal.single(&path)?;
    let l = s.verified_layout(pool)?;
    let f = l
        .folders
        .iter()
        .find(|f| f.id == record.folder && f.subvolume_uuid == record.uuid)
        .ok_or_else(|| invalid("Destination changed."))?;
    let root = super::writers::home_mount_path(pool, &l, &f.area)?;
    let dir = format!("{root}/f{}", f.id);
    require(super::folders::check(&dir, f)?, "Destination is closed.")?;
    let parent = open_root(&dir)?;
    match rustix::fs::openat(&parent, &record.name, DIR, Mode::empty()) {
        Ok(fd) => {
            let st = rustix::fs::fstat(&fd).map_err(failed)?;
            if st.st_ino == record.inode && st.st_uid == 0 && st.st_mode & 0o077 == 0 {
                hand_over(&fd, rustix::fs::Uid::from_raw(record.uid))?;
            }
        }
        Err(Errno::NOENT) => (),
        Err(e) => return Err(failed(e)),
    }
    s.journal.consume(&path)?;
    Ok(())
}

fn hand_over(dir: &OwnedFd, owner: rustix::fs::Uid) -> Result<()> {
    rustix::fs::fchown(dir, Some(owner), None).map_err(failed)?;
    rustix::fs::fsync(dir).map_err(failed)
}

fn source_path(pool: &str) -> String {
    format!("pools/{pool}/copy-source")
}

pub(super) fn release_folder(j: &Journal, pool: &str) -> Result<()> {
    release_survivor(pool)?;
    let path = source_path(pool);
    if !j.exists(&path)? {
        return Ok(());
    }
    let (m, area): (Member, String) = j.single(&path)?;
    drop(Opened::folder(j, pool, &m, &area));
    require(!j.exists(&path)?, "The last copy is still closing.")
}

pub(super) fn copy_folder(mount: &super::IntentMount, pool: &str, params: &Value) -> Result<Value> {
    let _lease = super::acquire_pool_lease(pool, super::COPY)?;
    let to = target_pool(params, pool);
    let _to = (to != pool)
        .then(|| super::acquire_pool_lease(to, super::COPY))
        .transpose()?;
    let journal = Journal::pin(mount.clone(), false)?;
    let s = Store::open_wait(mount.clone(), std::time::Duration::from_secs(30))?;
    s.check_pool_admitted(pool)?;
    release_folder(&s.journal, pool)?;
    finish_partial(&s, to)?;
    let Recovery {
        origin,
        folder: f,
        area: a,
        member: m,
        destination: dest,
        owner,
        dir: folder,
        share,
    } = prepare(&s, pool, s.verified_layout(pool)?.as_ref(), params)?;
    let stop = Arc::new(AtomicBool::new(false));
    let id = params["copy"]
        .as_str()
        .filter(|id| crate::operation::valid_id(id))
        .ok_or_else(|| invalid("Invalid copy request."))?
        .to_owned();
    RUNNING.lock().map_err(unavailable)?.insert(
        pool.into(),
        Running {
            to: to.into(),
            destination: share.id.clone(),
            folder: f.id.clone(),
            id: id.clone(),
            stop: stop.clone(),
        },
    );
    let _running = Copying(pool);
    let opened;
    let unreplayed = origin
        .as_ref()
        .is_some_and(|path| super::activation::unreplayed(std::slice::from_ref(path)));
    let from = if let Some(origin) = &origin {
        drop(s);
        open_survivor(pool, &f, origin)?
    } else {
        s.journal.replace(&source_path(pool), &(&m, &a.fs_uuid))?;
        drop(s);
        opened = Opened::folder(&journal, pool, &m, &a.fs_uuid);
        opened.mount_folder(&journal, &a, &m)?;
        let path = format!("{}/f{}", opened.dir, f.id);
        require(
            super::folders::check(&path, &f)?,
            "This folder is no longer on the disk.",
        )?;
        open_root(&path)?
    };
    let target = format!("Recovered {} {}", f.name, &super::nonce()?[..8]);
    let partial = format!("Partial - {target}");
    let name = CString::new(partial.clone()).map_err(invalid)?;
    let mut count = Copier::new(true);
    count.whole = Some(stop.clone());
    count.home(&from, &folder, &name)?;
    require(
        count.unread == 0,
        "Some files could not be counted. Check the disk and choose a destination with more room.",
    )?;
    require(
        available(&folder, &share.area)? >= count.bytes.saturating_add(RESERVE),
        &format!(
            "Choose another folder or make room for {}.",
            size(count.bytes.saturating_add(RESERVE))
        ),
    )?;
    rustix::fs::mkdirat(&folder, &name, Mode::RWXU).map_err(failed)?;
    let private = rustix::fs::openat(&folder, &name, DIR, Mode::empty()).map_err(failed)?;
    let st = rustix::fs::fstat(&private).map_err(failed)?;
    require(
        st.st_uid == 0 && st.st_mode & 0o077 == 0,
        "The new folder is not private.",
    )?;
    let mut run = Copier::new(false);
    run.whole = Some(stop);
    run.owner = Some(owner);
    let marker = partial_path(to);
    let result = (|| {
        journal.replace(
            &marker,
            &Partial {
                folder: share.id,
                uuid: share.subvolume_uuid,
                name: partial.clone(),
                inode: st.st_ino,
                uid: owner.as_raw(),
            },
        )?;
        run.home(&from, &private, c".")?;
        run.check_stop().map_err(failed)
    })();
    hand_over(&private, owner)?;
    journal.consume(&marker)?;
    result?;
    require(
        run.unread == 0 && run.bytes == count.bytes,
        &format!(
            "Some files could not be read: {}. The rest are in {}/{partial}. Keep the disk.",
            run.unread_names.join(", "),
            dest
        ),
    )?;
    require(
        stat(&folder, &name)
            .map_err(failed)?
            .is_some_and(|now| now.st_ino == st.st_ino && now.st_dev == st.st_dev),
        "The new folder moved during the copy.",
    )?;
    rustix::fs::renameat_with(
        &folder,
        &name,
        &folder,
        &target,
        rustix::fs::RenameFlags::NOREPLACE,
    )
    .map_err(failed)?;
    rustix::fs::fsync(&folder).map_err(failed)?;
    if origin.is_some() {
        journal.replace(
            &receipt(pool, &f),
            &(&f.area, &f.subvolume_uuid, &m.records_guid),
        )?;
    }
    Ok(
        json!({"pool":pool,"folder":format!("{}/{target}",dest),"survivor":origin.is_some(),"unreplayed":unreplayed,"files":run.files,"bytes":run.bytes}),
    )
}

struct Opened<'a> {
    recovery: Option<&'a Journal>,
    pool: &'a str,
    disks: &'a [Member],
    members: &'a [Member],
    lv: String,
    name: String,
    dir: String,
}

impl<'a> Opened<'a> {
    fn folder(j: &'a Journal, pool: &'a str, m: &'a Member, area: &str) -> Self {
        let name = format!("ez-folder-{pool}-{area}");
        Self {
            pool,
            recovery: Some(j),
            disks: std::slice::from_ref(m),
            members: &[],
            lv: format!("a{area}"),
            dir: format!("/run/enzimos-server/returned/{name}"),
            name,
        }
    }
    fn snapshot(&self) -> String {
        format!("ez-rescue-folder-{}", self.pool)
    }

    fn open(
        j: &Journal,
        pool: &'a str,
        fm: &FastMirrorRecord,
        copy: &'a NewerCopy,
        members: &'a [Member],
    ) -> Result<Self> {
        let name = format!("ez-newer-{}-{}", &pool[..8], &fm.home_id[..8]);
        let opened = Self {
            pool,
            recovery: None,
            disks: &copy.disks,
            members,
            lv: super::ssd_tier::fast_mirror_lv_name(&fm.home_id),
            dir: format!("/run/enzimos-server/returned/{name}"),
            name,
        };
        opened.close();
        opened.mount(j, &copy.md_uuid)?;
        Ok(opened)
    }

    fn map(&self, part: &str) -> (String, String) {
        let name = format!("{}-{part}", self.name);
        let path = format!("/dev/mapper/{name}");
        (name, path)
    }

    fn volume(&self, m: &Member) -> String {
        format!("{}/{}", super::provision::vg(self.pool, m), self.lv)
    }

    fn mount_folder(&self, j: &Journal, area: &super::Area, m: &Member) -> Result<()> {
        super::crypto::open_retired(j, self.pool, m)?;
        super::provision::report(self.pool, m)?;
        let origin = super::activation::lv_path(self.pool, m, &area.fs_uuid);
        let volume = self.volume(m);
        super::activation::verify_lv(m, &volume)?;
        super::linux::lvm_on(
            m,
            "lvchange",
            &[
                "--config",
                &format!("activation/read_only_volume_list=[\"{volume}\"]"),
                "-ay",
                &volume,
            ],
        )?;
        require(
            command("blockdev", &["--getro", &origin])?.trim() == "1",
            "The disk could not be opened read-only.",
        )?;
        let dump = command("btrfs", &["inspect-internal", "dump-super", &origin])?;
        let (devid, uuid) = super::activation::super_identity(&dump, &area.fs_uuid)?;
        let binding = &area.devices[&m.records_guid];
        require(
            devid == binding.devid
                && uuid == binding.uuid
                && command("blockdev", &["--getsize64", &origin])?.trim()
                    == binding.bytes.to_string(),
            "The files on this disk no longer match the folder.",
        )?;
        super::activation::private_dir(&self.dir)?;
        let scratch = rustix::fs::statvfs("/run").map_err(unavailable)?;
        require(
            scratch.f_bavail.saturating_mul(scratch.f_frsize) >= 256 << 20,
            "The server needs 256 MB of free temporary space in memory to open this disk safely.",
        )?;
        super::overlay::mount_with_snapshot(&[origin], &self.dir, &area.fs_uuid, "",Some(&self.snapshot())).map_err(|e| {
            tracing::warn!(%e, "returned folder could not be opened");
            invalid("The disk could not be opened safely. Check the disk and make sure the server has enough free memory for recovery.")
        })
    }

    fn mount(&self, j: &Journal, mirror: &str) -> Result<()> {
        super::crypto::open_members(j, self.pool, self.disks)?;
        let mut parts = Vec::new();
        for (i, m) in self.disks.iter().enumerate() {
            if super::provision::report(self.pool, m).is_err() {
                let _hold = RecordDisk::preview(m.clone())?;
                let pv = super::linux::pv(m);
                command(
                    "lvmdevices",
                    &["--devicesfile", super::linux::DEVICES, "--adddev", &pv],
                )?;
                super::provision::report(self.pool, m)?;
            }
            lvm("lvchange", &["-ay", &self.volume(m)])?;
            let origin = format!("/dev/{}", self.volume(m));
            command("blockdev", &["--setro", &origin])?;
            let (name, path) = self.map(&format!("{i}"));
            let scratch = super::overlay::snapshot_as(&origin, &name)?;
            // The loop device goes away with the mapping.
            command("losetup", &["-d", &scratch])?;
            parts.push(path);
        }
        let side = if let [only] = parts.as_slice() {
            only.clone()
        } else {
            let md = format!("/dev/md/{}", self.name);
            let mut args = vec!["--assemble", "--run", &md];
            args.extend(parts.iter().map(String::as_str));
            command("mdadm", &args)?;
            md
        };
        let (name, map) = self.map("i");
        super::checksums::open(&side, &name)?;
        let text = command("mdadm", &["--examine", &map])?;
        require(
            super::ssd_tier::parse_md_examine(&text)?.array_uuid == mirror,
            "the disk belongs to another mirror",
        )?;
        let (offset, sectors) = extent(&text)?;
        let (name, path) = self.map("fs");
        command(
            "dmsetup",
            &[
                "create",
                &name,
                "--table",
                &format!("0 {sectors} linear {map} {offset}"),
            ],
        )?;
        super::activation::private_dir(&self.dir)?;
        // The kernel gives this second copy of the filesystem an ID of its
        // own, so it can't mix with the mirror in use.
        command(
            "mount",
            &[
                "-t",
                "btrfs",
                "-o",
                "ro,nodev,nosuid,noexec,subvolid=5",
                &path,
                &self.dir,
            ],
        )?;
        Ok(())
    }

    fn close(&self) {
        let quiet = |program: &str, args: &[&str]| {
            if let Err(e) = command(program, args) {
                tracing::warn!(pool = self.pool, %e, "returned disk not released");
            }
        };
        let there = |path: &str| Path::new(path).exists();
        if command("mountpoint", &["-q", &self.dir]).is_ok() {
            quiet("umount", &[&self.dir]);
        }
        let _ = std::fs::remove_dir(&self.dir);
        if self.recovery.is_some() {
            let name = self.snapshot();
            let cow = format!("/run/{name}.cow");
            if there(&cow)
                && let Ok(rows) = command("losetup", &["-j", &cow])
            {
                for row in rows.lines() {
                    if let Some((device, _)) = row.split_once(':') {
                        quiet("losetup", &["-d", device]);
                    }
                }
                let _ = std::fs::remove_file(cow);
            }
            if let Err(e) = super::guard::verified_dm_remove_deferred(
                &name,
                "ez-rescue-folder-",
                Some("snapshot"),
            ) {
                tracing::warn!(%e,"snapshot still open");
            }
        }
        for part in ["fs", "i"] {
            let (name, path) = self.map(part);
            if there(&path) {
                quiet("dmsetup", &["remove", "--retry", &name]);
            }
        }
        let md = format!("/dev/md/{}", self.name);
        if there(&md) {
            quiet("mdadm", &["--stop", &md]);
        }
        for (i, m) in self.disks.iter().enumerate() {
            let (name, path) = self.map(&format!("{i}"));
            if there(&path) {
                quiet("dmsetup", &["remove", "--retry", &name]);
            }
            if there(&format!("/dev/{}", self.volume(m))) {
                let volume = self.volume(m);
                if let Err(e) = super::linux::lvm_on(m, "lvchange", &["-an", &volume]) {
                    if self.recovery.is_some() && gone(&m.disk.by_id) {
                        let name = format!(
                            "{}-{}",
                            super::provision::vg(self.pool, m),
                            self.lv.replace('-', "--")
                        );
                        let _ = super::guard::verified_dm_remove(
                            &name,
                            &format!("ez{}d", self.pool),
                            Some("linear"),
                        );
                    } else {
                        tracing::warn!(volume,%e,"returned volume not closed");
                    }
                }
            }
            if self
                .members
                .iter()
                .any(|live| live.records_guid == m.records_guid)
            {
                continue;
            }
            let close = if self.recovery.is_some() {
                super::crypto::close_cancelled
            } else {
                super::crypto::close
            };
            if let Err(e) = close(m) {
                tracing::warn!(pool = self.pool, %e, "returned disk not locked");
            }
        }
    }
}

impl Drop for Opened<'_> {
    fn drop(&mut self) {
        self.close();
        if let Some(j) = self.recovery {
            let m = &self.disks[0];
            let gone = |path: String| matches!(Path::new(&path).try_exists(), Ok(false));
            if gone(format!("/dev/mapper/{}", self.snapshot()))
                && gone(format!("/dev/{}", self.volume(m)))
                && m.luks.as_ref().is_none_or(|c| gone(c.path()))
                && let Err(e) = j.consume(&source_path(self.pool))
            {
                tracing::warn!(%e,"could not clear the returned folder record");
            }
        }
    }
}

/// Where the filesystem lies inside a mirror side.
fn extent(examine: &str) -> Result<(u64, u64)> {
    let field = |key: &str| {
        examine.lines().find_map(|line| {
            let (name, value) = line.split_once(" : ")?;
            (name.trim() == key)
                .then(|| value.split_whitespace().next()?.parse::<u64>().ok())
                .flatten()
        })
    };
    let offset = field("Data Offset").ok_or_else(|| invalid("missing data offset"))?;
    let sectors = field("Used Dev Size")
        .or_else(|| field("Avail Dev Size"))
        .ok_or_else(|| invalid("missing data size"))?;
    Ok((offset, sectors))
}

/// Copies files that the returned disk has and the folder lacks, or has with
/// other contents, into a new folder inside it. Safe to run again.
pub(super) fn copy_newer(mount: &super::IntentMount, pool: &str, params: &Value) -> Result<Value> {
    let _lease = super::acquire_pool_lease(pool, super::COPY)?;
    let journal = Journal::pin(mount.clone(), false)?;
    let layout = {
        let s = Store::open_wait(mount.clone(), std::time::Duration::from_secs(30))?;
        s.check_pool_admitted(pool)?;
        s.verified_layout(pool)?
    };
    let (fm, copy) = find(&journal, pool, &layout, params)?;
    let live = super::ssd_tier::fast_mirror_mount_path(pool, &fm.home_id);
    require(
        super::linux::mounted_rw(&live, &fm.fs_uuid)?,
        "The folder must be open for saving first",
    )?;
    // The notice lists only returned disks. A striped side also needs the
    // volumes on disks that never left the pool.
    let side = newer_copy(pool, &fm.home_id, &[], &journal)?
        .ok_or_else(|| invalid("The record of the returned disks changed."))?;
    let ids = side
        .disks
        .iter()
        .map(|m| m.records_guid.clone())
        .collect::<BTreeSet<_>>();
    require(
        is_back(&side),
        "Connect all the original disks of the missing copy and try again.",
    )?;
    require(
        side.md_uuid == fm.md_uuid
            && ids.len() == side.disks.len()
            && side
                .disks
                .iter()
                .all(|disk| copy.disks.contains(disk) || layout.members.contains(disk))
            && ((ids.is_disjoint(&fm.ssd_side) && ids.is_disjoint(&fm.hdd_side))
                || layout
                    .side_left(fm)
                    .is_some_and(|left| fm.side(super::ssd_tier::other_side(left)) == &ids)),
        "The original copy no longer matches the disks in use. Keep the disks and restore from a backup.",
    )?;
    for m in side.disks.iter().filter(|m| layout.members.contains(m)) {
        let group = super::provision::vg(pool, m);
        let volumes = super::linux::lvm_on(m, "lvs", &["--noheadings", "-o", "lv_name", &group])
            .map_err(|_| {
                invalid(
                    "The server couldn't check the original copy. Keep the disks and try again.",
                )
            })?;
        let lv = super::ssd_tier::fast_mirror_lv_name(&fm.home_id);
        require(
            volumes.lines().any(|name| name.trim() == lv),
            "Part of the original copy is gone. The newer files can only be restored from a backup.",
        )?;
    }
    let from = Opened::open(&journal, pool, fm, &side, &layout.members).map_err(|e| {
        tracing::warn!(%pool,%e,"could not open the returned copy");
        invalid("The returned copy could not be opened. Check the connections of all its disks and try again. Do not erase them.")
    })?;
    let disks = copy.disks.iter().map(named).collect::<Vec<_>>().join(", ");
    let target =
        format!("Recovered from {disks}, {}", moment(copy.opened)?).replace(['/', '\0'], "-");
    let (mut homes, mut closed, mut others) = (Vec::new(), Vec::new(), Vec::new());
    for (id, dir) in folders_in(&from.dir)? {
        let Some(f) = layout.folders.iter().find(|f| f.id == id) else {
            others.push("a deleted folder".into());
            continue;
        };
        if f.area != fm.fs_uuid {
            others.push(format!("“{}”", f.name));
            continue;
        }
        let Some(folder) = in_pool(&live, f)? else {
            others.push(format!("“{}”", f.name));
            continue;
        };
        match open_root(&format!("{}/{dir}", from.dir)) {
            Ok(source) => homes.push((f.name.clone(), source, folder)),
            Err(e) => {
                tracing::warn!(pool, folder = id, %e, "folder on the returned disk not read");
                closed.push(format!("“{}”", f.name));
            }
        }
    }
    require(
        !homes.is_empty() || !closed.is_empty() || !others.is_empty(),
        "The returned disk holds none of this pool’s folders. It stays protected until you release it",
    )?;
    let name = CString::new(target.clone()).map_err(invalid)?;
    let needed = |thorough| {
        homes.iter().try_fold(0, |need, (_, source, folder)| {
            let mut count = Copier::new(true);
            count.thorough = thorough;
            count.home(source, folder, &name)?;
            Ok::<_, super::Refusal>(need + count.bytes)
        })
    };
    if let Some((_, _, folder)) = homes.first() {
        let room = || {
            let v = rustix::fs::fstatvfs(folder).map_err(unavailable)?;
            Ok::<_, super::Refusal>(
                v.f_bavail
                    .saturating_mul(v.f_frsize)
                    .min(super::keep::left(&fm.fs_uuid)),
            )
        };
        let (mut need, mut free) = (needed(false)?, room()?);
        if free < need.saturating_add(RESERVE) {
            need = needed(true)?;
            // Deleted files take up room until then.
            rustix::fs::syncfs(folder).map_err(unavailable)?;
            free = room()?;
        }
        require(
            free >= need.saturating_add(RESERVE),
            &format!(
                "Not enough space: the newer files need {}, and {} has {} free. Make room first. Nothing was copied",
                size(need + RESERVE),
                copy.folders.join(", "),
                size(free)
            ),
        )?;
    }
    let (mut files, mut bytes, mut unread) = (0, 0, 0);
    let mut partly = Vec::new();
    let mut found = false;
    for (home, source, folder) in &homes {
        let mut run = Copier::new(false);
        run.home(source, folder, &name)?;
        files += run.files;
        bytes += run.bytes;
        unread += run.unread;
        if run.unread > 0 {
            partly.push(format!("“{home}”"));
        }
        found |= stat(folder, &name).map_err(unavailable)?.is_some();
    }
    // The disk can only be closed without open folders.
    drop(homes);
    drop(from);
    require(
        unread == 0,
        &format!(
            "{unread} files or folders of {} on the returned disk could not be read. The others are in “{target}”. Check the disk’s connection and copy again",
            partly.join(", ")
        ),
    )?;
    require(
        closed.is_empty(),
        &format!(
            "{} on the returned disk could not be read. This disk may hold the only copy of the newest files, so it stays protected. Check its connection and copy again",
            closed.join(", ")
        ),
    )?;
    if found {
        let copied = NewerCopy {
            copied: Some(target.clone()),
            ..side
        };
        journal.replace(&newer_copy_path(pool, &fm.home_id), &Some(copied))?;
    }
    require(
        others.is_empty(),
        &format!(
            "The returned disk also holds {}, which this folder can’t be compared with. The other folders are done. Release the disk if you don’t need the rest",
            others.join(", ")
        ),
    )?;
    if !found {
        forget(&journal, pool, &fm.home_id)?;
    }
    Ok(json!({"pool": pool, "files": files, "bytes": bytes, "folder": found.then_some(target)}))
}

/// The folder in the pool. A deleted one can have either name.
fn in_pool(live: &str, f: &super::Folder) -> Result<Option<OwnedFd>> {
    for prefix in [".deleted-", "f"] {
        let path = format!("{live}/{prefix}{}", f.id);
        if super::folders::check(&path, f)? {
            return open_root(&path).map(Some);
        }
    }
    Ok(None)
}

/// Every folder at the top of a filesystem, by its ID.
fn folders_in(dir: &str) -> Result<BTreeMap<String, String>> {
    let failed = |e| {
        unavailable(format!(
            "The returned disk could not be read ({e}). It stays protected"
        ))
    };
    let mut found = BTreeMap::new();
    for entry in std::fs::read_dir(dir).map_err(failed)? {
        let name = entry.map_err(failed)?.file_name();
        let Some(name) = name.to_str() else { continue };
        let id = name
            .strip_prefix(".deleted-")
            .or_else(|| name.strip_prefix('f'));
        if let Some(id) = id.filter(|id| crate::operation::valid_id(id)) {
            found.insert(id.to_owned(), name.to_owned());
        }
    }
    Ok(found)
}

/// Tells apart the times that the same disk came back.
fn moment(seconds: i64) -> Result<String> {
    let t = jiff::Timestamp::from_second(seconds).map_err(invalid)?;
    Ok(t.to_zoned(jiff::tz::TimeZone::system())
        .strftime("%Y-%m-%d %H.%M")
        .to_string())
}

fn size(bytes: u64) -> String {
    let mb = bytes.div_ceil(1_000_000);
    if mb < 1000 {
        format!("{mb} MB")
    } else {
        format!("{:.1} GB", mb as f64 / 1000.0)
    }
}

const DIR: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);

fn open_root(path: &str) -> Result<OwnedFd> {
    crate::safe_fs::open_dir(Path::new(path)).map_err(unavailable)
}

fn stat(dir: impl AsFd, name: &CStr) -> rustix::io::Result<Option<rustix::fs::Stat>> {
    match rustix::fs::statat(dir, name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(st) => Ok(Some(st)),
        Err(Errno::NOENT) => Ok(None),
        Err(e) => Err(e),
    }
}

fn kind(st: &rustix::fs::Stat) -> FileType {
    FileType::from_raw_mode(st.st_mode)
}

/// A folder in the target, made when the first file needs it.
struct Target {
    parent: Option<Rc<Target>>,
    root: Option<Rc<OwnedFd>>,
    name: CString,
    source: Rc<OwnedFd>,
    fd: OnceCell<Rc<OwnedFd>>,
}

impl Target {
    fn above(&self) -> rustix::io::Result<Option<Rc<OwnedFd>>> {
        match &self.parent {
            Some(p) => p.existing(),
            None => Ok(self.root.clone()),
        }
    }

    fn existing(&self) -> rustix::io::Result<Option<Rc<OwnedFd>>> {
        if let Some(fd) = self.fd.get() {
            return Ok(Some(fd.clone()));
        }
        let Some(above) = self.above()? else {
            return Ok(None);
        };
        match rustix::fs::openat(&*above, &self.name, DIR, Mode::empty()) {
            Ok(fd) => Ok(Some(self.fd.get_or_init(|| Rc::new(fd)).clone())),
            Err(Errno::NOENT) => Ok(None),
            Err(e) => Err(e),
        }
    }

    fn make(&self) -> rustix::io::Result<Rc<OwnedFd>> {
        if let Some(fd) = self.existing()? {
            return Ok(fd);
        }
        let above = match &self.parent {
            Some(p) => p.make()?,
            None => self.root.clone().ok_or(Errno::NOENT)?,
        };
        rustix::fs::mkdirat(&*above, &self.name, Mode::RWXU)?;
        let fd = rustix::fs::openat(&*above, &self.name, DIR, Mode::empty())?;
        // The outermost folder stays private until everything is in it.
        if self.parent.is_some() {
            adopt(&self.source, &fd)?;
        }
        Ok(self.fd.get_or_init(|| Rc::new(fd)).clone())
    }
}

/// Gives `to` the owner, access rules and times of `from`.
fn adopt(from: &OwnedFd, to: &OwnedFd) -> rustix::io::Result<()> {
    let st = rustix::fs::fstat(from)?;
    rustix::fs::fchown(
        to,
        Some(rustix::fs::Uid::from_raw(st.st_uid)),
        Some(rustix::fs::Gid::from_raw(st.st_gid)),
    )?;
    rustix::fs::fchmod(to, Mode::from_raw_mode(st.st_mode))?;
    let mut names = vec![0; 64 << 10];
    let n = match rustix::fs::flistxattr(from, &mut names[..]) {
        Ok(n) => n,
        Err(Errno::OPNOTSUPP) => 0,
        Err(e) => return Err(e),
    };
    let mut value = vec![0; 64 << 10];
    for name in names[..n].split(|b| *b == 0).filter(|n| !n.is_empty()) {
        if !name.starts_with(b"user.") && !name.starts_with(b"system.posix_acl") {
            continue;
        }
        let len = rustix::fs::fgetxattr(from, name, &mut value[..])?;
        rustix::fs::fsetxattr(to, name, &value[..len], rustix::fs::XattrFlags::empty())?;
    }
    rustix::fs::futimens(
        to,
        &rustix::fs::Timestamps {
            last_access: rustix::fs::Timespec {
                tv_sec: st.st_atime as _,
                tv_nsec: st.st_atime_nsec as _,
            },
            last_modification: rustix::fs::Timespec {
                tv_sec: st.st_mtime as _,
                tv_nsec: st.st_mtime_nsec as _,
            },
        },
    )
}

struct Copier {
    owner: Option<rustix::fs::Uid>,
    whole: Option<Arc<AtomicBool>>,
    path: std::path::PathBuf,
    unread_names: Vec<String>,
    /// Only adds up what a copy would write.
    count: bool,
    /// Adds up exactly, which reads files, and first removes what an
    /// interrupted run left behind.
    thorough: bool,
    files: u64,
    bytes: u64,
    unread: u64,
    /// Files that are copied but not yet known to be on the disk. They get
    /// their names afterwards, so a finished name is a finished file.
    pending: Vec<(Rc<OwnedFd>, CString, CString)>,
    waiting: u64,
}

impl Copier {
    fn new(count: bool) -> Self {
        Self {
            count,
            thorough: false,
            owner: None,
            whole: None,
            path: Default::default(),
            unread_names: vec![],
            files: 0,
            bytes: 0,
            unread: 0,
            pending: vec![],
            waiting: 0,
        }
    }

    fn check_stop(&self) -> rustix::io::Result<()> {
        if self
            .whole
            .as_ref()
            .is_some_and(|stop| stop.load(Ordering::Relaxed))
        {
            return Err(Errno::CANCELED);
        }
        Ok(())
    }

    fn home(&mut self, source: &OwnedFd, folder: &OwnedFd, name: &CStr) -> Result<()> {
        let own = |fd: &OwnedFd| fd.try_clone().map(Rc::new).map_err(unavailable);
        let source = own(source)?;
        let target = Rc::new(Target {
            parent: None,
            root: Some(own(folder)?),
            name: name.to_owned(),
            source: source.clone(),
            fd: OnceCell::new(),
        });
        self.walk(&source, self.whole.is_none().then_some(folder), &target)
            .map_err(failed)?;
        self.settle().map_err(failed)?;
        if !self.count
            && let Some(fd) = target.existing().map_err(failed)?
        {
            if self.whole.is_none() {
                adopt(&source, &fd).map_err(failed)?;
            }
            rustix::fs::syncfs(&*fd).map_err(failed)?;
        }
        Ok(())
    }

    fn walk(
        &mut self,
        source: &Rc<OwnedFd>,
        live: Option<&OwnedFd>,
        target: &Rc<Target>,
    ) -> rustix::io::Result<()> {
        self.check_stop()?;
        if self.whole.is_some() && !self.count {
            target.make()?;
        } else if (!self.count || self.thorough)
            && let Some(dir) = target.existing()?
        {
            clear_unfinished(&dir)?;
        }
        let mut names = Vec::new();
        let before = self.unread;
        match rustix::fs::Dir::read_from(&**source) {
            Ok(dir) => {
                for entry in dir {
                    match entry {
                        Ok(e) => names.push(e.file_name().to_owned()),
                        Err(_) => {
                            self.unread += 1;
                            break;
                        }
                    }
                }
            }
            Err(_) => self.unread += 1,
        }
        if self.unread != before {
            self.note(&self.path.clone());
        }
        for name in names {
            self.check_stop()?;
            if matches!(name.to_bytes(), b"." | b"..") {
                continue;
            }
            use std::os::unix::ffi::OsStrExt;
            let name_path = self.path.join(std::ffi::OsStr::from_bytes(name.to_bytes()));
            let Ok(Some(st)) = stat(&**source, &name) else {
                self.note(&name_path);
                self.unread += 1;
                continue;
            };
            let other = match live {
                Some(dir) => stat(dir, &name)?,
                None => None,
            };
            match kind(&st) {
                FileType::Directory => {
                    let Ok(inner) = rustix::fs::openat(&**source, &name, DIR, Mode::empty()) else {
                        self.note(&name_path);
                        self.unread += 1;
                        continue;
                    };
                    let inner = Rc::new(inner);
                    let beside = match (live, other) {
                        (Some(dir), Some(o)) if kind(&o) == FileType::Directory => {
                            rustix::fs::openat(dir, &name, DIR, Mode::empty()).ok()
                        }
                        _ => None,
                    };
                    let below = Rc::new(Target {
                        parent: Some(target.clone()),
                        root: None,
                        name: name.clone(),
                        source: inner.clone(),
                        fd: OnceCell::new(),
                    });
                    self.path = name_path;
                    if let Some(owner) = self.owner {
                        let dir = below.make()?;
                        rustix::fs::fchown(&*dir, Some(owner), None)?;
                        rustix::fs::fchmod(&*dir, Mode::RWXU)?;
                    }
                    self.walk(&inner, beside.as_ref(), &below)?;
                    self.path.pop();
                }
                FileType::RegularFile => {
                    let before = self.unread;
                    self.file(source, live, target, &name, &st, other)?;
                    if self.unread != before {
                        self.note(&name_path);
                    }
                }
                FileType::Symlink => {
                    let before = self.unread;
                    self.link(source, live, target, &name)?;
                    if self.unread != before {
                        self.note(&name_path);
                    }
                }
                _ if self.whole.is_some() => {
                    self.note(&name_path);
                    self.unread += 1;
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn note(&mut self, path: &Path) {
        if self.whole.is_some() && self.unread_names.len() < 10 {
            self.unread_names.push(path.display().to_string());
        }
    }

    fn link(
        &mut self,
        source: &OwnedFd,
        live: Option<&OwnedFd>,
        target: &Target,
        name: &CStr,
    ) -> rustix::io::Result<()> {
        let Ok(to) = rustix::fs::readlinkat(source, name, vec![]) else {
            self.unread += 1;
            return Ok(());
        };
        let same = live
            .is_some_and(|dir| rustix::fs::readlinkat(dir, name, vec![]).is_ok_and(|t| t == to));
        if same || self.count {
            return Ok(());
        }
        match rustix::fs::symlinkat(&*to, &*target.make()?, name) {
            Ok(()) => self.files += 1,
            Err(Errno::EXIST) if self.whole.is_none() => {}
            Err(e) => return Err(e),
        }
        Ok(())
    }

    fn file(
        &mut self,
        source: &OwnedFd,
        live: Option<&OwnedFd>,
        target: &Target,
        name: &CStr,
        st: &rustix::fs::Stat,
        other: Option<rustix::fs::Stat>,
    ) -> rustix::io::Result<()> {
        // Already copied by an earlier run.
        if self.whole.is_none()
            && let Some(dir) = target.existing()?
            && stat(&*dir, name)?.is_some()
        {
            return Ok(());
        }
        let alike = other.filter(|o| kind(o) == FileType::RegularFile && o.st_size == st.st_size);
        if self.count {
            let same = alike
                .is_some_and(|o| (o.st_mtime, o.st_mtime_nsec) == (st.st_mtime, st.st_mtime_nsec));
            if same {
                return Ok(());
            }
            if !self.thorough || alike.is_none() {
                self.bytes += st.st_size as u64;
                return Ok(());
            }
        }
        let read = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK;
        let Ok(from) = rustix::fs::openat(source, name, read, Mode::empty()) else {
            self.unread += 1;
            return Ok(());
        };
        let mut from = std::fs::File::from(from);
        // A file that can't be read in the folder counts as different.
        if alike.is_some()
            && let Some(dir) = live
            && let Ok(fd) = rustix::fs::openat(dir, name, read, Mode::empty())
        {
            match equal(&mut from, &mut std::fs::File::from(fd)) {
                Some(true) => return Ok(()),
                Some(false) => {}
                None => {
                    self.unread += 1;
                    return Ok(());
                }
            }
        }
        if self.count {
            self.bytes += st.st_size as u64;
            return Ok(());
        }
        let dir = target.make()?;
        let temp =
            CString::new(format!("{TEMP}-{}", self.pending.len())).map_err(|_| Errno::INVAL)?;
        let to = if self.whole.is_some() {
            // The kernel discards an unfinished file even if the service dies.
            rustix::fs::openat(
                &*dir,
                c".",
                OFlags::WRONLY | OFlags::TMPFILE | OFlags::CLOEXEC,
                Mode::RUSR | Mode::WUSR,
            )?
        } else {
            match rustix::fs::unlinkat(&*dir, &temp, AtFlags::empty()) {
                Ok(()) | Err(Errno::NOENT) => (),
                Err(e) => return Err(e),
            }
            rustix::fs::openat(
                &*dir,
                &temp,
                OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::RUSR | Mode::WUSR,
            )?
        };
        let mut to = std::fs::File::from(to);
        let mut buffer = vec![0; 1 << 20];
        use std::io::Seek;
        let mut broken = from.rewind().is_err();
        let start = self.bytes;
        while !broken {
            self.check_stop()?;
            match from.read(&mut buffer) {
                Ok(0) => break,
                Ok(n) => {
                    to.write_all(&buffer[..n])
                        .map_err(|e| Errno::from_io_error(&e).unwrap_or(Errno::IO))?;
                    self.bytes += n as u64;
                    self.waiting += n as u64;
                }
                Err(_) => broken = true,
            }
        }
        if broken || self.bytes - start != st.st_size as u64 {
            self.unread += 1;
            if self.whole.is_some() {
                return Ok(());
            }
            return rustix::fs::unlinkat(&*dir, &temp, AtFlags::empty());
        }
        let to: OwnedFd = to.into();
        adopt(&from.into(), &to)?;
        if let Some(owner) = self.owner {
            rustix::fs::fchown(&to, Some(owner), None)?;
            rustix::fs::fchmod(
                &to,
                Mode::RUSR | Mode::WUSR | Mode::from_raw_mode(st.st_mode & 0o100),
            )?;
        }
        self.files += 1;
        if self.whole.is_some() {
            rustix::fs::fsync(&to)?;
            rustix::fs::linkat(&to, c"", &*dir, name, AtFlags::EMPTY_PATH)?;
            return Ok(());
        }
        self.pending.push((dir, temp, name.to_owned()));
        if self.pending.len() >= 256 || self.waiting >= 1 << 30 {
            self.settle()?;
        }
        Ok(())
    }

    fn settle(&mut self) -> rustix::io::Result<()> {
        if let Some((dir, _, _)) = self.pending.first() {
            rustix::fs::syncfs(&**dir)?;
        }
        for (dir, temp, name) in self.pending.drain(..) {
            rustix::fs::renameat(&*dir, &temp, &*dir, &name)?;
        }
        self.waiting = 0;
        Ok(())
    }
}

/// What an interrupted run left behind.
fn clear_unfinished(dir: &OwnedFd) -> rustix::io::Result<()> {
    for entry in rustix::fs::Dir::read_from(dir)? {
        let entry = entry?;
        if entry.file_name().to_bytes().starts_with(TEMP.as_bytes()) {
            rustix::fs::unlinkat(dir, entry.file_name(), AtFlags::empty())?;
        }
    }
    Ok(())
}

fn failed(e: Errno) -> super::Refusal {
    unavailable(if e == Errno::CANCELED {
        "Copy cancelled. Any files already copied are in the partial folder.".to_owned()
    } else if matches!(e, Errno::NOSPC | Errno::DQUOT) {
        "The folder is full. Make room and copy again; files that are already copied stay"
            .to_owned()
    } else {
        format!("The copy stopped ({e}). Copy again to continue")
    })
}

/// `None` when the first file can't be read.
fn equal(a: &mut std::fs::File, b: &mut std::fs::File) -> Option<bool> {
    let fill = |f: &mut std::fs::File, buffer: &mut [u8]| -> std::io::Result<usize> {
        let mut n = 0;
        while n < buffer.len() {
            match f.read(&mut buffer[n..])? {
                0 => break,
                m => n += m,
            }
        }
        Ok(n)
    };
    let (mut x, mut y) = (vec![0; 1 << 20], vec![0; 1 << 20]);
    loop {
        let n = fill(a, &mut x).ok()?;
        match fill(b, &mut y) {
            Ok(m) if m == n && x[..n] == y[..n] => {}
            _ => return Some(false),
        }
        if n == 0 {
            return Some(true);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_whole_folder_keeps_empty_directories_and_never_finishes_a_short_read() {
        let dir = tempfile::tempdir().unwrap();
        let at = |p: &str| dir.path().join(p);
        std::fs::create_dir_all(at("source/empty")).unwrap();
        std::fs::create_dir(at("share")).unwrap();
        std::fs::write(at("source/same"), "saved").unwrap();
        std::fs::write(at("share/same"), "saved").unwrap();
        let open = |p: &str| open_root(at(p).to_str().unwrap()).unwrap();
        let source = open("source");
        let share = open("share");
        let mut run = Copier::new(false);
        run.whole = Some(Arc::new(AtomicBool::new(false)));
        run.home(&source, &share, c"copy").unwrap();
        assert_eq!(std::fs::read(at("share/copy/same")).unwrap(), b"saved");
        assert!(at("share/copy/empty").is_dir());
        std::fs::write(at("source/cut"), "short").unwrap();
        let mut expected = stat(&source, c"cut").unwrap().unwrap();
        expected.st_size += 1;
        let target = Target {
            parent: None,
            root: Some(Rc::new(share)),
            source: Rc::new(source),
            name: c"copy".to_owned(),
            fd: OnceCell::new(),
        };
        run.file(&target.source, None, &target, c"cut", &expected, None)
            .unwrap();
        run.settle().unwrap();
        assert_eq!((run.files, run.unread), (1, 1));
        assert!(!at("share/copy/cut").exists());
    }

    #[test]
    fn copies_only_what_differs_and_continues_after_a_stop() {
        let dir = tempfile::tempdir().unwrap();
        let at = |p: &str| dir.path().join(p);
        let put = |p: &str, text: &str| {
            std::fs::create_dir_all(at(p).parent().unwrap()).unwrap();
            std::fs::write(at(p), text).unwrap();
        };
        put("old/same", "one");
        put("live/same", "one");
        put("old/a/changed", "newer");
        put("live/a/changed", "older");
        for p in ["old/same", "old/a/changed"] {
            let file = std::fs::File::options().write(true).open(at(p)).unwrap();
            file.set_modified(std::time::UNIX_EPOCH).unwrap();
        }
        put("old/b/only", "here");
        put("live/kept", "live");
        // An earlier run finished one file and stopped inside another.
        put("live/Recovered/b/only", "here");
        put("live/Recovered/a/.enzimos-recovering-7", "ne");
        let open = |p: &str| open_root(at(p).to_str().unwrap()).unwrap();
        let name = CString::new("Recovered").unwrap();
        let unfinished = at("live/Recovered/a/.enzimos-recovering-7");
        for (thorough, bytes) in [(false, 8), (true, 5)] {
            assert!(unfinished.exists());
            let mut count = Copier::new(true);
            count.thorough = thorough;
            count.home(&open("old"), &open("live"), &name).unwrap();
            assert_eq!(count.bytes, bytes);
        }
        assert!(!unfinished.exists());
        std::fs::write(&unfinished, "ne").unwrap();
        for files in [1, 0] {
            let mut run = Copier::new(false);
            run.home(&open("old"), &open("live"), &name).unwrap();
            assert_eq!((run.files, run.unread), (files, 0));
        }
        let read = |p: &str| std::fs::read_to_string(at(p)).unwrap();
        assert_eq!(read("live/Recovered/a/changed"), "newer");
        assert_eq!(read("live/a/changed"), "older");
        assert_eq!(
            std::fs::read_dir(at("live/Recovered/a")).unwrap().count(),
            1
        );
        assert!(!at("live/Recovered/same").exists());
    }
}
