//! `share-files-open` and `share-files-undo`: lets everyone who can open an
//! adopted array's or cache's shares also read and change the files that were already in
//! them, and takes that back. Only permission bits are added. Owners and
//! groups stay, for the apps that rely on them. The shares' own top folders
//! keep everyone else out.

use std::collections::HashMap;
use std::fs::File;
use std::io::{self, Read, Seek, Write};
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::state::{ManagedPool, StateFiles};
use super::{POOL_ROOT, health, param_str};
use crate::operation::Refusal;
use crate::provider::{ProgressFn, Provider, RunFuture};
use crate::safe_fs;

/// The former permissions, one file per pool.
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
            let mut record = Record::open(Path::new(RECORDS), name).map_err(failed(RECORDS))?;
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
        let count = recorded(&pool.name)
            .ok_or_else(|| Refusal("no-change", "no permissions were changed".into()))?;
        check_open(&pool)?;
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
            check_open(&find(&state, name)?)?;
            let (restored, left) =
                undo(Path::new(RECORDS), name).map_err(failed("the former permissions"))?;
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
    state
        .durable_checked()?
        .pools
        .into_iter()
        .find(|p| p.name == name && (p.array.is_some() || p.is_adopted_cache()))
        .ok_or_else(|| Refusal("pool-not-found", format!("{name} was not adopted")))
}

/// The folders of the chosen shares, which must all be on the pool.
fn folders(
    state: &StateFiles,
    pool: &ManagedPool,
    names: &[String],
) -> Result<Vec<PathBuf>, Refusal> {
    let root = format!("{POOL_ROOT}/{}/", pool.name);
    let shares = state.durable().shares;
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

fn trees(pool: &ManagedPool, folders: &[PathBuf]) -> Result<Vec<Tree>, Refusal> {
    check_open(pool)?;
    Ok(bases(pool)
        .into_iter()
        .flat_map(|base| {
            folders.iter().map(move |f| Tree {
                base: base.clone(),
                folder: f.clone(),
            })
        })
        .collect())
}

struct Found {
    /// Below the tree's base.
    path: PathBuf,
    stat: std::fs::Metadata,
    /// Opened without following a link.
    fd: OwnedFd,
}

/// Every file and folder inside the tree, but not the share's folder itself.
/// Never follows a link and never leaves the file system.
fn walk(tree: &Tree, each: &mut impl FnMut(Found) -> io::Result<()>) -> io::Result<()> {
    let base = safe_fs::open_dir(Path::new(&tree.base))?;
    let top = match safe_fs::open_dir_beneath(&base, &tree.folder) {
        Ok(top) => File::from(top),
        // Not every disk has every folder.
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    let device = top.metadata()?.dev();
    let mut waiting = vec![tree.folder.clone()];
    while let Some(folder) = waiting.pop() {
        let dir = match safe_fs::open_dir_beneath(&base, &folder) {
            Ok(dir) => dir,
            // Removed or replaced since its parent was read.
            Err(e) if gone(&e) => continue,
            Err(e) => return Err(e),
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
            if stat.dev() != device || !(stat.is_dir() || stat.is_file()) {
                continue;
            }
            if stat.is_dir() {
                waiting.push(path.clone());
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

/// The former permissions of a pool's files: for each `OLD NEW INODE BASE`,
/// NUL, the path below BASE, NUL. An entry is on the disk before its file is
/// changed.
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
fn undo(dir: &Path, pool: &str) -> io::Result<(u64, u64)> {
    let path = dir.join(pool);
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
        let fd = match safe_fs::handle_beneath(&bases[base], rel) {
            Ok(fd) => fd,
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

/// Whether some files or folders got more permissions.
pub fn is_recorded(pool: &str) -> bool {
    std::fs::metadata(Path::new(RECORDS).join(pool)).is_ok_and(|m| m.len() > 0)
}

fn recorded(pool: &str) -> Option<u64> {
    let bytes = std::fs::read(Path::new(RECORDS).join(pool)).ok()?;
    let count = bytes.iter().filter(|b| **b == 0).count() as u64 / 2;
    (count > 0).then_some(count)
}

/// Forgets the former permissions of a pool this server no longer uses.
pub fn forget(pool: &str) {
    let _ = std::fs::remove_file(Path::new(RECORDS).join(pool));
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
        std::fs::create_dir_all(root.join("disk/other")).unwrap();
        for (file, m) in [
            ("disk/movies/film/a.mkv", 0o600),
            ("disk/movies/run.sh", 0o750),
            ("disk/movies/changed", 0o640),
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
        };
        let trees = [tree];
        let survey = Survey::of(&trees).unwrap();
        assert_eq!((survey.files, survey.folders, survey.left), (3, 1, 1));
        let records = root.join("records");
        let mut record = Record::open(&records, "tower").unwrap();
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
        assert_eq!(mode("disk/other/outside"), 0o600);
        assert_eq!(mode("disk/other/shared-link"), 0o600);

        set("disk/movies/changed", 0o444);
        assert_eq!(undo(&records, "tower").unwrap(), (3, 1));
        assert_eq!(mode("disk/movies/film/a.mkv"), 0o600);
        assert_eq!(mode("disk/movies/film"), 0o700);
        assert_eq!(mode("disk/movies/run.sh"), 0o750);
        assert_eq!(mode("disk/movies/changed"), 0o444);
    }
}
