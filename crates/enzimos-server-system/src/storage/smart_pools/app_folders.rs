//! Per-app ID-mapped mounts of Smart Pool folders; mount points exist only while the folder is open.
use super::linux::{command, command_timeout_detached};
use super::readiness::{self, Open};
use super::{Folder, Layout, Result, audit, invalid, require, unavailable, writers};
use crate::operation::{Refusal, valid_id};
use crate::storage::inventory;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::sync::{
    Arc, Mutex, MutexGuard,
    atomic::{AtomicBool, Ordering},
    mpsc,
};
use std::time::{Duration, Instant};

const ROOT: &str = "/run/enzimos-server-system/app-folders";
const RECORDS: &str = "/var/lib/enzimos-server-system/app-folders";
/// How a storage choice names a folder. No share can have such a name.
const PREFIX: &str = "smart:";

/// A folder an app was given, and the user it runs as.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Want {
    pub(crate) folder: String,
    pub(crate) edit: bool,
    pub(crate) uid: u32,
}

pub(crate) fn chosen(choice: &str) -> Option<&str> {
    choice.strip_prefix(PREFIX).filter(|id| valid_id(id))
}

pub(crate) fn path(app: &str, folder: &str, edit: bool) -> String {
    let suffix = if edit { "" } else { ".ro" };
    format!("{ROOT}/{app}/{folder}{suffix}")
}

/// Kept beyond the mount, so that files an app left behind become usable for
/// the others again also after a power cut.
#[derive(Serialize, Deserialize, Clone)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Record {
    app: String,
    folder: String,
    name: String,
    pool: String,
    area: String,
    subvolume: u64,
    edit: bool,
    uid: u32,
    person: u32,
    roles: BTreeMap<u32, bool>,
    /// Files written since this transaction were not looked at yet.
    since: u64,
    /// Nothing was written since.
    clean: bool,
    mount: u64,
}

impl Record {
    fn path(&self) -> String {
        path(&self.app, &self.folder, self.edit)
    }
    fn file(&self) -> PathBuf {
        let suffix = if self.edit { "" } else { ".ro" };
        Path::new(RECORDS).join(format!("{}.{}{suffix}.json", self.app, self.folder))
    }
    fn save(&self) -> Result<()> {
        fs::create_dir_all(RECORDS).map_err(unavailable)?;
        let file = self.file();
        let temp = file.with_extension("new");
        let write = || -> std::io::Result<()> {
            use std::io::Write;
            let mut f = File::create(&temp)?;
            f.write_all(&serde_json::to_vec(self)?)?;
            f.sync_all()?;
            fs::rename(&temp, &file)
        };
        write().map_err(unavailable)
    }
    fn mounted(&self, mounts: &[Mount]) -> bool {
        let path = self.path();
        mounts
            .iter()
            .any(|m| m.path == path && m.id == self.mount && m.root == format!("/f{}", self.folder))
    }
}

fn records() -> Vec<Record> {
    let mut all: Vec<Record> = fs::read_dir(RECORDS)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
        .filter_map(|e| serde_json::from_slice(&fs::read(e.path()).ok()?).ok())
        .collect();
    all.sort_by(|a, b| (&a.app, &a.folder, a.edit).cmp(&(&b.app, &b.folder, b.edit)));
    all
}

struct Mount {
    id: u64,
    device: String,
    root: String,
    path: String,
    writable: bool,
}

fn parse(mountinfo: &str) -> Vec<Mount> {
    let one = |line: &str| {
        let mut f = line.split(' ');
        Some(Mount {
            id: f.next()?.parse().ok()?,
            device: f.nth(1)?.into(),
            root: f.next()?.into(),
            path: f.next()?.into(),
            writable: f.next()?.split(',').any(|o| o == "rw"),
        })
    };
    mountinfo.lines().filter_map(one).collect()
}

fn mounts() -> Result<Vec<Mount>> {
    Ok(parse(
        &fs::read_to_string("/proc/thread-self/mountinfo").map_err(unavailable)?,
    ))
}

/// The app and folder a mount belongs to.
fn owner(path: &str) -> Option<(&str, &str)> {
    let (app, folder) = path
        .strip_prefix(ROOT)?
        .strip_prefix('/')?
        .split_once('/')?;
    let folder = folder.strip_suffix(".ro").unwrap_or(folder);
    valid_id(folder).then_some((app, folder))
}

/// Mounting, withdrawing and repairing take turns. The Store may be held
/// meanwhile, so nothing here waits for it.
fn turn() -> MutexGuard<'static, ()> {
    static TURN: Mutex<()> = Mutex::new(());
    TURN.lock().unwrap_or_else(|e| e.into_inner())
}

/// Files settle on disk with the next commit, which can take this long.
const COMMIT: Duration = Duration::from_secs(40);
const SAVE: Duration = Duration::from_secs(600);

/// The last transaction found in a folder, and what was done about it.
#[derive(Clone, Copy)]
struct Seen {
    at: u64,
    when: Instant,
    settled: bool,
    saved: Instant,
}
static SEEN: Mutex<BTreeMap<PathBuf, Seen>> = Mutex::new(BTreeMap::new());

fn seen() -> MutexGuard<'static, BTreeMap<PathBuf, Seen>> {
    SEEN.lock().unwrap_or_else(|e| e.into_inner())
}

/// An ID map must cover every ID, or the kernel refuses changes to files of
/// people it leaves out.
fn swap(kind: char, a: u32, b: u32) -> String {
    let (low, high) = (a.min(b), a.max(b));
    let mut map = Vec::new();
    let mut add = |inside: u32, outside: u32, count: u32| {
        if count > 0 {
            map.push(format!("{kind}:{inside}:{outside}:{count}"));
        }
    };
    if low == high {
        add(0, 0, u32::MAX);
    } else {
        add(0, 0, low);
        add(low, high, 1);
        add(low + 1, low + 1, high - low - 1);
        add(high, low, 1);
        add(high + 1, high + 1, u32::MAX - high - 1);
    }
    map.join(" ")
}

/// The person an app acts for: the same one as before if possible.
fn person(open: &Open, edit: bool, before: Option<u32>) -> Result<Option<u32>> {
    let names = if edit { &open.editors } else { &open.people };
    let uids = names
        .iter()
        .map(|name| audit::share_uid(name))
        .collect::<Result<BTreeSet<_>>>()?;
    Ok(before
        .filter(|uid| uids.contains(uid))
        .or_else(|| uids.first().copied()))
}

fn generation(dir: &File) -> Result<u64> {
    Ok(writers::recent::fs_info(dir)?.generation)
}

fn open_dir(path: &str) -> Result<File> {
    crate::safe_fs::open_dir(Path::new(path))
        .map(File::from)
        .map_err(unavailable)
}

fn repair(dir: &File, r: &Record, stop: &AtomicBool) -> Result<()> {
    let person = if r.roles.get(&r.person) == Some(&true) {
        r.person
    } else {
        0
    };
    writers::extents::changed(dir, r.since, |inode| {
        require(!stop.load(Ordering::Relaxed), "repair interrupted")?;
        if let Some(file) = inode.open(dir, r.subvolume)? {
            audit::mend(&file, &r.roles, person)?;
        }
        Ok(())
    })
}

/// A record of an earlier mount. The people may have changed since.
fn finish(dir: &File, mut r: Record, subvolume: u64) -> Result<()> {
    if r.subvolume != subvolume {
        r.since = 0;
        r.subvolume = subvolume;
    }
    r.roles = audit::roles(dir)?;
    rustix::fs::syncfs(dir).map_err(unavailable)?;
    repair(dir, &r, &AtomicBool::new(false))?;
    r.clean = true;
    r.save()
}

/// The folder on its home, where owners are what they are on disk.
fn at_home(all: &[Mount], mount: &Mount, folder: &str) -> Option<String> {
    all.iter()
        .find(|h| h.device == mount.device && h.root == "/" && h.writable)
        .map(|h| format!("{}/f{folder}", h.path))
}

/// Refusals an app waits on.
pub(crate) const CLOSED: &str = "app-folder-closed";
pub(crate) const NOBODY: &str = "app-folder-nobody";
pub(crate) const FULL: &str = "app-folder-full";

fn closed() -> Refusal {
    Refusal(
        CLOSED,
        "A Smart Pool folder this app uses isn't open right now. The app starts by itself once it is.".into(),
    )
}

/// A folder as the owner can choose it for an app.
pub(crate) struct Choice {
    pub(crate) value: String,
    pub(crate) name: String,
    pub(crate) pool: String,
    /// Whose files an app that may edit would write.
    pub(crate) person: Option<String>,
}

pub(crate) fn choices() -> Vec<Choice> {
    let open = readiness::open_folders().unwrap_or_default();
    let mut all: Vec<_> = open
        .into_iter()
        .map(|o| Choice {
            person: person(&o, true, None).ok().flatten().and_then(|uid| {
                o.editors
                    .iter()
                    .find(|n| audit::share_uid(n).is_ok_and(|u| u == uid))
                    .cloned()
            }),
            value: format!("{PREFIX}{}", o.folder.id),
            name: o.folder.name,
            pool: o.pool_name,
        })
        .collect();
    all.sort_by(|a, b| (&a.name, &a.pool).cmp(&(&b.name, &b.pool)));
    all
}

/// The name of a folder that is closed now.
pub(crate) fn last_name(id: &str) -> Option<String> {
    records()
        .into_iter()
        .find(|r| r.folder == id)
        .map(|r| r.name)
}

pub(crate) fn check(folder: &str, edit: bool) -> Result<()> {
    let open = readiness::open_folder(folder)?
        .filter(|open| !being_repaired(open))
        .ok_or_else(closed)?;
    person(&open, edit, None)?.ok_or_else(nobody)?;
    require_room(&open, edit)
}

/// Such a folder can only be read, and closes before the repair ends.
fn being_repaired(open: &Open) -> bool {
    super::parity::rebuild::reading(&open.pool, &open.folder.area).is_some()
}

/// Waits for the Store, so never call it during a turn.
fn require_room(open: &Open, edit: bool) -> Result<()> {
    if !edit || has_room(&open.pool, &open.folder.area) {
        return Ok(());
    }
    Err(Refusal(
        FULL,
        "The Smart Pool folder this app saves to is almost full. Free up some space or add a disk."
            .into(),
    ))
}

/// An unclear answer stops nobody. Real faults close the folder.
fn has_room(pool: &str, area: &str) -> bool {
    inventory::SMART
        .get()
        .is_none_or(|mount| super::workloads::has_room(mount.clone(), pool, area).unwrap_or(true))
}

fn nobody() -> Refusal {
    Refusal(
        NOBODY,
        "Nobody can edit this Smart Pool folder, so an app can't save files there. Let someone edit it first.".into(),
    )
}

/// Mounts what an app is about to use.
pub(crate) fn prepare(app: &str, wants: &[Want]) -> Result<()> {
    if wants.is_empty() {
        return Ok(());
    }
    require(!writers::cohort::stopping(), "the server is stopping")?;
    for want in wants {
        check(&want.folder, want.edit)?;
    }
    let _turn = turn();
    for want in wants {
        if !current(app, want)? {
            detach(app, &want.folder)?;
        }
    }
    let known = records();
    let ready = mounts()?;
    for want in wants {
        let before = known
            .iter()
            .find(|r| r.app == app && r.folder == want.folder && r.edit == want.edit);
        if before.is_some_and(|r| r.mounted(&ready)) {
            continue;
        }
        attach(app, want, before)?;
    }
    Ok(())
}

/// Whether the app's mount still is what the owner chose.
fn current(app: &str, want: &Want) -> Result<bool> {
    let Some(r) = records()
        .into_iter()
        .find(|r| r.app == app && r.folder == want.folder && r.edit == want.edit)
    else {
        return Ok(false);
    };
    if r.uid != want.uid || !r.mounted(&mounts()?) {
        return Ok(false);
    }
    let Some(open) = readiness::open_folder(&want.folder)? else {
        return Ok(false);
    };
    Ok(person(&open, want.edit, Some(r.person))? == Some(r.person))
}

fn attach(app: &str, want: &Want, before: Option<&Record>) -> Result<()> {
    let path = path(app, &want.folder, want.edit);
    if let Some(r) = before.filter(|r| !r.clean) {
        let open = readiness::open_folder(&want.folder)?
            .filter(|open| !being_repaired(open))
            .ok_or_else(closed)?;
        let dir = open_dir(&open.path)?;
        finish(&dir, r.clone(), open.folder.subvolume_id)?;
    }
    readiness::while_open(&want.folder, |open| {
        require(!being_repaired(&open), "the folder closes again soon")?;
        let person = person(&open, want.edit, before.map(|r| r.person))?.ok_or_else(nobody)?;
        let dir = open_dir(&open.path)?;
        let mut record = Record {
            app: app.into(),
            folder: want.folder.clone(),
            name: open.folder.name.clone(),
            pool: open.pool.clone(),
            area: open.folder.area.clone(),
            subvolume: open.folder.subvolume_id,
            edit: want.edit,
            uid: want.uid,
            person,
            roles: audit::roles(&dir)?,
            since: generation(&dir)?,
            clean: !want.edit,
            mount: 0,
        };
        require(
            !want.edit || record.roles.get(&person) == Some(&true),
            "folder access not settled",
        )?;
        record.save()?;
        for dir in [ROOT, &format!("{ROOT}/{app}"), &path] {
            match fs::create_dir(dir) {
                Err(e) if e.kind() != std::io::ErrorKind::AlreadyExists => {
                    return Err(unavailable(e));
                }
                _ => {}
            }
        }
        let options = format!(
            "{},nodev,nosuid,noexec,X-mount.idmap={} g:0:0:{}",
            if want.edit { "rw" } else { "ro" },
            swap('u', want.uid, person),
            u32::MAX,
        );
        let done = command("mount", &["--bind", "-o", &options, &open.path, &path])
            .and_then(|_| mounts())
            .and_then(|all| {
                let m = all.iter().find(|m| m.path == path);
                let m = m.filter(|m| m.writable == want.edit);
                record.mount = m.ok_or_else(|| invalid("app folder not mounted"))?.id;
                record.save()
            });
        if done.is_err() {
            let _ = command("umount", &[&path]);
            let _ = fs::remove_dir(&path);
        }
        done
    })
    .map_err(|e| {
        if e.0 == NOBODY {
            e
        } else {
            tracing::warn!(app, folder = %want.folder, %e, "folder not given to the app");
            closed()
        }
    })
}

fn stop_app(app: &str) -> Result<()> {
    let run = |program: &str, args: &[&str]| {
        let key = format!("{app}-{program}-{}", super::nonce()?);
        command_timeout_detached(&key, program, args, Duration::from_secs(25))
    };
    let start = Instant::now();
    loop {
        // Asking Docker itself would start it.
        let state = run(
            "systemctl",
            &[
                "show",
                "--property=ActiveState",
                "--value",
                "docker.service",
            ],
        )?;
        match state.trim() {
            "inactive" | "failed" => return Ok(()),
            "active" | "reloading" => break,
            _ => {}
        }
        require(
            start.elapsed() < Duration::from_secs(20),
            "Docker is still changing its state",
        )?;
        std::thread::sleep(Duration::from_millis(100));
    }
    let filter = format!(
        "label=com.docker.compose.project={}",
        crate::apps::runtime::project(app)
    );
    let running = || run("docker", &["ps", "-q", "--no-trunc", "--filter", &filter]);
    for wait in ["10", "0"] {
        let list = running()?;
        let ids = crate::apps::runtime::parse_object_ids(&list);
        if ids.is_empty() {
            return Ok(());
        }
        let mut args = vec!["stop", "-t", wait];
        args.extend(ids.iter().map(String::as_str));
        let _ = run("docker", &args);
    }
    require(running()?.trim().is_empty(), "the app is still running")
}

/// Stops an app and takes one folder away from it.
fn detach(app: &str, folder: &str) -> Result<()> {
    for edit in [true, false] {
        let path = path(app, folder, edit);
        let all = mounts()?;
        let mounted = all.iter().find(|m| m.path == path);
        if let Some(m) = mounted {
            stop_app(app)?;
            if let Some(dir) = at_home(&all, m, folder).filter(|_| edit) {
                repaired(app, folder, dir);
            }
            command("umount", &[&path])?;
            // Started while its containers were being stopped.
            stop_app(app)?;
        }
        match fs::remove_dir(&path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(unavailable(e)),
            _ => {}
        }
        let _ = fs::remove_dir(format!("{ROOT}/{app}"));
    }
    Ok(())
}

/// A lost disk can keep a read waiting forever, and must not keep the folder
/// from closing. What is left is done before the folder opens again.
fn repaired(app: &str, folder: &str, dir: String) {
    let Some(r) = records()
        .into_iter()
        .find(|r| r.app == app && r.folder == folder && r.edit)
    else {
        return;
    };
    let stop = Arc::new(AtomicBool::new(false));
    let (tell, done) = mpsc::channel();
    let thread = std::thread::spawn({
        let (r, stop) = (r.clone(), stop.clone());
        move || {
            let result = open_dir(&dir).and_then(|dir| {
                rustix::fs::syncfs(&dir).map_err(unavailable)?;
                repair(&dir, &r, &stop)
            });
            let _ = tell.send(result);
        }
    });
    match done.recv_timeout(Duration::from_secs(20)) {
        Ok(Ok(())) => {
            let clean = Record { clean: true, ..r };
            if let Err(e) = clean.save() {
                tracing::warn!(app, folder, %e, "files will be checked again");
            }
        }
        Ok(Err(e)) => tracing::warn!(app, folder, %e, "files not checked yet"),
        Err(_) => {
            stop.store(true, Ordering::Relaxed);
            tracing::warn!(app, folder, "files not checked yet");
            return;
        }
    }
    let _ = thread.join();
}

/// Nothing can write to the home until this is dropped.
pub(super) struct Still(File);

impl Drop for Still {
    fn drop(&mut self) {
        if let Err(e) = freeze(&self.0, false) {
            tracing::error!(%e, "a home could not be released");
        }
    }
}

#[allow(unsafe_code, reason = "Freezing a filesystem has no safe wrapper")]
fn freeze(dir: &File, on: bool) -> std::io::Result<()> {
    use linux_raw_sys::ioctl::{FIFREEZE, FITHAW};
    use std::os::fd::AsRawFd;
    let request = if on { FIFREEZE } else { FITHAW };
    // SAFETY: Both requests ignore their argument, and the directory stays open.
    match unsafe { libc::ioctl(dir.as_raw_fd(), request as _, 0) } {
        0 => Ok(()),
        _ => Err(std::io::Error::last_os_error()),
    }
}

// A folder can also be written through a local path without an app mount.
fn parity_root(m: &Mount) -> bool {
    let Some((pool, home)) = m
        .path
        .strip_prefix("/run/enzimos-server/pools/")
        .and_then(|p| p.split_once("/p"))
    else {
        return false;
    };
    m.root == "/" && m.writable && valid_id(pool) && valid_id(home)
}

fn pinned(m: &Mount) -> Option<File> {
    let fd = crate::safe_fs::open_dir(Path::new(&m.path)).ok()?;
    (crate::storage::way::mount_id(&fd).ok()? == m.id).then(|| File::from(fd))
}

/// ExecStopPost runs even after SIGKILL. Thaw before quota cleanup can write.
pub fn thaw_parity() {
    for m in mounts()
        .unwrap_or_default()
        .iter()
        .filter(|m| parity_root(m))
    {
        if let Some(dir) = pinned(m)
            && freeze(&dir, false).is_ok()
        {
            tracing::info!(
                home = m.path,
                "released a parity folder after the service stopped"
            );
        }
    }
}

/// The thread keeps the guard until the sample ends or its deadline passes,
/// even if a disk stops answering in the middle of a read.
pub(super) fn hold(home: &str, end: Instant) -> Option<mpsc::Sender<()>> {
    let end = end.min(Instant::now() + Duration::from_secs(5));
    let all = mounts().ok()?;
    let dir = pinned(all.iter().find(|m| m.path == home && parity_root(m))?)?;
    let (release, wait) = mpsc::channel();
    let (ready, frozen) = mpsc::sync_channel(0);
    let path = home.to_owned();
    std::thread::Builder::new()
        .name("parity-hold".into())
        .spawn(move || {
            let left = || end.saturating_duration_since(Instant::now());
            if rustix::fs::syncfs(&dir).is_err() || left().is_zero() || freeze(&dir, true).is_err()
            {
                return;
            }
            let _still = Still(dir);
            if ready.send(()).is_ok() {
                tracing::info!(home = path, "paused saves to read parity counters");
                let _ = wait.recv_timeout(left());
            }
        })
        .ok()?;
    frozen
        .recv_timeout(end.saturating_duration_since(Instant::now()))
        .ok()?;
    Some(release)
}

/// Takes a folder away from every app. Runs before the folder closes.
pub(super) fn withdraw(folder: &str) -> Result<()> {
    if !Path::new(ROOT).is_dir() {
        return Ok(());
    }
    let _turn = turn();
    let mut result = Ok(());
    for app in users(folder)? {
        if let Err(e) = detach(&app, folder) {
            tracing::warn!(app, folder, %e, "app keeps a folder open");
            result = Err(e);
        }
    }
    result
}

pub(super) fn mounted(folder: &str) -> Result<bool> {
    Ok(!users(folder)?.is_empty())
}

fn users(folder: &str) -> Result<BTreeSet<String>> {
    Ok(mounts()?
        .iter()
        .filter_map(|m| owner(&m.path))
        .filter(|(_, f)| *f == folder)
        .map(|(app, _)| app.to_owned())
        .collect())
}

/// For the service stop hook, also after a crash.
pub(super) fn cleanup() -> Result<()> {
    let all = mounts()?;
    for m in all.iter().filter(|m| owner(&m.path).is_some()) {
        // A crash can leave the home held.
        if let Ok(dir) = open_dir(&m.path) {
            let _ = freeze(&dir, false);
        }
    }
    let folders: BTreeSet<String> = all
        .iter()
        .filter_map(|m| owner(&m.path))
        .map(|(_, f)| f.to_owned())
        .collect();
    let mut result = Ok(());
    for folder in folders {
        result = result.and(withdraw(&folder));
    }
    result
}

/// Finishes what apps left behind in a folder, before its files are checked.
pub(super) fn settle(pool: &str, layout: &Layout, folder: &Folder) -> Result<()> {
    let _turn = turn();
    let all: Vec<_> = records()
        .into_iter()
        .filter(|r| r.folder == folder.id && !r.clean)
        .collect();
    if all.is_empty() {
        return Ok(());
    }
    require(
        super::parity::rebuild::reading(pool, &folder.area).is_none(),
        "the folder can only be read during the repair",
    )?;
    let dir = audit::root_in_layout(pool, Some(layout), folder)?;
    let mounts = mounts()?;
    for r in all {
        if r.mounted(&mounts) {
            rustix::fs::syncfs(&dir).map_err(unavailable)?;
            repair(&dir, &r, &AtomicBool::new(false))?;
        } else {
            finish(&dir, r, folder.subvolume_id)?;
        }
    }
    Ok(())
}

/// Looks after the folders in use. Reads nothing while nothing was written, so
/// disks can sleep. Returns the apps to stop because their folder is full.
pub(crate) fn watch() -> BTreeSet<String> {
    let mut full = BTreeSet::new();
    let mut homes = BTreeMap::new();
    for r in records().into_iter().filter(|r| r.edit) {
        if let Err(e) = tend(&r) {
            tracing::debug!(app = %r.app, folder = %r.folder, %e, "files not checked yet");
            continue;
        }
        let room = homes
            .entry((r.pool.clone(), r.area.clone()))
            .or_insert_with(|| has_room(&r.pool, &r.area));
        if !*room {
            full.insert(r.app);
        }
    }
    full
}

fn tend(r: &Record) -> Result<()> {
    let _turn = turn();
    let all = mounts()?;
    let path = r.path();
    let home = all
        .iter()
        .find(|m| m.path == path && m.id == r.mount)
        .and_then(|m| at_home(&all, m, &r.folder))
        .ok_or_else(|| invalid("folder not in use"))?;
    let dir = open_dir(&home)?;
    let at = generation(&dir)?;
    let now = Instant::now();
    let key = r.file();
    let last = seen().get(&key).copied();
    let mut next = last.unwrap_or(Seen {
        at: r.since,
        when: now,
        settled: false,
        saved: now,
    });
    let moved = next.at != at;
    if !moved && next.settled {
        return Ok(());
    }
    // Files of the last transaction may have reached the tree only now.
    let since = r.since.max(next.at.min(at));
    repair(
        &dir,
        &Record { since, ..r.clone() },
        &AtomicBool::new(false),
    )?;
    if moved {
        next.at = at;
        next.when = now;
        next.settled = false;
    } else {
        next.settled = next.when.elapsed() > COMMIT;
    }
    if since > r.since && (next.settled || next.saved.elapsed() > SAVE) {
        Record { since, ..r.clone() }.save()?;
        next.saved = now;
    }
    seen().insert(key, next);
    Ok(())
}

/// Forgets apps that are gone.
pub(crate) fn forget(installed: &BTreeSet<&str>) -> Result<()> {
    for app in in_use() {
        if !installed.contains(app.as_str()) {
            release(&app, &[])?;
        }
    }
    let _turn = turn();
    for r in records() {
        if r.clean && !installed.contains(r.app.as_str()) {
            fs::remove_file(r.file()).map_err(unavailable)?;
        }
    }
    Ok(())
}

/// Takes folders away from an app that no longer has them, or was stopped.
pub(crate) fn release(app: &str, keep: &[Want]) -> Result<()> {
    let _turn = turn();
    let stale: BTreeSet<String> = mounts()?
        .iter()
        .filter(|m| owner(&m.path).is_some_and(|(a, _)| a == app))
        .filter(|m| !keep.iter().any(|w| path(app, &w.folder, w.edit) == m.path))
        .filter_map(|m| owner(&m.path).map(|(_, f)| f.to_owned()))
        .collect();
    for folder in stale {
        detach(app, &folder)?;
    }
    Ok(())
}

fn in_use() -> BTreeSet<String> {
    mounts()
        .unwrap_or_default()
        .iter()
        .filter_map(|m| owner(&m.path))
        .map(|(app, _)| app.to_owned())
        .collect()
}

/// Whether every folder of the app is mounted as chosen.
pub(crate) fn holds(app: &str, wants: &[Want]) -> bool {
    let _turn = turn();
    wants.iter().all(|w| current(app, w).unwrap_or(false))
}

#[test]
fn the_app_and_one_person_trade_places_and_every_id_is_covered() {
    for (a, b) in [
        (150, 20001),
        (20001, 150),
        (0, 20000),
        (20000, 20001),
        (5, 5),
    ] {
        let map = swap('u', a, b);
        let (mut next, mut there) = (0u64, BTreeMap::new());
        for part in map.split(' ') {
            let n: Vec<u64> = part
                .split(':')
                .skip(1)
                .map(|v| v.parse().unwrap())
                .collect();
            assert_eq!(n[0], next, "{map}");
            next = n[0] + n[2];
            if n[0] != n[1] {
                there.insert(n[0], n[1]);
            }
        }
        assert_eq!(next, u64::from(u32::MAX));
        let (a, b) = (u64::from(a), u64::from(b));
        let swapped = if a == b {
            BTreeMap::new()
        } else {
            BTreeMap::from([(a, b), (b, a)])
        };
        assert_eq!(there, swapped);
    }
}

#[test]
fn only_private_parity_roots_are_thawed_after_a_crash() {
    let path = super::parity::mount_path(&"a".repeat(32), &"b".repeat(32));
    let root = |path: &str, sub: &str| {
        let line = format!("42 1 0:27 {sub} {path} rw - btrfs /dev/md0 rw");
        parity_root(&parse(&line)[0])
    };
    assert!(root(&path, "/"));
    assert!(!root(&path, "/files"));
    assert!(!root(&format!("{path}/folder"), "/"));
    assert!(!root(&path.replace("/pbbbb", "/abbbb"), "/"));
    assert!(!root("/srv/pools/home", "/"));
}
