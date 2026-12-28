//! Disks that left a pool with newer files of a Fast mirror. Such a disk is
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
pub(super) fn still_ours(pool: &str, d: &StorageDisk, l: &Layout) -> bool {
    matches!(d.role, DiskRole::Empty) || matches_disk(pool, &d.disk.id, &d.by_id, l, true)
}

pub(super) fn matches_disk(
    pool: &str,
    id: &str,
    path: &str,
    l: &Layout,
    allow_blank: bool,
) -> bool {
    let columns = "PTTYPE,FSTYPE,UUID,PARTUUID";
    let listed = || {
        let args = ["--json", "--tree", "--output", columns, path];
        let listing = crate::storage::silent::run("lsblk", &args)?;
        let mut listing: Value = serde_json::from_str(&listing).ok()?;
        Some(listing["blockdevices"][0].take())
    };
    listed().is_some_and(|now| {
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
        // A PV can join another group without changing its UUID. A locked
        // container exposes only its LUKS identity.
        && (m.luks.is_some() || super::provision::report(pool, m).is_ok())
}

impl Store {
    /// Disks that an imported pool went on without on its previous server, and
    /// the name of that pool. Only that server knew whether they hold newer
    /// files.
    pub(crate) fn left_before(&self) -> Result<BTreeMap<String, String>> {
        let mut disks = BTreeMap::new();
        for pool in self.enrolled_pools()? {
            let h = self.history(&pool)?;
            let Some(origin) = h.origin.filter(|_| !h.destroyed) else {
                continue;
            };
            let name = self.pool_name(&pool)?;
            for m in origin.retired {
                disks.insert(m.records_guid, name.clone());
            }
        }
        Ok(disks)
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

/// The returned side, readable at `dir`. Everything that opening it writes
/// goes to memory.
struct Opened<'a> {
    pool: &'a str,
    copy: &'a NewerCopy,
    members: &'a [Member],
    lv: String,
    name: String,
    dir: String,
}

impl<'a> Opened<'a> {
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
            copy,
            members,
            lv: super::ssd_tier::fast_mirror_lv_name(&fm.home_id),
            dir: format!("/run/enzimos-server/returned/{name}"),
            name,
        };
        opened.close();
        opened.mount(j)?;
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

    fn mount(&self, j: &Journal) -> Result<()> {
        super::crypto::open_members(j, self.pool, &self.copy.disks)?;
        let mut parts = Vec::new();
        for (i, m) in self.copy.disks.iter().enumerate() {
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
            super::ssd_tier::parse_md_examine(&text)?.array_uuid == self.copy.md_uuid,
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
        for (i, m) in self.copy.disks.iter().enumerate() {
            let (name, path) = self.map(&format!("{i}"));
            if there(&path) {
                quiet("dmsetup", &["remove", "--retry", &name]);
            }
            if there(&format!("/dev/{}", self.volume(m))) {
                quiet_lvm(&self.volume(m));
            }
            if self
                .members
                .iter()
                .any(|live| live.records_guid == m.records_guid)
            {
                continue;
            }
            if let Err(e) = super::crypto::close(m) {
                tracing::warn!(pool = self.pool, %e, "returned disk not locked");
            }
        }
    }
}

fn quiet_lvm(volume: &str) {
    if let Err(e) = lvm("lvchange", &["-an", volume]) {
        tracing::warn!(volume, %e, "returned volume not closed");
    }
}

impl Drop for Opened<'_> {
    fn drop(&mut self) {
        self.close();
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
    let mut need = 0;
    for (_, source, folder) in &homes {
        let mut count = Copier::new(true);
        count.home(source, folder, &name)?;
        need += count.bytes;
    }
    if let Some((_, _, folder)) = homes.first() {
        let v = rustix::fs::fstatvfs(folder).map_err(unavailable)?;
        let free = v
            .f_bavail
            .saturating_mul(v.f_frsize)
            .min(super::keep::left(&fm.fs_uuid));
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
    /// Only adds up what a copy would write.
    count: bool,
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
            files: 0,
            bytes: 0,
            unread: 0,
            pending: vec![],
            waiting: 0,
        }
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
        self.walk(&source, Some(folder), &target).map_err(failed)?;
        self.settle().map_err(failed)?;
        if !self.count
            && let Some(fd) = target.existing().map_err(failed)?
        {
            adopt(&source, &fd).map_err(failed)?;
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
        if !self.count
            && let Some(dir) = target.existing()?
        {
            clear_unfinished(&dir)?;
        }
        let mut names = Vec::new();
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
        for name in names {
            if matches!(name.to_bytes(), b"." | b"..") {
                continue;
            }
            let Ok(Some(st)) = stat(&**source, &name) else {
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
                    self.walk(&inner, beside.as_ref(), &below)?;
                }
                FileType::RegularFile => {
                    self.file(source, live, target, &name, &st, other)?;
                }
                FileType::Symlink => self.link(source, live, target, &name)?,
                _ => {}
            }
        }
        Ok(())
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
            Err(Errno::EXIST) => {}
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
        if let Some(dir) = target.existing()?
            && stat(&*dir, name)?.is_some()
        {
            return Ok(());
        }
        let alike = other.filter(|o| kind(o) == FileType::RegularFile && o.st_size == st.st_size);
        if self.count {
            let same = alike
                .is_some_and(|o| (o.st_mtime, o.st_mtime_nsec) == (st.st_mtime, st.st_mtime_nsec));
            if !same {
                self.bytes += st.st_size as u64;
            }
            return Ok(());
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
        let dir = target.make()?;
        let temp =
            CString::new(format!("{TEMP}-{}", self.pending.len())).map_err(|_| Errno::INVAL)?;
        match rustix::fs::unlinkat(&*dir, &temp, AtFlags::empty()) {
            Ok(()) | Err(Errno::NOENT) => {}
            Err(e) => return Err(e),
        }
        let to = rustix::fs::openat(
            &*dir,
            &temp,
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::RUSR | Mode::WUSR,
        )?;
        let mut to = std::fs::File::from(to);
        let mut buffer = vec![0; 1 << 20];
        use std::io::Seek;
        let mut broken = from.rewind().is_err();
        while !broken {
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
        if broken {
            self.unread += 1;
            return rustix::fs::unlinkat(&*dir, &temp, AtFlags::empty());
        }
        adopt(&from.into(), &to.into())?;
        self.files += 1;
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
    unavailable(if matches!(e, Errno::NOSPC | Errno::DQUOT) {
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
        put("old/b/only", "here");
        put("live/kept", "live");
        // An earlier run finished one file and stopped inside another.
        put("live/Recovered/b/only", "here");
        put("live/Recovered/a/.enzimos-recovering-7", "ne");
        let open = |p: &str| open_root(at(p).to_str().unwrap()).unwrap();
        let name = CString::new("Recovered").unwrap();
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
