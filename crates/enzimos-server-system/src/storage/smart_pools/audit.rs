//! Walk by pinned descriptors, without following a share's symlinks,
//! opening device nodes, crossing mounts or entering child subvolumes.
use super::store::IntentMount;
use super::{Layout, Result, Revision, Store, require, unavailable};
use crate::storage::{shares::FIRST_UID, state::StateFiles};
use rustix::fs::{self, Dir, FileType, IFlags, Mode, OFlags, ResolveFlags};
use serde::{Deserialize, Serialize};
use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::os::unix::fs::MetadataExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Counts {
    unchecked_files: u64,
    inherited_directories: u64,
    owners: BTreeMap<u32, u64>,
}
#[derive(Serialize, Deserialize)]
pub(super) struct Scan {
    revision: Revision,
    at: i64,
    folders: BTreeMap<String, Counts>,
    /// The layout without its snapshots, which hold no living file.
    #[serde(default)]
    files: String,
}
fn files(layout: &Layout) -> Result<String> {
    let mut layout = layout.clone();
    for f in &mut layout.folders {
        f.snapshots.clear();
    }
    Ok(super::records::digest(&super::records::encode(&layout)?))
}
/// A look through a folder's files without Store, so that edits go on. It
/// keeps the home's mount busy and gives way when that has to go.
pub(crate) struct Reading(Arc<(String, AtomicBool)>);

/// Asks a [`Reading`] to end.
#[derive(Clone)]
pub(super) struct Flag(Arc<(String, AtomicBool)>);

impl Flag {
    pub(super) fn stop(&self) {
        self.0.1.store(true, Relaxed);
    }
}

static READING: Mutex<Vec<Arc<(String, AtomicBool)>>> = Mutex::new(Vec::new());

impl Reading {
    pub(super) fn begin(pool: &str, layout: &Layout, folder: &super::Folder) -> Result<Self> {
        Self::of(home_path(pool, Some(layout), folder))
    }

    pub(super) fn of(home: String) -> Result<Self> {
        let reading = Arc::new((home, AtomicBool::new(false)));
        READING.lock().map_err(unavailable)?.push(reading.clone());
        Ok(Self(reading))
    }

    pub(super) fn flag(&self) -> Flag {
        Flag(self.0.clone())
    }

    pub(crate) fn going(&self) -> Result<()> {
        require(
            !self.0.1.load(Relaxed) && !super::writers::cohort::stopping(),
            super::BUSY,
        )
    }

    /// The caller is about to unmount `path`.
    pub(crate) fn end(path: &str) {
        let start = std::time::Instant::now();
        while start.elapsed() < std::time::Duration::from_secs(20) {
            let all = READING.lock().unwrap_or_else(|e| e.into_inner()).clone();
            let mut here = all.iter().filter(|r| r.0 == path).peekable();
            if here.peek().is_none() {
                return;
            }
            here.for_each(|r| r.1.store(true, Relaxed));
            drop(all);
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }
}

impl Drop for Reading {
    fn drop(&mut self) {
        READING
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|r| !Arc::ptr_eq(r, &self.0));
    }
}

#[test]
fn an_unmount_ends_the_look_through_the_same_home_only() {
    let reading = |home: &str| {
        let reading = Arc::new((home.to_owned(), AtomicBool::new(false)));
        READING.lock().unwrap().push(reading.clone());
        Reading(reading)
    };
    let (here, other) = (reading("/home-a"), reading("/home-b"));
    let looking = std::thread::spawn(move || {
        while here.going().is_ok() {
            std::thread::yield_now();
        }
    });
    Reading::end("/home-a");
    looking.join().unwrap();
    assert!(other.going().is_ok());
}

fn walk(
    file: &File,
    depth: u32,
    seen: &mut BTreeSet<u64>,
    visit: &mut impl FnMut(&File, &std::fs::Metadata) -> Result<()>,
) -> Result<()> {
    walk_past(file, depth, seen, visit, None)
}

fn count(n: &Cell<u64>) -> bool {
    n.set(n.get() + 1);
    true
}

/// Whether the disk can't give this entry back. Then nobody can open it.
fn unreadable(e: rustix::io::Errno) -> bool {
    matches!(e, rustix::io::Errno::IO | rustix::io::Errno::UCLEAN)
}

/// With `past`, what can't be read below the folder itself is only counted.
fn walk_past(
    file: &File,
    depth: u32,
    seen: &mut BTreeSet<u64>,
    visit: &mut impl FnMut(&File, &std::fs::Metadata) -> Result<()>,
    past: Option<&Cell<u64>>,
) -> Result<()> {
    let pass = |e| past.filter(|_| unreadable(e)).is_some_and(count);
    let m = file.metadata().map_err(unavailable)?;
    require(
        (depth <= 128 || m.is_file()) && (depth == 0 || m.ino() != 256),
        "unexpected nested subvolume or depth",
    )?;
    require(m.is_file() || m.is_dir(), "unexpected file type")?;
    if m.is_file() && m.nlink() > 1 {
        require(seen.len() < 100_000, "too many hard-link groups")?;
        if !seen.insert(m.ino()) {
            return Ok(());
        }
    }
    visit(file, &m)?;
    if m.is_dir() {
        let entries = match Dir::read_from(file) {
            Err(e) if depth > 0 && pass(e) => return Ok(()),
            entries => entries.map_err(unavailable)?,
        };
        for e in entries {
            let e = match e {
                Err(e) if depth > 0 && pass(e) => break,
                e => e.map_err(unavailable)?,
            };
            let n = e.file_name();
            if matches!(n.to_bytes(), b"." | b"..") || e.file_type() == FileType::Symlink {
                continue;
            }
            require(
                matches!(e.file_type(), FileType::RegularFile | FileType::Directory),
                "special file in folder",
            )?;
            let fd = match fs::openat2(
                file,
                n,
                OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
                Mode::empty(),
                ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_XDEV,
            ) {
                // Deleted or renamed meanwhile.
                Err(rustix::io::Errno::NOENT) => continue,
                Err(e) if pass(e) => continue,
                fd => fd.map_err(unavailable)?,
            };
            walk_past(&File::from(fd), depth + 1, seen, visit, past)?;
        }
    }
    Ok(())
}
fn root(pool: &str, f: &super::Folder) -> Result<File> {
    root_in_layout(pool, None, f)
}
pub(super) fn root_in_layout(
    pool: &str,
    layout: Option<&super::Layout>,
    f: &super::Folder,
) -> Result<File> {
    let path = home_path(pool, layout, f);
    require(
        super::linux::mounted(&path, &f.area, 5)?,
        "area unavailable for scan",
    )?;
    let dir = format!("{path}/f{}", f.id);
    require(
        super::folders::identity(&dir)? == Some((f.subvolume_id, f.subvolume_uuid.clone())),
        "folder changed",
    )?;
    Ok(File::from(
        fs::open(
            &dir,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(unavailable)?,
    ))
}
pub(super) fn home_path(pool: &str, layout: Option<&Layout>, f: &super::Folder) -> String {
    if let Some(ps) = layout.and_then(|l| l.parity_sets.iter().find(|ps| ps.fs_uuid == f.area)) {
        super::parity::mount_path(pool, &ps.home_id)
    } else if let Some(fm) =
        layout.and_then(|l| l.fast_mirrors.iter().find(|fm| fm.fs_uuid == f.area))
    {
        super::ssd_tier::fast_mirror_mount_path(pool, &fm.home_id)
    } else {
        super::activation::path(pool, &f.area)
    }
}
fn inspect(file: &File, going: impl Fn() -> Result<()>) -> Result<Counts> {
    let mut counts = Counts::default();
    walk(file, 0, &mut BTreeSet::new(), &mut |fd, m| {
        going()?;
        require(counts.owners.len() < 4096, "owner inventory too large")?;
        *counts.owners.entry(m.uid()).or_default() += 1;
        if fs::ioctl_getflags(fd)
            .map_err(unavailable)?
            .contains(IFlags::NOCOW)
        {
            if m.is_dir() {
                counts.inherited_directories += 1
            } else {
                counts.unchecked_files += 1
            }
        }
        Ok(())
    })?;
    Ok(counts)
}
impl Store {
    pub(super) fn recent_scan(&self, pool: &str, layout: &Layout, now: i64) -> Option<Scan> {
        let scan: Scan = self.journal.single(&format!("pools/{pool}/audit")).ok()?;
        (files(layout).is_ok_and(|now| now == scan.files)
            && (0..86400).contains(&now.saturating_sub(scan.at)))
        .then_some(scan)
    }
}
/// Looks through all files of a pool. The caller must not have Store: this can
/// take minutes, and saving to any pool needs it.
pub(super) fn scan(
    mount: &IntentMount,
    revision: &Revision,
    layout: &Layout,
    now: i64,
) -> Result<Scan> {
    let pool = &revision.pool;
    let mut folders = BTreeMap::new();
    let mut held = None;
    let open = |f: &&super::Folder| f.retained_until.is_none() && !layout.home_given_up(&f.area);
    for f in layout.folders.iter().filter(open) {
        // The last one stays until the next has begun.
        let reading = held.insert(Reading::begin(pool, layout, f)?);
        let counts = inspect(&root_in_layout(pool, Some(layout), f)?, || reading.going())?;
        folders.insert(f.id.clone(), counts);
    }
    drop(held);
    let scan = Scan {
        revision: revision.clone(),
        at: now,
        folders,
        files: files(layout)?,
    };
    let s = Store::open_wait(mount.clone(), super::pool_check::STORE_WAIT)?;
    require(!s.history(pool)?.destroyed, "pool destroyed")?;
    s.journal.replace(&format!("pools/{pool}/audit"), &scan)?;
    Ok(scan)
}
#[test]
fn metadata_walk_skips_symlinks_and_visits_hard_links_once() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    std::fs::write(p.join("a"), b"data").unwrap();
    std::fs::hard_link(p.join("a"), p.join("b")).unwrap();
    std::os::unix::fs::symlink("/", p.join("outside")).unwrap();
    let mut n = 0;
    walk(
        &File::open(p).unwrap(),
        0,
        &mut BTreeSet::new(),
        &mut |_, _| {
            n += 1;
            Ok(())
        },
    )
    .unwrap();
    assert_eq!(n, 2);
}

use super::invalid;
use super::jobs::{Job, Observation, Step};
pub(super) fn share_uid(name: &str) -> Result<u32> {
    use crate::storage::shares;
    require(shares::valid_user(name), "invalid target account")?;
    let user = nix::unistd::User::from_name(name)
        .map_err(unavailable)?
        .ok_or_else(|| invalid("missing share account"))?;
    let uid = user.uid.as_raw();
    require(
        user.name == name
            && user.gecos.as_bytes() == shares::COMMENT.as_bytes()
            && (FIRST_UID..30000).contains(&uid),
        "not a managed share login",
    )?;
    Ok(uid)
}
pub(super) fn owners(pool: &str, l: &Layout, p: &serde_json::Value) -> Result<Vec<Step>> {
    let f = l
        .folders
        .iter()
        .find(|f| p["folder"] == f.id && f.retained_until.is_none())
        .ok_or_else(|| invalid("unknown live folder"))?;
    require(
        p["confirm"] == f.name && f.grants.is_empty(),
        "remove grants and confirm the folder first",
    )?;
    let users: BTreeMap<String, String> =
        serde_json::from_value(p["principals"].clone()).map_err(invalid)?;
    let (uid, name) = users
        .first_key_value()
        .ok_or_else(|| invalid("missing target"))?;
    require(
        users.len() == 1 && crate::operation::valid_id(uid),
        "choose one target account",
    )?;
    let to = share_uid(name)?;
    let from: u32 = serde_json::from_value(p["fromUid"].clone()).map_err(invalid)?;
    require(
        from >= 1000
            && from != u32::MAX
            && from != to
            && inspect(&root(pool, f)?, || Ok(()))?
                .owners
                .contains_key(&from),
        "invalid or absent source uid",
    )?;
    Ok(vec![
        Step::Fence {
            folder: f.id.clone(),
        },
        Step::UnmountFolder {
            folder: f.id.clone(),
        },
        Step::Reassign {
            folder: f.id.clone(),
            from,
            to,
            name: name.clone(),
            principal: uid.clone(),
        },
    ])
}
pub(super) fn reassign(j: &Job, step: &Step, apply: bool) -> Result<Observation> {
    let Step::Reassign {
        folder,
        from,
        to,
        name,
        ..
    } = step
    else {
        return Err(invalid("wrong step"));
    };
    let f = j
        .layout
        .folders
        .iter()
        .find(|f| f.id == *folder && f.grants.is_empty() && f.retained_until.is_none())
        .ok_or_else(|| invalid("folder no longer private"))?;
    require(
        share_uid(name)? == *to
            && super::linux::inactive(folder)?
            && !super::readiness::published(folder)?,
        "owner mapping or fence changed",
    )?;
    let dir = root(&j.pool, f)?;
    let mut found = false;
    walk(&dir, 0, &mut BTreeSet::new(), &mut |file, m| {
        if m.uid() == *from {
            found = true;
            if apply {
                nix::unistd::fchown(file, Some(nix::unistd::Uid::from_raw(*to)), None)
                    .map_err(unavailable)?;
            }
        }
        Ok(())
    })?;
    if apply {
        fs::syncfs(&dir).map_err(unavailable)?;
    }
    Ok(if found {
        Observation::Before
    } else {
        Observation::After
    })
}

/// Only initialize a fresh managed folder. Existing user restrictions must
/// not be broadened by changing an inherited ACL. The caller has stopped the
/// share and committed the open epoch, so no client can race initialization.
pub(super) fn initial_acl(
    store: &super::Store,
    pool: &str,
    layout: &super::Layout,
    folder: &super::Folder,
) -> Result<()> {
    use std::os::fd::AsRawFd;
    require(
        super::linux::inactive(&folder.id)? && !super::readiness::published(&folder.id)?,
        "editor folder must be offline",
    )?;
    super::app_folders::settle(pool, layout, folder)?;
    let dir = root_in_layout(pool, Some(layout), folder)?;
    require(
        dir.metadata().map_err(unavailable)?.uid() == 0,
        "unexpected folder owner",
    )?;
    let path = format!("/proc/{}/fd/{}", std::process::id(), dir.as_raw_fd());
    let issued = store.issued_filter()?;
    let mut roles = named_roles(
        folder
            .grants
            .iter()
            .filter(|g| issued(&folder.id, g))
            .map(|g| (g.name_at_grant.as_str(), g.edit == Some(true))),
    )?;
    if empty(&dir)? {
        let spec = folder_acl(&roles);
        super::linux::command("setfacl", &["--set", &spec, &path])?;
        fs::syncfs(&dir).map_err(unavailable)?;
    }
    add_deleted(&dir, &mut roles)?;
    // The files were checked before these people were recorded, and new ones
    // inherit from the folder.
    entry_matches(&dir, &dir.metadata().map_err(unavailable)?, &roles)
}

fn named(acl: &[u8]) -> BTreeMap<u32, bool> {
    acl.get(4..)
        .unwrap_or_default()
        .as_chunks::<8>()
        .0
        .iter()
        .filter(|e| e[..2] == [2, 0])
        .map(|e| (u32::from_le_bytes([e[4], e[5], e[6], e[7]]), e[2] == 7))
        .collect()
}

/// Existing files keep the entries of people whose account was deleted. An ID
/// is never given out twice, so nobody can have access through them.
fn add_deleted(dir: &File, roles: &mut BTreeMap<u32, bool>) -> Result<()> {
    let acl = read_acl(dir, ACL_ACCESS)?.unwrap_or_default();
    let last = StateFiles::system().durable_checked()?.retired_uid;
    for (uid, edit) in named(&acl) {
        if !roles.contains_key(&uid) && deleted(uid, last)? {
            roles.insert(uid, edit);
        }
    }
    Ok(())
}

fn deleted(uid: u32, last: Option<u32>) -> Result<bool> {
    Ok((FIRST_UID..=last.unwrap_or(0)).contains(&uid)
        && nix::unistd::User::from_uid(uid.into())
            .map_err(unavailable)?
            .is_none())
}

/// The highest ID that the folders of the mounted pools name. It may come
/// from another server, or be newer than restored settings.
pub(in crate::storage) fn highest_uid() -> Result<Option<u32>> {
    let inside = |dirs: Vec<PathBuf>| -> Result<Vec<PathBuf>> {
        let mut all = Vec::new();
        for dir in dirs {
            for entry in std::fs::read_dir(dir).map_err(unavailable)? {
                let entry = entry.map_err(unavailable)?;
                if entry.file_type().map_err(unavailable)?.is_dir() {
                    all.push(entry.path());
                }
            }
        }
        Ok(all)
    };
    let pools = PathBuf::from("/run/enzimos-server/pools");
    if !pools.exists() {
        return Ok(None);
    }
    let mut last = None;
    for dir in inside(inside(inside(vec![pools])?)?)? {
        let dir = File::open(dir).map_err(unavailable)?;
        let acl = read_acl(&dir, ACL_ACCESS)?.unwrap_or_default();
        let ids = named(&acl).into_keys();
        last = last.max(ids.filter(|uid| (FIRST_UID..30000).contains(uid)).max());
    }
    Ok(last)
}

#[test]
fn only_entries_of_deleted_accounts_are_passed_over() {
    let acl = managed_acl(&BTreeMap::from([(20000, true), (20001, false)]), true);
    assert_eq!(named(&acl), BTreeMap::from([(20000, true), (20001, false)]));
    assert!(deleted(20001, Some(20001)).unwrap());
    assert!(!deleted(20001, Some(20000)).unwrap());
    assert!(!deleted(20001, None).unwrap());
}

/// What giving a folder to other people would rewrite.
pub(super) struct Entries {
    pub(super) files: u64,
    /// Accounts the files name that no longer exist.
    pub(super) deleted: usize,
}

/// Only for folders whose files all came from sharing. An app or another
/// system may rely on the owners and modes of its own files.
pub(super) fn entries(pool: &str, layout: &Layout, folder: &super::Folder) -> Result<Entries> {
    let reading = Reading::begin(pool, layout, folder)?;
    let dir = root_in_layout(pool, Some(layout), folder)?;
    let mut files = 0;
    let mut uids = BTreeSet::new();
    walk(&dir, 0, &mut BTreeSet::new(), &mut |file, m| {
        reading.going()?;
        if m.uid() != 0 && !(FIRST_UID..30000).contains(&m.uid()) {
            return Err(crate::operation::Refusal(
                "smart-folder-foreign",
                "Some files in this folder belong to an app or another system, so their access can't be changed here.".into(),
            ));
        }
        files += 1;
        uids.extend(named(&read_acl(file, ACL_ACCESS)?.unwrap_or_default()).into_keys());
        Ok(())
    })?;
    let mut deleted = 0;
    for uid in uids {
        let user = nix::unistd::User::from_uid(uid.into()).map_err(unavailable)?;
        deleted += usize::from(user.is_none());
    }
    Ok(Entries { files, deleted })
}

/// Each file can move a metadata block that a snapshot still holds.
pub(super) fn check_room(
    pool: &str,
    layout: &Layout,
    folder: &super::Folder,
    files: u64,
) -> Result<()> {
    use super::{growth, writers::budget};
    use std::os::fd::AsRawFd;
    let dir = root_in_layout(pool, Some(layout), folder)?;
    let path = format!("/proc/{}/fd/{}", std::process::id(), dir.as_raw_fd());
    let usage = super::linux::command("btrfs", &["filesystem", "usage", "-b", &path])?;
    let (unallocated, copies, _) = budget::parse_fixed_usage(&usage)?;
    let room = (growth::chunk_headroom(&folder.area, "metadata")? + unallocated / copies.max(1))
        .saturating_sub(growth::allocation(&folder.area, "global_rsv_size")?);
    if room < files.saturating_mul(4096) + (64 << 20) {
        return Err(crate::operation::Refusal(
            "smart-folder-room",
            "There isn't enough free space to change the access of all files in this folder. Free up some space first.".into(),
        ));
    }
    Ok(())
}

/// Gives every file exactly these people. The folder is shared with nobody
/// meanwhile, and stays so when this doesn't reach its end.
pub(super) fn replace_people(
    pool: &str,
    layout: &Layout,
    folder: &super::Folder,
    users: &BTreeMap<String, String>,
    editors: Option<&BTreeSet<String>>,
) -> Result<()> {
    let unshared = || {
        require(
            super::linux::inactive(&folder.id)? && !super::readiness::published(&folder.id)?,
            "folder must be offline",
        )
    };
    require(folder.grants.is_empty(), "folder still has people")?;
    unshared()?;
    let roles = named_roles(
        users
            .values()
            .map(|name| (name.as_str(), editors.is_some_and(|e| e.contains(name)))),
    )?;
    let dir = root_in_layout(pool, Some(layout), folder)?;
    let set = |file: &File, m: &std::fs::Metadata| -> Result<()> {
        if m.uid() != 0 && roles.get(&m.uid()) != Some(&true) {
            fs::fchown(file, Some(fs::Uid::ROOT), None).map_err(unavailable)?;
        }
        let acl = managed_acl(&roles, m.is_dir());
        fs::fsetxattr(file, ACL_ACCESS, &acl, fs::XattrFlags::empty()).map_err(unavailable)?;
        if m.is_dir() {
            fs::fsetxattr(file, ACL_DEFAULT, &acl, fs::XattrFlags::empty()).map_err(unavailable)?;
        }
        Ok(())
    };
    let mut done = 0u64;
    walk(&dir, 0, &mut BTreeSet::new(), &mut |file, m| {
        // The folder itself comes last, as the sign that all files are done.
        if m.ino() == 256 {
            return Ok(());
        }
        require(
            !super::writers::cohort::stopping(),
            "The server is stopping. The folder stays closed until its access is changed again.",
        )?;
        set(file, m)?;
        done += 1;
        if done.is_multiple_of(4096) {
            fs::syncfs(&dir).map_err(unavailable)?;
        }
        Ok(())
    })?;
    fs::syncfs(&dir).map_err(unavailable)?;
    unshared()?;
    set(&dir, &dir.metadata().map_err(unavailable)?)?;
    fs::syncfs(&dir).map_err(unavailable)
}

/// Who the folder names, and whether they may edit.
pub(super) fn roles(dir: &File) -> Result<BTreeMap<u32, bool>> {
    Ok(named(&read_acl(dir, ACL_DEFAULT)?.unwrap_or_default()))
}

/// Apps choose modes and owners of their own. Gives a file back to the people
/// of its folder, and tells whether that was needed.
pub(super) fn mend(file: &File, roles: &BTreeMap<u32, bool>, person: u32) -> Result<bool> {
    let m = file.metadata().map_err(unavailable)?;
    let top = m.ino() == 256;
    let owned = m.uid() == 0 || (!top && roles.get(&m.uid()) == Some(&true));
    if owned && entry_matches(file, &m, roles).is_ok() {
        return Ok(false);
    }
    if !owned {
        let owner = if top { 0 } else { person };
        fs::fchown(file, Some(fs::Uid::from_raw(owner)), None).map_err(unavailable)?;
    }
    let acl = managed_acl(roles, m.is_dir());
    fs::fsetxattr(file, ACL_ACCESS, &acl, fs::XattrFlags::empty()).map_err(unavailable)?;
    if m.is_dir() {
        fs::fsetxattr(file, ACL_DEFAULT, &acl, fs::XattrFlags::empty()).map_err(unavailable)?;
    }
    Ok(true)
}

/// The refusal of a change that existing files don't allow.
pub(super) const OTHER_PEOPLE: &str = "smart-folder-people";
fn other_people() -> crate::operation::Refusal {
    crate::operation::Refusal(
        OTHER_PEOPLE,
        "The files already in this folder were saved for different people or different access, so nothing was changed.".into(),
    )
}

fn named_roles<'a>(people: impl Iterator<Item = (&'a str, bool)>) -> Result<BTreeMap<u32, bool>> {
    let mut roles = BTreeMap::new();
    for (name, edit) in people {
        require(
            roles.insert(share_uid(name)?, edit).is_none(),
            "ambiguous editor UID",
        )?;
    }
    Ok(roles)
}

fn empty(dir: &File) -> Result<bool> {
    use std::os::fd::AsRawFd;
    Ok(std::fs::read_dir(format!(
        "/proc/{}/fd/{}",
        std::process::id(),
        dir.as_raw_fd()
    ))
    .map_err(unavailable)?
    .next()
    .is_none())
}

/// Check existing files against a new set of people while the folder is
/// still shared. `editors` is absent for a read-only change.
pub(super) fn check_people(
    pool: &str,
    layout: &super::Layout,
    folder: &super::Folder,
    users: &BTreeMap<String, String>,
    editors: Option<&BTreeSet<String>>,
) -> Result<()> {
    super::app_folders::settle(pool, layout, folder)?;
    let Some(editors) = editors else {
        let ids = share_uids(users)?;
        let reading = Reading::begin(pool, layout, folder)?;
        read_all(pool, layout, folder, &ids, None, || reading.going())?;
        READABLE
            .lock()
            .map_err(unavailable)?
            .insert(folder.id.clone(), ids);
        return Ok(());
    };
    let reading = Reading::begin(pool, layout, folder)?;
    let dir = root_in_layout(pool, Some(layout), folder)?;
    require(
        dir.metadata().map_err(unavailable)?.uid() == 0,
        "unexpected folder owner",
    )?;
    let mut roles = named_roles(
        users
            .values()
            .map(|name| (name.as_str(), editors.contains(name))),
    )?;
    if empty(&dir)? {
        return Ok(());
    }
    add_deleted(&dir, &mut roles)?;
    walk(&dir, 0, &mut BTreeSet::new(), &mut |fd, meta| {
        reading.going()?;
        entry_matches(fd, meta, &roles)
    })
}

/// Access to an empty folder's root, which a change of editors rewrites.
#[derive(Clone, Serialize, Deserialize)]
#[cfg_attr(test, derive(Default))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct RootAccess {
    mode: u32,
    access: Option<Vec<u8>>,
    default: Option<Vec<u8>>,
}

const ACL_ACCESS: &str = "system.posix_acl_access";
const ACL_DEFAULT: &str = "system.posix_acl_default";

fn read_acl(dir: &File, key: &str) -> Result<Option<Vec<u8>>> {
    let mut buf = vec![0u8; 65536];
    match fs::fgetxattr(dir, key, &mut buf[..]) {
        Ok(n) => {
            buf.truncate(n);
            Ok(Some(buf))
        }
        Err(rustix::io::Errno::NODATA) => Ok(None),
        Err(e) => Err(unavailable(e)),
    }
}

pub(super) fn root_access(
    pool: &str,
    layout: &super::Layout,
    folder: &super::Folder,
) -> Result<RootAccess> {
    let dir = root_in_layout(pool, Some(layout), folder)?;
    Ok(RootAccess {
        mode: dir.metadata().map_err(unavailable)?.mode() & 0o7777,
        access: read_acl(&dir, ACL_ACCESS)?,
        default: read_acl(&dir, ACL_DEFAULT)?,
    })
}

pub(super) fn restore_root_access(
    pool: &str,
    layout: &super::Layout,
    folder: &super::Folder,
    earlier: &RootAccess,
) -> Result<()> {
    let dir = root_in_layout(pool, Some(layout), folder)?;
    if !empty(&dir)? {
        return Ok(());
    }
    for (key, value) in [
        (ACL_ACCESS, &earlier.access),
        (ACL_DEFAULT, &earlier.default),
    ] {
        match value {
            Some(acl) => fs::fsetxattr(&dir, key, acl, fs::XattrFlags::empty()),
            None => match fs::fremovexattr(&dir, key) {
                Err(rustix::io::Errno::NODATA) => Ok(()),
                result => result,
            },
        }
        .map_err(unavailable)?;
    }
    fs::fchmod(&dir, Mode::from_raw_mode(earlier.mode)).map_err(unavailable)?;
    fs::syncfs(&dir).map_err(unavailable)
}

// Never rewrite ACLs or masks on existing files. Every pinned inode must
// have the exact managed inheritance and a known owner.
fn entry_matches(fd: &File, meta: &std::fs::Metadata, roles: &BTreeMap<u32, bool>) -> Result<()> {
    let expected = managed_acl(roles, meta.is_dir());
    let mut actual = vec![0u8; expected.len()];
    let mut matches =
        |key: &str| fs::fgetxattr(fd, key, &mut actual).is_ok_and(|n| actual[..n] == expected[..]);
    if (meta.uid() == 0 || roles.get(&meta.uid()) == Some(&true))
        && matches(ACL_ACCESS)
        && (!meta.is_dir() || matches(ACL_DEFAULT))
    {
        Ok(())
    } else {
        Err(other_people())
    }
}

// Linux posix_acl_xattr.h v2. Named users keep inherited rwx/r-x bits
// on regular files. The file owner and mask omit execute permission.
fn managed_acl(roles: &BTreeMap<u32, bool>, directory: bool) -> Vec<u8> {
    let mut bytes = 2u32.to_le_bytes().to_vec();
    let mut push = |tag: u16, mode: u16, uid: u32| {
        bytes.extend(tag.to_le_bytes());
        bytes.extend(mode.to_le_bytes());
        bytes.extend(uid.to_le_bytes());
    };
    let mode = if directory { 7 } else { 6 };
    push(0x01, mode, u32::MAX);
    for (&uid, &editor) in roles {
        push(0x02, if editor { 7 } else { 5 }, uid);
    }
    push(0x04, 0, u32::MAX);
    push(0x10, mode, u32::MAX);
    push(0x20, 0, u32::MAX);
    bytes
}

fn folder_acl(roles: &BTreeMap<u32, bool>) -> String {
    let mut entries = vec!["user::rwx".to_string()];
    for (uid, edit) in roles {
        entries.push(format!("user:{uid}:{}", if *edit { "rwx" } else { "r-x" }));
    }
    entries.extend(["group::---", "mask::rwx", "other::---"].map(str::to_owned));
    entries.extend(
        entries
            .iter()
            .map(|s| format!("default:{s}"))
            .collect::<Vec<_>>(),
    );
    entries.join(",")
}

#[test]
fn editors_inherit_write_and_readers_only_search_and_read() {
    let acl = folder_acl(&BTreeMap::from([(20001, true), (20002, false)]));
    for prefix in ["", "default:"] {
        for entry in [
            "user:20001:rwx",
            "user:20002:r-x",
            "mask::rwx",
            "group::---",
            "other::---",
        ] {
            assert!(acl.split(',').any(|s| s == format!("{prefix}{entry}")));
        }
    }
}

#[test]
fn existing_writer_files_require_unmodified_masks_and_named_roles() {
    let roles = BTreeMap::from([(20000, true), (20001, false)]);
    let dir = managed_acl(&roles, true);
    let file = managed_acl(&roles, false);
    assert_eq!(&file[..4], &2u32.to_le_bytes());
    assert_eq!(&file[4..8], &[1, 0, 6, 0]);
    assert_eq!(&file[12..16], &[2, 0, 7, 0]);
    assert_eq!(&file[20..24], &[2, 0, 5, 0]);
    assert_eq!(&file[36..40], &[16, 0, 6, 0]);
    assert_eq!(&dir[36..40], &[16, 0, 7, 0]);
    assert_ne!(
        file,
        managed_acl(&BTreeMap::from([(20000, true), (20001, true)]), false)
    );
    assert_ne!(
        file,
        managed_acl(&BTreeMap::from([(20000, true), (20002, false)]), false)
    );
}
// Verify effective access without rewriting existing restrictions. A named
// entry overrides group and other, and is limited by the ACL mask. For
// legacy mode-only content require both possible non-owner classes.
fn readable(uid: u32, owner: u32, mode: u32, directory: bool, acl: Option<&[u8]>) -> bool {
    let need = if directory { 5 } else { 4 };
    let has = |bits: u32| bits & need == need;
    if uid == owner {
        return has(mode >> 6);
    }
    let Some(bytes) = acl else {
        return has(mode >> 3) && has(mode);
    };
    if !bytes.starts_with(&2u32.to_le_bytes()) || !(bytes.len() - 4).is_multiple_of(8) {
        return false;
    }
    let mut named = None;
    let mut mask = None;
    for entry in bytes[4..].as_chunks::<8>().0 {
        let bits = u32::from(u16::from_le_bytes([entry[2], entry[3]]));
        match u16::from_le_bytes([entry[0], entry[1]]) {
            2 if entry[4..] == uid.to_le_bytes() => named = Some(bits),
            16 => mask = Some(bits),
            _ => {}
        }
    }
    named
        .zip(mask)
        .is_some_and(|(entry, mask)| has(entry & mask))
}

/// People who could read every file of a folder when this was last checked
/// without Store. Sharing the folder with them needs no second look.
static READABLE: Mutex<BTreeMap<String, BTreeSet<u32>>> = Mutex::new(BTreeMap::new());

fn share_uids(users: &BTreeMap<String, String>) -> Result<BTreeSet<u32>> {
    users.values().map(|name| share_uid(name)).collect()
}

pub(super) fn check_readers(
    store: &Store,
    pool: &str,
    layout: &super::Layout,
    folder: &super::Folder,
    users: &BTreeMap<String, String>,
) -> Result<()> {
    let ids = share_uids(users)?;
    let checked = READABLE.lock().map_err(unavailable)?;
    if checked
        .get(&folder.id)
        .is_some_and(|all| ids.is_subset(all))
    {
        return Ok(());
    }
    drop(checked);
    let Ok(mount) = super::readiness::mount_id(&home_path(pool, Some(layout), folder)) else {
        return read_all(pool, layout, folder, &ids, None, || Ok(()));
    };
    if let Some(known) = looks()
        .get(&folder.id)
        .and_then(|look| look.answer(mount, &ids))
    {
        return known;
    }
    // Every read can wait long for a disk that fails, and all pools wait for
    // the caller.
    let start = Instant::now();
    let read = if layout.local.damaged.contains(&folder.area)
        || super::parity::rebuild::reading(pool, &folder.area).is_some()
    {
        Err(unavailable(LOOKING))
    } else {
        read_all(pool, layout, folder, &ids, None, || {
            require(start.elapsed() < Duration::from_secs(20), LOOKING)
        })
    };
    if read.as_ref().is_err_and(|e| e.0 != OTHER_PEOPLE) {
        look_aside(store, pool, layout, folder, Look::new(mount, ids))?;
    }
    read
}

const LOOKING: &str = "The server is still looking through this folder. Try again in a minute.";

/// A look through a folder that goes on without Store.
#[derive(Clone)]
struct Look {
    mount: u64,
    ids: BTreeSet<u32>,
    /// How many files and folders it could not read.
    end: Option<(Instant, Result<u64>)>,
}

impl Look {
    fn new(mount: u64, ids: BTreeSet<u32>) -> Self {
        let end = None;
        Self { mount, ids, end }
    }

    /// None when only a new look can tell.
    fn answer(&self, mount: u64, ids: &BTreeSet<u32>) -> Option<Result<()>> {
        let same = self.mount == mount && ids.is_subset(&self.ids);
        match &self.end {
            None => Some(Err(unavailable(LOOKING))),
            Some((_, Ok(_))) if same => Some(Ok(())),
            Some((at, Err(e))) if same && at.elapsed() < Duration::from_secs(60) => {
                Some(Err(e.clone()))
            }
            Some(_) => None,
        }
    }
}

static LOOKS: Mutex<BTreeMap<String, Look>> = Mutex::new(BTreeMap::new());

fn looks() -> std::sync::MutexGuard<'static, BTreeMap<String, Look>> {
    LOOKS.lock().unwrap_or_else(|e| e.into_inner())
}

pub(super) fn unread(folder: &str) -> u64 {
    let looks = looks();
    let end = looks.get(folder).and_then(|look| look.end.as_ref());
    end.and_then(|(_, unread)| unread.as_ref().ok().copied())
        .unwrap_or_default()
}

/// The refresh that follows shares the folder.
fn look_aside(
    store: &Store,
    pool: &str,
    layout: &Layout,
    folder: &super::Folder,
    mut look: Look,
) -> Result<()> {
    let intents = store.journal.intents().cloned();
    let (pool, layout, folder) = (pool.to_owned(), layout.clone(), folder.clone());
    let id = folder.id.clone();
    looks().insert(id.clone(), look.clone());
    let thread = std::thread::Builder::new().name("folder-look".into());
    let started = thread.spawn(move || {
        // A file that the disk can't give back must not keep the others closed.
        // It stays closed for everybody, because its owner and access can't be
        // read.
        let past = Cell::new(0);
        let read = std::panic::AssertUnwindSafe(|| {
            let reading = Reading::begin(&pool, &layout, &folder)?;
            read_all(&pool, &layout, &folder, &look.ids, Some(&past), || {
                reading.going()
            })
        });
        // Without an end the folder would never be looked through again.
        let read = std::panic::catch_unwind(read)
            .unwrap_or_else(|_| Err(unavailable("the look through this folder broke off")));
        match &read {
            Err(e) => tracing::warn!(pool, folder = folder.id, %e, "folder not looked through"),
            Ok(()) if past.get() > 0 => {
                let unread = past.get();
                tracing::warn!(pool, folder = folder.id, unread, "some of it can't be read");
            }
            Ok(()) => (),
        }
        look.end = Some((Instant::now(), read.map(|()| past.get())));
        looks().insert(folder.id, look);
        if let Some(intents) = intents {
            super::readiness::refresh_soon(&intents);
        }
    });
    started.map(drop).map_err(|e| {
        looks().remove(&id);
        unavailable(e)
    })
}

#[test]
fn a_look_through_a_folder_counts_only_for_the_same_mount_and_people() {
    let (one, two) = (BTreeSet::from([1]), BTreeSet::from([1, 2]));
    let mut look = Look::new(7, one.clone());
    assert_eq!(look.answer(8, &two), Some(Err(unavailable(LOOKING))));
    look.end = Some((Instant::now(), Ok(3)));
    assert_eq!(look.answer(7, &one), Some(Ok(())));
    assert_eq!(look.answer(8, &one), None);
    assert_eq!(look.answer(7, &two), None);
    look.end = Some((Instant::now(), Err(other_people())));
    assert_eq!(look.answer(7, &one), Some(Err(other_people())));
}

fn read_all(
    pool: &str,
    layout: &super::Layout,
    folder: &super::Folder,
    ids: &BTreeSet<u32>,
    past: Option<&Cell<u64>>,
    going: impl Fn() -> Result<()>,
) -> Result<()> {
    if ids.is_empty() {
        return Ok(());
    }
    let dir = root_in_layout(pool, Some(layout), folder)?;
    let mut buf = vec![0u8; 65536];
    let mut visit = |fd: &File, m: &std::fs::Metadata| {
        going()?;
        let acl = match fs::fgetxattr(fd, "system.posix_acl_access", &mut buf[..]) {
            Ok(n) => Some(&buf[..n]),
            Err(rustix::io::Errno::NODATA) => None,
            Err(e) if m.ino() != 256 && past.filter(|_| unreadable(e)).is_some_and(count) => {
                return Ok(());
            }
            Err(e) => return Err(unavailable(e)),
        };
        if ids
            .iter()
            .all(|u| readable(*u, m.uid(), m.mode(), m.is_dir(), acl))
        {
            Ok(())
        } else {
            Err(other_people())
        }
    };
    walk_past(&dir, 0, &mut BTreeSet::new(), &mut visit, past)
}

#[test]
fn read_grants_require_traversal_and_the_effective_mask() {
    let mut acl = managed_acl(&BTreeMap::from([(20001, true), (20002, false)]), true);
    assert!(readable(20002, 0, 0o770, true, Some(&acl)));
    assert!(!readable(20003, 0, 0o777, true, Some(&acl)));
    acl[4 + 4 * 8 + 2] = 4;
    assert!(!readable(20002, 0, 0o770, true, Some(&acl)));
    assert!(readable(20002, 0, 0o640, false, Some(&acl)));
    assert!(readable(20002, 0, 0o755, true, None));
    assert!(!readable(20002, 0, 0o700, true, None));
}
