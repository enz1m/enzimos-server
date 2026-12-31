//! `share-files-open` / `share-files-undo`: adds permission bits on adopted files without changing owners or groups.

use std::collections::HashMap;
use std::fs::File;
use std::io::{self, Read, Seek, Write};
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use enzimos_server_protocol::PoolKind;
use serde_json::{Value, json};

use super::state::{Durable, ManagedPool, StateFiles};
use super::{POOL_ROOT, health, param_str, way};
use crate::operation::Refusal;
use crate::provider::{ProgressFn, Provider, RunFuture};
use crate::safe_fs;

/// The former permissions, one file per pool, see [`record_of`].
const RECORDS: &str = "/var/lib/enzimos-server-system/file-rights";
/// Folders that apps and Docker keep their own data in.
const APP_FOLDERS: [&str; 2] = ["appdata", "system"];
/// Permissions are changed after this many were recorded durably. Each keeps a
/// file open until then.
const BATCH: usize = 256;

/// `share-files-open`: `{pool, shares: [name]}`.
pub struct Open {
    pub state: StateFiles,
}

/// `share-files-undo`: `{pool}`.
pub struct Undo {
    pub state: StateFiles,
}

impl Provider for Open {
    fn name(&self) -> &'static str {
        "share-files-open"
    }

    fn plan(&self, params: &Value) -> Result<Value, Refusal> {
        let pool = find(&self.state, param_str(params, "pool")?)?;
        let names: Vec<String> = serde_json::from_value(params["shares"].clone())
            .map_err(|_| Refusal("request-invalid", "shares must be a list of names".into()))?;
        let folders = folders(&self.state, &pool, &names)?;
        let app_data = folders.iter().any(|f| holds_app_data(f));
        if app_data && folders.len() > 1 {
            return Err(Refusal(
                "request-invalid",
                "choose a folder with app data on its own".into(),
            ));
        }
        let survey = Survey::of(&trees(&pool, &folders)?)?;
        if survey.files + survey.folders == 0 {
            return Err(Refusal(
                "no-change",
                "everyone with access can already change these files".into(),
            ));
        }
        Ok(json!({
            "pool": pool.name,
            "shares": names,
            "openFiles": survey.files,
            "openFolders": survey.folders,
            "leftFiles": survey.left,
            "appData": app_data,
            "stepIds": ["share-files-open"],
        }))
    }

    fn run(&self, plan: Value, progress: ProgressFn) -> RunFuture {
        let state = self.state.clone();
        in_background(plan, move |name, plan| {
            progress("share-files-open");
            let pool = find(&state, name)?;
            let names: Vec<String> = serde_json::from_value(plan["shares"].clone())
                .map_err(|_| Refusal("request-invalid", "shares".into()))?;
            let trees = trees(&pool, &folders(&state, &pool, &names)?)?;
            // Counted again: a link may have appeared outside the shares.
            let survey = Survey::of(&trees)?;
            let mut record =
                Record::open(Path::new(RECORDS), &record_of(&pool)).map_err(failed(RECORDS))?;
            for tree in &trees {
                walk(tree, &mut |found| {
                    if let Some(mode) = survey.wanted(&found) {
                        record.add(tree, &found, mode)?;
                    }
                    Ok(())
                })
                .and_then(|()| record.apply())
                .map_err(failed(&tree.base))?;
            }
            Ok(json!({ "pool": name, "changed": record.changed }))
        })
    }
}

impl Provider for Undo {
    fn name(&self) -> &'static str {
        "share-files-undo"
    }

    fn plan(&self, params: &Value) -> Result<Value, Refusal> {
        let pool = find(&self.state, param_str(params, "pool")?)?;
        let count = recorded(&pool)
            .ok_or_else(|| Refusal("no-change", "no permissions were changed".into()))?;
        check_shown(&pool)?;
        Ok(json!({
            "pool": pool.name,
            "restoreFiles": count,
            "stepIds": ["share-files-undo"],
        }))
    }

    fn run(&self, plan: Value, progress: ProgressFn) -> RunFuture {
        let state = self.state.clone();
        in_background(plan, move |name, _| {
            progress("share-files-undo");
            let pool = find(&state, name)?;
            check_shown(&pool)?;
            let (restored, left) = undo(Path::new(RECORDS), &record_of(&pool), &datasets(&pool))
                .map_err(failed("the former permissions"))?;
            Ok(json!({ "pool": name, "restored": restored, "left": left }))
        })
    }
}

fn failed(what: &str) -> impl Fn(io::Error) -> Refusal + '_ {
    move |e| Refusal("command-failed", format!("{what}: {e}"))
}

fn in_background(
    plan: Value,
    work: impl FnOnce(&str, &Value) -> Result<Value, Refusal> + Send + 'static,
) -> RunFuture {
    Box::pin(async move {
        tokio::task::spawn_blocking(move || {
            let name = param_str(&plan, "pool")?;
            let key = format!("{name}/file-rights");
            if health::replacing(name) || !health::claim(&key) {
                return Err(Refusal(
                    "operation-running",
                    format!("{name} is busy with another change"),
                ));
            }
            let result = work(name, &plan);
            health::release(&key);
            result
        })
        .await
        .map_err(|e| Refusal("internal", e.to_string()))?
    })
}

fn find(state: &StateFiles, name: &str) -> Result<ManagedPool, Refusal> {
    let Durable { pools, foreign, .. } = state.durable_checked()?;
    let came = |p: &ManagedPool| p.array.is_some() || p.is_adopted_cache();
    pools
        .into_iter()
        .find(|p| p.name == name && (came(p) || foreign.contains(name)))
        .ok_or_else(|| Refusal("pool-not-found", format!("{name} was not adopted")))
}

/// The folders of the chosen shares, which must all be on the pool.
fn folders(
    state: &StateFiles,
    pool: &ManagedPool,
    names: &[String],
) -> Result<Vec<PathBuf>, Refusal> {
    let root = format!("{POOL_ROOT}/{}/", pool.name);
    let durable = state.durable_checked()?;
    let shares = &durable.shares;
    for share in shares.iter().filter(|s| names.contains(&s.name)) {
        super::shares::require_shown(&durable, &share.source)?;
    }
    let mut folders = names
        .iter()
        .map(|name| {
            shares
                .iter()
                .find(|s| &s.name == name)
                .and_then(|s| s.path.strip_prefix(&root))
                .filter(|f| !f.is_empty())
                .map(PathBuf::from)
                .ok_or_else(|| Refusal("share-not-found", format!("{name} on {}", pool.name)))
        })
        .collect::<Result<Vec<_>, _>>()?;
    folders.sort();
    folders.dedup();
    // Of a share inside another, only the outer folder.
    let all = folders.clone();
    folders.retain(|f| !all.iter().any(|o| o != f && f.starts_with(o)));
    if folders.is_empty() {
        return Err(Refusal("request-invalid", "no shares were chosen".into()));
    }
    Ok(folders)
}

fn holds_app_data(folder: &Path) -> bool {
    folder.iter().next().is_some_and(|top| {
        APP_FOLDERS
            .iter()
            .any(|a| top.to_string_lossy().eq_ignore_ascii_case(a))
    })
}

/// One share's folder on one disk.
#[derive(Debug)]
struct Tree {
    /// The disk's mount point.
    base: String,
    folder: PathBuf,
    /// The pool's other datasets.
    inside: Datasets,
    /// The folders of datasets that aren't open. Other files can show there.
    closed: Vec<PathBuf>,
}

/// The mount points of the pool's file systems.
fn bases(pool: &ManagedPool) -> Vec<String> {
    match &pool.array {
        Some(array) => array.disks.iter().map(|d| d.mount.clone()).collect(),
        None => vec![format!("{POOL_ROOT}/{}", pool.name)],
    }
}

fn check_open(pool: &ManagedPool) -> Result<(), Refusal> {
    if bases(pool).iter().all(|b| super::mounted_at(b)) {
        return Ok(());
    }
    Err(Refusal("locked", format!("{} isn't open", pool.name)))
}

/// The datasets of a ZFS pool that can be mounted, and whether each is.
fn mounted_datasets(pool: &ManagedPool) -> Result<Vec<(String, bool)>, Refusal> {
    if pool.kind != PoolKind::Zfs || pool.is_adopted_cache() {
        return Ok(Vec::new());
    }
    let columns = "name,mounted,canmount";
    let args = [
        "list",
        "-H",
        "-r",
        "-t",
        "filesystem",
        "-o",
        columns,
        &pool.name,
    ];
    let listed = super::run("command-failed", "zfs", &args)?;
    let rows = listed.lines().filter_map(|l| {
        let [name, mounted, canmount] =
            <[&str; 3]>::try_from(l.split('\t').collect::<Vec<_>>()).ok()?;
        (canmount != "off").then(|| (name.to_owned(), mounted == "yes"))
    });
    Ok(rows.collect())
}

/// Refuses to undo while a dataset whose files were changed is closed: others show there.
fn check_shown(pool: &ManagedPool) -> Result<(), Refusal> {
    check_open(pool)?;
    let listed = mounted_datasets(pool)?;
    if listed.is_empty() {
        return Ok(());
    }
    let mounted: HashMap<&Path, bool> = (listed.iter())
        .map(|(name, mounted)| (Path::new(name), *mounted))
        .collect();
    let bytes = std::fs::read(Path::new(RECORDS).join(record_of(pool)))
        .map_err(failed("the former permissions"))?;
    for path in bytes.split(|b| *b == 0).skip(1).step_by(2) {
        let path = Path::new(&pool.name).join(std::ffi::OsStr::from_bytes(path));
        let dataset = path.ancestors().find(|p| mounted.contains_key(p));
        if let Some(closed) = dataset.filter(|d| !mounted[d]) {
            return Err(Refusal(
                "folder-closed",
                format!("{} isn't open", closed.display()),
            ));
        }
    }
    Ok(())
}

fn trees(pool: &ManagedPool, folders: &[PathBuf]) -> Result<Vec<Tree>, Refusal> {
    check_open(pool)?;
    let inside = datasets(pool);
    let closed: Vec<PathBuf> = (mounted_datasets(pool)?.into_iter())
        .filter(|(_, mounted)| !mounted)
        .filter_map(|(name, _)| Some(Path::new(&name).strip_prefix(&pool.name).ok()?.into()))
        .collect();
    Ok(bases(pool)
        .into_iter()
        .flat_map(|base| {
            let (inside, closed) = (&inside, &closed);
            folders.iter().map(move |f| Tree {
                base: base.clone(),
                folder: f.clone(),
                inside: inside.clone(),
                closed: closed.clone(),
            })
        })
        .collect())
}

/// The ZFS pool whose datasets may be mounted inside it, each at the folder with its name.
#[derive(Clone, Debug, Default)]
struct Datasets(Option<String>);

fn datasets(pool: &ManagedPool) -> Datasets {
    Datasets((pool.kind == PoolKind::Zfs).then(|| pool.name.clone()))
}

/// Which mounts belong to the pool. Everything else that is mounted in its folder, also a part
/// of the same file system, is left alone.
struct Mounts<'a> {
    mounted: way::Datasets,
    inside: &'a Datasets,
}

impl<'a> Mounts<'a> {
    fn of(inside: &'a Datasets) -> io::Result<Self> {
        let mounted = way::Datasets::mounted()?;
        Ok(Self { mounted, inside })
    }

    /// Whether what is at `path`, on the mount `there`, belongs to the folder on the mount `id`.
    fn goes_on(&self, id: u64, there: u64, path: &Path) -> bool {
        id == there
            || self.inside.0.as_ref().is_some_and(|pool| {
                let dataset = Path::new(pool).join(path);
                self.mounted.at(there).map(Path::new) == Some(&dataset)
            })
    }

    /// What is at `path` below `base`, unless something else is mounted on the way.
    fn open(&self, base: &OwnedFd, path: &Path) -> io::Result<Option<(OwnedFd, u64)>> {
        let mut at = base.try_clone()?;
        let mut id = way::mount_id(&at)?;
        let mut so_far = PathBuf::new();
        for part in path {
            at = safe_fs::handle(&at, part)?;
            so_far.push(part);
            let there = way::mount_id(&at)?;
            if !self.goes_on(id, there, &so_far) {
                return Ok(None);
            }
            id = there;
        }
        Ok(Some((at, id)))
    }
}

struct Found {
    /// Below the tree's base.
    path: PathBuf,
    stat: std::fs::Metadata,
    /// Opened without following a link.
    fd: OwnedFd,
}

/// Every file and folder inside the tree, but not the share's folder itself.
/// Never follows a link and never leaves the tree's file systems.
fn walk(tree: &Tree, each: &mut impl FnMut(Found) -> io::Result<()>) -> io::Result<()> {
    let mounts = Mounts::of(&tree.inside)?;
    let base = safe_fs::open_dir(Path::new(&tree.base))?;
    let mut waiting = vec![(tree.folder.clone(), None)];
    while let Some((folder, device)) = waiting.pop() {
        let (at, id) = match mounts.open(&base, &folder) {
            Ok(Some(found)) => found,
            Ok(None) => continue,
            // Not every disk has every folder, and one can be removed or replaced since its
            // parent was read.
            Err(e) if gone(&e) => continue,
            Err(e) => return Err(e),
        };
        let dir = match safe_fs::open_dir_beneath(&at, Path::new("")) {
            Ok(dir) => dir,
            Err(e) if gone(&e) => continue,
            Err(e) => return Err(e),
        };
        let device = match device {
            Some(device) => device,
            None => std::fs::metadata(by_fd(&dir))?.dev(),
        };
        for entry in std::fs::read_dir(by_fd(&dir))? {
            let name = entry?.file_name();
            let fd = match safe_fs::handle(&dir, &name) {
                Ok(fd) => fd,
                Err(e) if gone(&e) => continue,
                Err(e) => return Err(e),
            };
            let stat = std::fs::metadata(by_fd(&fd))?;
            let path = folder.join(&name);
            if tree.closed.contains(&path) {
                continue;
            }
            let there = way::mount_id(&fd)?;
            // A Btrfs subvolume has its own device on the same mount.
            if !mounts.goes_on(id, there, &path)
                || there == id && stat.dev() != device
                || !(stat.is_file() || stat.is_dir())
            {
                continue;
            }
            if stat.is_dir() {
                waiting.push((path.clone(), Some(stat.dev())));
            }
            each(Found { path, stat, fd })?;
        }
    }
    Ok(())
}

fn gone(e: &io::Error) -> bool {
    matches!(
        e.raw_os_error(),
        Some(libc::ENOENT | libc::ELOOP | libc::ENOTDIR)
    )
}

fn by_fd(fd: &OwnedFd) -> String {
    format!("/proc/self/fd/{}", fd.as_raw_fd())
}

/// The mode that lets everyone read and change it, and open a folder or run a
/// program that someone could already run.
fn opened(mode: u32, folder: bool) -> u32 {
    let run = folder || mode & 0o111 != 0;
    mode | 0o666 | if run { 0o111 } else { 0 }
}

/// What would change, and which files are also linked from elsewhere.
#[derive(Default)]
struct Survey {
    files: u64,
    folders: u64,
    /// Files left as they are.
    left: u64,
    /// By device and inode: how many links are elsewhere.
    links: HashMap<(u64, u64), u64>,
}

impl Survey {
    fn of(trees: &[Tree]) -> Result<Self, Refusal> {
        let mut survey = Self::default();
        let mut linked = HashMap::new();
        for tree in trees {
            walk(tree, &mut |found| {
                let stat = &found.stat;
                let mode = stat.mode() & 0o7777;
                if opened(mode, stat.is_dir()) == mode {
                    return Ok(());
                }
                if stat.is_dir() {
                    survey.folders += 1;
                } else if mode & 0o6000 != 0 {
                    survey.left += 1;
                } else if stat.nlink() > 1 {
                    *linked
                        .entry((stat.dev(), stat.ino()))
                        .or_insert(stat.nlink()) -= 1;
                } else {
                    survey.files += 1;
                }
                Ok(())
            })
            .map_err(failed(&tree.base))?;
        }
        for left in linked.values() {
            if *left == 0 {
                survey.files += 1;
            } else {
                survey.left += 1;
            }
        }
        survey.links = linked;
        Ok(survey)
    }

    /// The new mode for what was found, or none to leave it.
    fn wanted(&self, found: &Found) -> Option<u32> {
        let stat = &found.stat;
        let mode = stat.mode() & 0o7777;
        let new = opened(mode, stat.is_dir());
        let all_here = stat.is_dir()
            || (mode & 0o6000 == 0
                && (stat.nlink() == 1 || self.links.get(&(stat.dev(), stat.ino())) == Some(&0)));
        (new != mode && all_here).then_some(new)
    }
}

// Format: `OLD NEW INODE BASE\0<relpath>\0`; flushed to disk before changing each file.
struct Record {
    file: File,
    waiting: Vec<(OwnedFd, u32)>,
    entries: Vec<u8>,
    changed: u64,
}

impl Record {
    fn open(dir: &Path, pool: &str) -> io::Result<Self> {
        std::fs::create_dir_all(dir)?;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
        let mut file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(dir.join(pool))?;
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)?;
        // What a power cut left half written changed no file.
        let whole = complete(&bytes);
        file.set_len(whole as u64)?;
        file.seek(io::SeekFrom::End(0))?;
        File::open(dir)?.sync_all()?;
        Ok(Self {
            file,
            waiting: Vec::new(),
            entries: Vec::new(),
            changed: 0,
        })
    }

    fn add(&mut self, tree: &Tree, found: &Found, mode: u32) -> io::Result<()> {
        let old = found.stat.mode() & 0o7777;
        write!(
            self.entries,
            "{old:o} {mode:o} {} {}\0",
            found.stat.ino(),
            tree.base
        )?;
        self.entries
            .extend_from_slice(found.path.as_os_str().as_bytes());
        self.entries.push(0);
        self.waiting.push((found.fd.try_clone()?, mode));
        if self.waiting.len() == BATCH {
            self.apply()?;
        }
        Ok(())
    }

    fn apply(&mut self) -> io::Result<()> {
        self.file.write_all(&self.entries)?;
        self.file.sync_data()?;
        self.entries.clear();
        for (fd, mode) in self.waiting.drain(..) {
            std::fs::set_permissions(by_fd(&fd), std::fs::Permissions::from_mode(mode))?;
            self.changed += 1;
        }
        Ok(())
    }
}

/// How many bytes hold complete entries.
fn complete(bytes: &[u8]) -> usize {
    let mut ends = bytes
        .iter()
        .enumerate()
        .filter(|(_, b)| **b == 0)
        .map(|(i, _)| i + 1);
    let mut whole = 0;
    while let (Some(_), Some(end)) = (ends.next(), ends.next()) {
        whole = end;
    }
    whole
}

/// Puts the recorded permissions back, newest first. What was changed again
/// since, moved or deleted stays as it is.
fn undo(dir: &Path, record: &str, inside: &Datasets) -> io::Result<(u64, u64)> {
    let mounts = Mounts::of(inside)?;
    let path = dir.join(record);
    let bytes = std::fs::read(&path)?;
    let parts: Vec<&[u8]> = bytes[..complete(&bytes)].split(|b| *b == 0).collect();
    let (mut restored, mut left) = (0, 0);
    let mut bases: HashMap<&str, OwnedFd> = HashMap::new();
    for entry in parts.as_chunks::<2>().0.iter().rev() {
        let head = std::str::from_utf8(entry[0]).map_err(io::Error::other)?;
        let mut fields = head.splitn(4, ' ');
        let mut number = |radix| {
            fields
                .next()
                .and_then(|f| u64::from_str_radix(f, radix).ok())
                .ok_or_else(|| io::Error::other("the record is damaged"))
        };
        let (old, new, inode) = (number(8)? as u32, number(8)? as u32, number(10)?);
        let base = fields.next().unwrap_or_default();
        if !bases.contains_key(base) {
            bases.insert(base, safe_fs::open_dir(Path::new(base))?);
        }
        let rel = Path::new(std::ffi::OsStr::from_bytes(entry[1]));
        let fd = match mounts.open(&bases[base], rel) {
            Ok(Some((fd, _))) => fd,
            Ok(None) => {
                left += 1;
                continue;
            }
            Err(e) if gone(&e) => {
                left += 1;
                continue;
            }
            Err(e) => return Err(e),
        };
        let stat = std::fs::metadata(by_fd(&fd))?;
        let mode = stat.mode() & 0o7777;
        if stat.ino() == inode && mode == new {
            std::fs::set_permissions(by_fd(&fd), std::fs::Permissions::from_mode(old))?;
            restored += 1;
        } else if stat.ino() != inode || mode != old {
            left += 1;
        }
    }
    // Before the record goes, the old permissions must be on the disks.
    for base in bases.values() {
        rustix::fs::syncfs(base)?;
    }
    std::fs::remove_file(&path)?;
    Ok((restored, left))
}

/// The file with a pool's former permissions. That of a pool from another system names the pool
/// itself too: a later one can get the same name.
fn record_of(pool: &ManagedPool) -> String {
    if pool.array.is_some() || pool.is_adopted_cache() {
        return pool.name.clone();
    }
    format!("{}.{}{}", pool.name, pool.uuid, pool.pool_guid)
}

/// Whether some files or folders got more permissions.
pub fn is_recorded(pool: &ManagedPool) -> bool {
    std::fs::metadata(Path::new(RECORDS).join(record_of(pool))).is_ok_and(|m| m.len() > 0)
}

fn recorded(pool: &ManagedPool) -> Option<u64> {
    let bytes = std::fs::read(Path::new(RECORDS).join(record_of(pool))).ok()?;
    let count = bytes.iter().filter(|b| **b == 0).count() as u64 / 2;
    (count > 0).then_some(count)
}

/// Forgets the former permissions of a pool this server no longer uses.
pub fn forget(pool: &ManagedPool) -> io::Result<()> {
    std::fs::remove_file(Path::new(RECORDS).join(record_of(pool)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_adds_rights_inside_the_share_and_puts_them_back() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let mode = |p: &str| std::fs::symlink_metadata(root.join(p)).unwrap().mode() & 0o7777;
        let set = |p: &str, m| {
            std::fs::set_permissions(root.join(p), std::fs::Permissions::from_mode(m)).unwrap();
        };
        std::fs::create_dir_all(root.join("disk/movies/film")).unwrap();
        std::fs::create_dir_all(root.join("disk/movies/closed")).unwrap();
        std::fs::create_dir_all(root.join("disk/other")).unwrap();
        for (file, m) in [
            ("disk/movies/film/a.mkv", 0o600),
            ("disk/movies/run.sh", 0o750),
            ("disk/movies/changed", 0o640),
            ("disk/movies/closed/hidden", 0o600),
            ("disk/other/outside", 0o600),
            ("disk/other/shared-link", 0o600),
        ] {
            std::fs::write(root.join(file), "x").unwrap();
            set(file, m);
        }
        set("disk/movies/film", 0o700);
        set("disk/movies", 0o770);
        let linked = root.join("disk/movies/shared-link");
        std::fs::hard_link(root.join("disk/other/shared-link"), linked).unwrap();
        std::os::unix::fs::symlink("../other/outside", root.join("disk/movies/link")).unwrap();
        std::os::unix::fs::symlink("../other", root.join("disk/movies/folder")).unwrap();

        let tree = Tree {
            base: root.join("disk").to_string_lossy().into_owned(),
            folder: "movies".into(),
            inside: Datasets::default(),
            closed: vec!["movies/closed".into()],
        };
        let trees = [tree];
        let survey = Survey::of(&trees).unwrap();
        assert_eq!((survey.files, survey.folders, survey.left), (3, 1, 1));
        let records = root.join("records");
        let mut record = Record::open(&records, "demo1").unwrap();
        walk(&trees[0], &mut |found| {
            if let Some(mode) = survey.wanted(&found) {
                record.add(&trees[0], &found, mode)?;
            }
            Ok(())
        })
        .unwrap();
        assert_eq!(mode("disk/movies/film/a.mkv"), 0o600, "recorded first");
        record.apply().unwrap();
        assert_eq!(mode("disk/movies/film/a.mkv"), 0o666);
        assert_eq!(mode("disk/movies/film"), 0o777);
        assert_eq!(mode("disk/movies/run.sh"), 0o777);
        assert_eq!(mode("disk/movies"), 0o770);
        assert_eq!(mode("disk/movies/closed/hidden"), 0o600);
        assert_eq!(mode("disk/other/outside"), 0o600);
        assert_eq!(mode("disk/other/shared-link"), 0o600);

        set("disk/movies/changed", 0o444);
        assert_eq!(undo(&records, "demo1", &trees[0].inside).unwrap(), (3, 1));
        assert_eq!(mode("disk/movies/film/a.mkv"), 0o600);
        assert_eq!(mode("disk/movies/film"), 0o700);
        assert_eq!(mode("disk/movies/run.sh"), 0o750);
        assert_eq!(mode("disk/movies/changed"), 0o444);
    }
}
