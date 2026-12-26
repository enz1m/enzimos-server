//! The dashboard's file browser: listing, uploading, downloading, renaming,
//! moving and deleting files in the shares an account may open, and getting
//! files back from snapshots.
//!
//! The root service does the work for the signed-in account, with the same
//! rights the account has over SMB: a share it may read, it may browse and
//! download from; a share it may change, it may also change here. Every path
//! is resolved beneath the share's root without following symlinks, so a
//! link someone left in a share (an app or an unpacked archive could) never
//! leads outside it. New files and folders belong to the account and the
//! share group, as Samba would make them.

use std::collections::BTreeMap;
use std::os::fd::OwnedFd;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::time::Duration;

use nix::sys::stat::Mode;

use enzimos_server_protocol::{AccessLevel, PoolKind, ShareLevel};
use serde_json::{Value, json};

use crate::operation::Refusal;
use crate::storage::access::effective;
use crate::storage::shares::GROUP;
use crate::storage::smart_pools::{Folder, readiness};
use crate::storage::state::StateFiles;
use crate::storage::{POOL_ROOT, param_str};

/// A share as one account sees it.
#[derive(Debug, Clone)]
pub struct Visible {
    pub name: String,
    pub display_name: Option<String>,
    pub path: String,
    pub source: String,
    pub level: ShareLevel,
    pub read_only: bool,
    pub(crate) history: Option<(String, Folder)>,
}

impl Visible {
    fn pool(&self) -> Option<&str> {
        let below = self.path.strip_prefix(POOL_ROOT)?.strip_prefix('/')?;
        below.split('/').next().filter(|name| !name.is_empty())
    }

    /// What a pool can need back while a file is open.
    fn mounts(&self) -> Vec<&str> {
        let home = self.history.as_ref().map(|(home, _)| home.as_str());
        home.map_or(vec![], |home| vec![&self.path, home])
    }

    fn imported(&self) -> bool {
        self.read_only && self.history.is_none() && !self.source.contains('/')
    }
}

/// The shares `account` may open, with what it may do there.
pub fn shares(state: &StateFiles, account: &str) -> Vec<Visible> {
    let configs = crate::storage::shares::eligible_shares(state).unwrap_or_default();
    let groups = state.durable().groups;
    configs
        .into_iter()
        .filter_map(|s| {
            let level = match effective(&s, &groups, account).level {
                AccessLevel::None => return None,
                AccessLevel::Read => ShareLevel::Read,
                AccessLevel::Write => ShareLevel::Write,
            };
            Some(Visible {
                name: s.name,
                display_name: None,
                path: s.path,
                source: s.source,
                level,
                read_only: s.read_only,
                history: None,
            })
        })
        .collect()
}

fn restorable(share: &Visible, uid: &str, account: &str) -> bool {
    match &share.history {
        Some((_, f)) => readiness::can_restore(f, uid, account),
        None => share.level == ShareLevel::Write,
    }
}

fn visible(state: &StateFiles, account: &str, params: &Value) -> Vec<Visible> {
    let mut all = shares(state, account);
    if let Some(uid) = params["uid"].as_str()
        && let Ok(smart) = readiness::browser_shares(uid, account)
    {
        all.extend(smart);
    }
    all
}

fn refuse(code: &'static str, detail: impl Into<String>) -> Refusal {
    Refusal(code, detail.into())
}

fn io(e: std::io::Error) -> Refusal {
    match e.raw_os_error() {
        Some(libc::ENOENT) => refuse("not-found", "no such file or folder"),
        Some(libc::EEXIST) => refuse("exists", "something with that name is already there"),
        Some(libc::ELOOP) | Some(libc::EXDEV) => {
            refuse("request-invalid", "that path leaves the share")
        }
        Some(libc::ENOSPC | libc::EDQUOT) => refuse("folder-full", "the folder is full"),
        Some(libc::ENOTEMPTY) => refuse("request-invalid", "the folder is not empty"),
        _ => refuse("command-failed", e.to_string()),
    }
}

/// A path inside a share: `""` for its top, otherwise names joined by `/`.
fn components(path: &str) -> Result<Vec<&str>, Refusal> {
    let parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
    for part in &parts {
        valid_name(part)?;
    }
    Ok(parts)
}

/// One file or folder name.
pub fn valid_name(name: &str) -> Result<(), Refusal> {
    if name.is_empty()
        || name == "."
        || name == ".."
        || name.starts_with(STAGE)
        || hidden(true, name)
        || name.len() > 255
        || name.contains(['/', '\0'])
    {
        return Err(refuse(
            "request-invalid",
            format!("“{name}” is not a usable name"),
        ));
    }
    Ok(())
}

fn errno(e: nix::errno::Errno) -> Refusal {
    io(std::io::Error::from(e))
}

/// Opens `path` (relative) beneath `dir`, never through a symlink.
fn open_beneath(dir: &OwnedFd, path: &str, flags: i32, mode: u32) -> Result<OwnedFd, Refusal> {
    use nix::fcntl::{OFlag, OpenHow, ResolveFlag};
    let path = if path.is_empty() { "." } else { path };
    let how = OpenHow::new()
        .flags(OFlag::from_bits_truncate(flags) | OFlag::O_CLOEXEC)
        .mode(Mode::from_bits_truncate(mode))
        .resolve(
            ResolveFlag::RESOLVE_BENEATH
                | ResolveFlag::RESOLVE_NO_SYMLINKS
                | ResolveFlag::RESOLVE_NO_MAGICLINKS,
        );
    nix::fcntl::openat2(dir, path, how).map_err(errno)
}

fn open_root(path: &str) -> Result<OwnedFd, Refusal> {
    use nix::fcntl::OFlag;
    nix::fcntl::open(
        path,
        OFlag::O_DIRECTORY | OFlag::O_RDONLY | OFlag::O_CLOEXEC | OFlag::O_NOFOLLOW,
        Mode::empty(),
    )
    .map_err(errno)
}

fn stat_at(dir: &OwnedFd, name: &str) -> Result<libc::stat, Refusal> {
    nix::sys::stat::fstatat(dir, name, nix::fcntl::AtFlags::AT_SYMLINK_NOFOLLOW).map_err(errno)
}

fn fstat(fd: &OwnedFd) -> Result<libc::stat, Refusal> {
    nix::sys::stat::fstat(fd).map_err(errno)
}

fn is_dir(st: &libc::stat) -> bool {
    st.st_mode & libc::S_IFMT == libc::S_IFDIR
}

fn is_file(st: &libc::stat) -> bool {
    st.st_mode & libc::S_IFMT == libc::S_IFREG
}

/// The account's share login and the share group, which own new files.
fn owner(account: &str) -> Result<(u32, u32), Refusal> {
    let user = nix::unistd::User::from_name(account)
        .ok()
        .flatten()
        .ok_or_else(|| refuse("user-not-found", format!("{account} has no share login")))?;
    let group = nix::unistd::Group::from_name(GROUP)
        .ok()
        .flatten()
        .ok_or_else(|| refuse("user-not-found", GROUP))?;
    Ok((user.uid.as_raw(), group.gid.as_raw()))
}

fn chown_fd(fd: &OwnedFd, (uid, gid): (u32, u32), mode: u32) -> Result<(), Refusal> {
    nix::unistd::fchown(
        fd,
        Some(nix::unistd::Uid::from_raw(uid)),
        Some(nix::unistd::Gid::from_raw(gid)),
    )
    .map_err(errno)?;
    nix::sys::stat::fchmod(fd, Mode::from_bits_truncate(mode)).map_err(errno)
}

fn mkdir_at(dir: &OwnedFd, name: &str) -> Result<(), Refusal> {
    nix::sys::stat::mkdirat(dir, name, Mode::from_bits_truncate(0o2770)).map_err(errno)
}

fn unlink_at(dir: &OwnedFd, name: &str, folder: bool) -> Result<(), Refusal> {
    use nix::unistd::UnlinkatFlags;
    let flag = if folder {
        UnlinkatFlags::RemoveDir
    } else {
        UnlinkatFlags::NoRemoveDir
    };
    nix::unistd::unlinkat(dir, name, flag).map_err(errno)
}

/// Requests that change files, by share. Taken before the access is looked
/// up, so once a share is closed only those already counted still run.
struct Editing(String);

static EDITING: Mutex<BTreeMap<String, u32>> = Mutex::new(BTreeMap::new());

impl Editing {
    fn begin(params: &Value) -> Result<Self, Refusal> {
        let share = param_str(params, "share")?.to_owned();
        *editing().entry(share.clone()).or_default() += 1;
        Ok(Self(share))
    }
}

impl Drop for Editing {
    fn drop(&mut self) {
        let mut all = editing();
        if let Some(n) = all.get_mut(&self.0).filter(|n| **n > 1) {
            *n -= 1;
        } else {
            all.remove(&self.0);
        }
    }
}

fn editing() -> std::sync::MutexGuard<'static, BTreeMap<String, u32>> {
    EDITING.lock().unwrap_or_else(|e| e.into_inner())
}

/// Waits for the changes still running in a share that was closed.
pub(crate) fn edits_ended(share: &str) -> Result<(), Refusal> {
    for _ in 0..300 {
        if !editing().contains_key(share) {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Err(refuse(
        "unavailable",
        "Files in this folder are still being changed. Try again shortly.",
    ))
}

/// One request, resolved: the share and the folder or file it names.
struct Place {
    share: Visible,
    root: OwnedFd,
    path: String,
    live: Option<OwnedFd>,
}

/// The snapshot root of a share, if it has snapshots.
fn snapshot_root(state: &StateFiles, share: &Visible, snapshot: &str) -> Result<String, Refusal> {
    valid_name(snapshot)?;
    if snapshot.starts_with('.') {
        return Err(refuse("request-invalid", "not a snapshot"));
    }
    if let Some((home, folder)) = &share.history {
        return readiness::history_root(home, folder, snapshot);
    }
    let kind = share
        .source
        .split_once('/')
        .and_then(|(pool, _)| state.durable().pools.into_iter().find(|p| p.name == pool))
        .map(|p| p.kind);
    match kind {
        Some(PoolKind::Zfs) => Ok(format!("{}/.zfs/snapshot/{snapshot}", share.path)),
        Some(PoolKind::Btrfs) => {
            let (pool, name) = share.source.split_once('/').unwrap_or_default();
            Ok(format!("{POOL_ROOT}/{pool}/.snapshots/{name}/{snapshot}"))
        }
        _ => Err(refuse("not-found", "this share has no snapshots")),
    }
}

fn place(state: &StateFiles, account: &str, params: &Value, write: bool) -> Result<Place, Refusal> {
    let name = param_str(params, "share")?;
    let share = visible(state, account, params)
        .into_iter()
        .find(|s| s.name == name)
        .ok_or_else(|| {
            refuse(
                "not-found",
                "This folder can't be opened right now. It may be paused, or your access has changed. Try again later.",
            )
        })?;
    let snapshot = params["snapshot"].as_str().filter(|s| !s.is_empty());
    if write && (share.level != ShareLevel::Write || snapshot.is_some()) {
        return Err(refuse(
            "read-only",
            format!("you can only read {}", share.name),
        ));
    }
    let path = components(params["path"].as_str().unwrap_or(""))?.join("/");
    let root = match snapshot {
        Some(snap) => {
            let path = snapshot_root(state, &share, snap)?;
            if share.history.is_none()
                && !crate::storage::snapshots::list_snapshots(&state.durable(), &share.source)
                    .iter()
                    .any(|(name, _)| name == snap)
            {
                return Err(refuse("not-found", "no such snapshot"));
            }
            open_root(&path)?
        }
        None => open_root(&share.path)?,
    };
    let live = snapshot.map(|_| open_root(&share.path)).transpose()?;
    Ok(Place {
        share,
        root,
        path,
        live,
    })
}

// Credential changes are confined to a disposable Linux thread, never a Tokio worker.
fn as_caller<T: Send>(
    account: &str,
    p: &Place,
    action: impl FnOnce() -> Result<T, Refusal> + Send,
) -> Result<T, Refusal> {
    // Imported disks have foreign ownership and a separate read-only policy.
    if p.share.imported() {
        return action();
    }
    let who = owner(account)?;
    std::thread::scope(|scope| {
        std::thread::Builder::new()
            .spawn_scoped(scope, move || {
                drop_privileges(who)?;
                if let Some(live) = &p.live {
                    readable(live, &p.path)?;
                }
                action()
            })
            .map_err(io)?
            .join()
            .map_err(|_| refuse("internal", "reader stopped"))?
    })
}

fn drop_privileges((uid, gid): (u32, u32)) -> Result<(), Refusal> {
    use rustix::thread::{self, Gid, Uid};
    // The service's umask would take other editors' access to new files.
    nix::sched::unshare(nix::sched::CloneFlags::CLONE_FS).map_err(errno)?;
    nix::sys::stat::umask(Mode::empty());
    thread::set_thread_groups(&[])
        .and_then(|_| thread::set_thread_gid(Gid::from_raw(gid)))
        .and_then(|_| thread::set_thread_uid(Uid::from_raw(uid)))
        .map_err(|e| io(e.into()))
}

fn readable(dir: &OwnedFd, path: &str) -> Result<Option<libc::stat>, Refusal> {
    match open_beneath(dir, path, libc::O_RDONLY | libc::O_NONBLOCK, 0) {
        Ok(fd) => Ok(Some(fstat(&fd)?)),
        Err(Refusal("not-found", _)) => Ok(None),
        Err(e) => Err(e),
    }
}

fn parent_and_name(path: &str) -> Result<(String, String), Refusal> {
    let parts = components(path)?;
    let (last, rest) = parts
        .split_last()
        .ok_or_else(|| refuse("request-invalid", "the share itself"))?;
    Ok((rest.join("/"), (*last).to_owned()))
}

/// Entries hidden at a share's top: snapshot folders.
fn hidden(top: bool, name: &str) -> bool {
    top && (name == ".zfs" || name == ".snapshots")
}

/// `files-shares`, `files-list`, `files-mkdir`, `files-start-folder`, `files-rename`,
/// `files-move`, `files-delete`, `files-restore`, `files-snapshots`,
/// `files-commit` and `files-discard`.
pub fn handle(
    state: &StateFiles,
    account: &str,
    action: &str,
    params: &Value,
) -> Result<Value, Refusal> {
    match action {
        "shares" => {
            let entries = visible(state, account, params)
                .into_iter()
                .map(|s| {
                    let snapshots = s.history.is_some() || snapshot_root(state, &s, "x").is_ok();
                    json!({
                        "name": s.name, "displayName": s.display_name, "pool": s.pool(), "level": s.level,
                        "readOnly": s.read_only, "snapshots": snapshots, "restore":restorable(&s,params["uid"].as_str().unwrap_or_default(),account)
                    })
                })
                .collect::<Vec<_>>();
            Ok(json!(entries))
        }
        "list" => {
            let p = place(state, account, params, false)?;
            as_caller(account, &p, || list(&p, params["cursor"].as_str()))
        }
        "snapshots" => {
            let p = place(state, account, params, false)?;
            if let Some((_, folder)) = p.share.history {
                return Ok(json!(
                    folder
                        .snapshots
                        .iter()
                        .map(|s| json!({"name":s.id,"createdAt":s.created,"automatic":s.automatic}))
                        .collect::<Vec<_>>()
                ));
            }
            snapshot_root(state, &p.share, "x")?;
            let list = crate::storage::snapshots::list_snapshots(&state.durable(), &p.share.source);
            Ok(json!(
                list.into_iter()
                    .map(|(name, at)| json!({ "name": name, "createdAt": at }))
                    .collect::<Vec<_>>()
            ))
        }
        "restore" | "restore-status" | "restore-cancel" => {
            let mut live_params = params.clone();
            live_params["snapshot"] = Value::Null;
            let live = place(state, account, &live_params, false)?;
            if !restorable(
                &live.share,
                params["uid"].as_str().unwrap_or_default(),
                account,
            ) {
                return Err(refuse("read-only", "editor access required"));
            }
            if action != "restore" {
                return restores::status(
                    param_str(params, "uid")?,
                    &live.share.source,
                    param_str(params, "job")?,
                    action == "restore-cancel",
                );
            }
            valid_name(param_str(params, "snapshot")?)?;
            let from = place(state, account, params, false)?;
            if from.share.source != live.share.source {
                return Err(refuse("not-found", "share changed"));
            }
            let paths = string_list(params, "paths")?
                .into_iter()
                .map(|p| components(&p).map(|v| v.join("/")))
                .collect::<Result<Vec<_>, _>>()?;
            let background = as_caller(account, &from, || {
                let mut background = params["background"] == true || paths.len() > 1;
                for path in &paths {
                    parent_and_name(path)?;
                    readable(&live.root, path)?;
                    let st = readable(&from.root, path)?
                        .ok_or_else(|| refuse("not-found", "missing snapshot entry"))?;
                    background |= is_dir(&st) || st.st_size >= 64 * 1024 * 1024;
                }
                Ok(background)
            })?;
            restores::start(state, account, params, live, from, paths, background)
        }
        "mkdir" | "start-folder" | "rename" | "move" | "delete" | "commit" | "discard" => {
            let _editing = Editing::begin(params)?;
            let p = place(state, account, params, true)?;
            let ended = AtomicBool::new(false);
            let run = || as_caller(account, &p, || mutate(account, &p, action, params, &ended));
            if !matches!(action, "move" | "delete") {
                return run();
            }
            // Many files can take long. Only this thread may read the grants.
            let done = AtomicBool::new(false);
            std::thread::scope(|scope| {
                let watcher = std::thread::Builder::new()
                    .spawn_scoped(scope, || {
                        while !done.load(Relaxed) {
                            std::thread::park_timeout(Duration::from_millis(250));
                            if !done.load(Relaxed) && !may_change(state, account, params, &p) {
                                ended.store(true, Relaxed);
                            }
                        }
                    })
                    .map_err(io)?;
                let result = run();
                done.store(true, Relaxed);
                watcher.thread().unpark();
                result
            })
        }
        _ => Err(refuse(
            "request-invalid",
            format!("unknown file action {action}"),
        )),
    }
}

fn may_change(state: &StateFiles, account: &str, params: &Value, p: &Place) -> bool {
    owner(account).is_ok()
        && visible(state, account, params).iter().any(|s| {
            s.name == p.share.name && s.source == p.share.source && s.level == ShareLevel::Write
        })
}

fn unless_ended(ended: &AtomicBool) -> Result<(), Refusal> {
    if ended.load(Relaxed) {
        return Err(refuse(
            "forbidden",
            "your access to this share has ended; the remaining files weren't changed",
        ));
    }
    Ok(())
}

fn mutate(
    account: &str,
    p: &Place,
    action: &str,
    params: &Value,
    ended: &AtomicBool,
) -> Result<Value, Refusal> {
    match action {
        "start-folder" => {
            let name = param_str(params, "name")?;
            let uid = param_str(params, "uid")?;
            let dir = open_beneath(&p.root, &p.path, libc::O_DIRECTORY | libc::O_RDONLY, 0)?;
            let stage = start_folder(&dir, uid, name, owner(account)?)?;
            Ok(json!({ "stage": stage }))
        }
        "mkdir" => {
            let name = param_str(params, "name")?;
            valid_name(name)?;
            let dir = open_beneath(&p.root, &p.path, libc::O_DIRECTORY | libc::O_RDONLY, 0)?;
            mkdir_at(&dir, name)?;
            let made = open_beneath(&dir, name, libc::O_DIRECTORY | libc::O_RDONLY, 0)?;
            chown_fd(&made, owner(account)?, 0o2770)?;
            Ok(json!({ "made": name }))
        }
        "rename" => {
            let (parent, old) = parent_and_name(&p.path)?;
            let new = param_str(params, "name")?;
            valid_name(new)?;
            let dir = open_beneath(&p.root, &parent, libc::O_DIRECTORY | libc::O_RDONLY, 0)?;
            readable(&dir, &old)?;
            rename(&dir, &old, &dir, new)?;
            Ok(json!({ "renamed": new }))
        }
        "move" => {
            let to = components(param_str(params, "to")?)?.join("/");
            let target = open_beneath(&p.root, &to, libc::O_DIRECTORY | libc::O_RDONLY, 0)?;
            let paths = string_list(params, "paths")?;
            for path in &paths {
                unless_ended(ended)?;
                let (parent, name) = parent_and_name(path)?;
                // A folder cannot go inside itself.
                if to == *path || to.starts_with(&format!("{path}/")) {
                    return Err(refuse(
                        "request-invalid",
                        format!("{name} cannot go inside itself"),
                    ));
                }
                let dir = open_beneath(&p.root, &parent, libc::O_DIRECTORY | libc::O_RDONLY, 0)?;
                readable(&dir, &name)?;
                rename(&dir, &name, &target, &name)?;
            }
            Ok(json!({ "moved": paths.len() }))
        }
        "delete" => {
            let paths = string_list(params, "paths")?;
            for path in &paths {
                let (parent, name) = parent_and_name(path)?;
                let dir = open_beneath(&p.root, &parent, libc::O_DIRECTORY | libc::O_RDONLY, 0)?;
                remove_tree(&dir, &name, false, ended)?;
            }
            Ok(json!({ "deleted": paths.len() }))
        }
        "commit" => {
            // An upload is written under a hidden name, then named.
            let temp = param_str(params, "temp")?;
            let name = param_str(params, "name")?;
            valid_name(name)?;
            if !temp.starts_with(UPLOAD_PREFIX) {
                return Err(refuse("request-invalid", "not an upload"));
            }
            valid_name(temp)?;
            let dir = open_beneath(&p.root, &p.path, libc::O_DIRECTORY | libc::O_RDONLY, 0)?;
            let free = free_name(&dir, name)?;
            rename(&dir, temp, &dir, &free)?;
            Ok(json!({ "name": free }))
        }
        "discard" => {
            let temp = param_str(params, "temp")?;
            if !temp.starts_with(UPLOAD_PREFIX) {
                return Err(refuse("request-invalid", "not an upload"));
            }
            valid_name(temp)?;
            let dir = open_beneath(&p.root, &p.path, libc::O_DIRECTORY | libc::O_RDONLY, 0)?;
            remove(&dir, temp)?;
            Ok(Value::Null)
        }
        _ => unreachable!(),
    }
}

const STAGE: &str = ".enzimos-restore-";
const UPLOAD_PREFIX: &str = ".enzimos-upload-";

fn start_folder(dir: &OwnedFd, uid: &str, name: &str, who: (u32, u32)) -> Result<String, Refusal> {
    use sha2::{Digest, Sha256};
    valid_name(name)?;
    if name.starts_with(UPLOAD_PREFIX) || uid.is_empty() {
        return Err(refuse("request-invalid", "invalid folder upload"));
    }
    match stat_at(dir, name) {
        Ok(_) => {
            return Err(refuse(
                "exists",
                "something with that name is already there",
            ));
        }
        Err(Refusal("not-found", _)) => (),
        Err(e) => return Err(e),
    }
    let key = Sha256::digest(format!("{uid}\0{name}"));
    let prefix = format!(
        "{UPLOAD_PREFIX}folder-{}-",
        data_encoding::HEXLOWER.encode(&key)
    );
    let fresh = || {
        let mut nonce = [0; 16];
        getrandom(&mut nonce)?;
        Ok::<_, Refusal>(format!(
            "{prefix}{}",
            data_encoding::HEXLOWER.encode(&nonce)
        ))
    };
    let mut stale = Vec::new();
    for entry in rustix::fs::Dir::read_from(dir).map_err(|e| io(e.into()))? {
        let entry = entry.map_err(|e| io(e.into()))?;
        if let Ok(old) = entry.file_name().to_str()
            && let Some(suffix) = old.strip_prefix(&prefix)
            && suffix.len() == 32
            && suffix.bytes().all(|b| b.is_ascii_hexdigit())
        {
            stale.push(old.to_owned());
        }
    }
    for old in stale {
        let info = stat_at(dir, &old)?;
        if is_dir(&info) && info.st_uid == who.0 {
            // Detach the old attempt before deletion so a late rename cannot publish a partial tree.
            let discarded = fresh()?;
            rename(dir, &old, dir, &discarded)?;
            remove(dir, &discarded)?;
        }
    }
    let stage = fresh()?;
    mkdir_at(dir, &stage)?;
    let fd = open_beneath(dir, &stage, libc::O_DIRECTORY | libc::O_RDONLY, 0)?;
    chown_fd(&fd, who, 0o2770)?;
    Ok(stage)
}

/// Opens a file to download (`read`) or a new hidden file to upload into
/// (`upload`, in the folder `path`). Returns the descriptor and what the
/// caller needs to know: its size, its name, and for an upload the hidden
/// name to commit.
pub fn open(
    state: &StateFiles,
    account: &str,
    mode: &str,
    params: &Value,
) -> Result<(OwnedFd, Value), Refusal> {
    match mode {
        "read" => {
            let p = place(state, account, params, false)?;
            // Non-blocking, so a FIFO with no writer can't hold the open; anything
            // but a regular file is refused right after.
            let fd = as_caller(account, &p, || {
                open_beneath(
                    &p.root,
                    &p.path,
                    libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_NONBLOCK,
                    0,
                )
            })?;
            let st = fstat(&fd)?;
            if !is_file(&st) {
                return Err(refuse("request-invalid", "only files can be opened"));
            }
            let name = p.path.rsplit('/').next().unwrap_or_default().to_owned();
            Ok((
                fd,
                json!({ "size": st.st_size, "name": name, "modified": st.st_mtime, "mounts": p.share.mounts() }),
            ))
        }
        "upload" => {
            let _editing = Editing::begin(params)?;
            let p = place(state, account, params, true)?;
            as_caller(account, &p, || {
                let dir = open_beneath(&p.root, &p.path, libc::O_DIRECTORY | libc::O_RDONLY, 0)?;
                let mut random = [0u8; 8];
                getrandom(&mut random)?;
                let temp = format!(
                    "{UPLOAD_PREFIX}{}",
                    random
                        .iter()
                        .map(|b| format!("{b:02x}"))
                        .collect::<String>()
                );
                let fd = open_beneath(
                    &dir,
                    &temp,
                    libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW,
                    0o660,
                )?;
                chown_fd(&fd, owner(account)?, 0o660)?;
                Ok((fd, json!({ "temp": temp, "mounts": p.share.mounts() })))
            })
        }
        _ => Err(refuse("request-invalid", "mode is read or upload")),
    }
}

fn getrandom(buf: &mut [u8]) -> Result<(), Refusal> {
    use std::io::Read;
    std::fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(buf))
        .map_err(io)
}

fn string_list(params: &Value, key: &str) -> Result<Vec<String>, Refusal> {
    let list: Vec<String> = serde_json::from_value(params[key].clone())
        .map_err(|_| refuse("request-invalid", format!("{key} is a list of paths")))?;
    if list.is_empty() || list.len() > 10_000 {
        return Err(refuse(
            "request-invalid",
            format!("{key} is empty or too long"),
        ));
    }
    Ok(list)
}

fn list(p: &Place, cursor: Option<&str>) -> Result<Value, Refusal> {
    let dir = open_beneath(&p.root, &p.path, libc::O_DIRECTORY | libc::O_RDONLY, 0)?;
    let top = p.path.is_empty();

    let read = rustix::fs::Dir::read_from(&dir).map_err(|e| io(e.into()))?;
    const PAGE: usize = 128;
    let key = |file: bool, name: &str| (file, name.to_lowercase(), name.to_owned());
    let after = cursor
        .map(|c| {
            let (kind, name) = c
                .split_at_checked(1)
                .filter(|(k, n)| matches!(*k, "d" | "f") && !n.is_empty() && n.len() <= 255)
                .ok_or_else(|| refuse("request-invalid", "invalid directory cursor"))?;
            Ok::<_, Refusal>(key(kind == "f", name))
        })
        .transpose()?;
    let mut entries = std::collections::BTreeMap::new();
    for entry in read {
        let entry = entry.map_err(|e| io(e.into()))?;
        let name = entry.file_name();
        let Ok(name) = name.to_str() else { continue };
        if matches!(name, "." | "..") {
            continue;
        }
        if hidden(top, name) || name.starts_with(UPLOAD_PREFIX) || name.starts_with(STAGE) {
            continue;
        }
        let Ok(st) = stat_at(&dir, name) else {
            continue;
        };
        let kind = if is_dir(&st) {
            "folder"
        } else if is_file(&st) {
            "file"
        } else {
            "other"
        };
        let sort = key(kind != "folder", name);
        if after.as_ref().is_some_and(|a| sort <= *a)
            || (entries.len() > PAGE && entries.last_key_value().is_some_and(|(k, _)| sort >= *k))
        {
            continue;
        }
        let mut item =
            json!({ "name": name, "kind": kind, "size": st.st_size, "modified": st.st_mtime });
        if !p.share.imported() && (kind == "other" || !matches!(readable(&dir, name), Ok(Some(_))))
        {
            continue;
        }
        if let Some(live) = &p.live {
            let path = if top {
                name.to_owned()
            } else {
                format!("{}/{name}", p.path)
            };
            let Ok(current) = readable(live, &path) else {
                continue;
            };
            item["current"] = current
                .map_or(Value::Null, |v| json!({"size":v.st_size,"modified":v.st_mtime,"kind":if is_dir(&v) {"folder"} else if is_file(&v) {"file"} else {"other"}}));
        }
        entries.insert(sort, item);
        if entries.len() > PAGE + 1 {
            entries.pop_last();
        }
    }
    let next = if entries.len() > PAGE {
        entries.pop_last();
        entries
            .last_key_value()
            .map(|((file, _, name), _)| format!("{}{name}", if *file { "f" } else { "d" }))
    } else {
        None
    };
    let entries: Vec<_> = entries.into_values().collect();
    Ok(
        json!({ "share": p.share.name, "path": p.path, "writable": p.live.is_none() && p.share.level == ShareLevel::Write, "entries": entries,"next":next }),
    )
}

fn rename(from: &OwnedFd, old: &str, to: &OwnedFd, new: &str) -> Result<(), Refusal> {
    nix::fcntl::renameat2(
        from,
        old,
        to,
        new,
        nix::fcntl::RenameFlags::RENAME_NOREPLACE,
    )
    .map_err(errno)
}

/// Removes a file, a link or a whole folder, never following a link.
fn remove(dir: &OwnedFd, name: &str) -> Result<(), Refusal> {
    remove_tree(dir, name, false, &AtomicBool::new(false))
}
fn remove_tree(dir: &OwnedFd, name: &str, staged: bool, ended: &AtomicBool) -> Result<(), Refusal> {
    unless_ended(ended)?;
    let st = stat_at(dir, name)?;
    if is_dir(&st) {
        let child = open_beneath(
            dir,
            name,
            libc::O_DIRECTORY | libc::O_RDONLY | libc::O_NOFOLLOW,
            0,
        )?;
        if staged {
            // A completed child may have already been sealed read-only.
            nix::sys::stat::fchmod(&child, Mode::S_IRWXU).map_err(errno)?;
        }
        for entry in rustix::fs::Dir::read_from(&child).map_err(|e| io(e.into()))? {
            let entry = entry.map_err(|e| io(e.into()))?;
            let inner = entry
                .file_name()
                .to_str()
                .map_err(|_| refuse("request-invalid", "invalid file name"))?;
            if !matches!(inner, "." | "..") {
                remove_tree(&child, inner, staged, ended)?;
            }
        }
        unlink_at(dir, name, true)?;
    } else {
        if !staged && is_file(&st) {
            readable(dir, name)?;
        }
        unlink_at(dir, name, false)?;
    }
    Ok(())
}

/// `name`, or `name (2).ext`, `name (3).ext`... when it is taken.
fn free_name(dir: &OwnedFd, name: &str) -> Result<String, Refusal> {
    if stat_at(dir, name).is_err() {
        return Ok(name.to_owned());
    }
    let (stem, ext) = match name.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() => (s, format!(".{e}")),
        _ => (name, String::new()),
    };
    for n in 2..10_000 {
        let candidate = format!("{stem} ({n}){ext}");
        if stat_at(dir, &candidate).is_err() {
            return Ok(candidate);
        }
    }
    Err(refuse("exists", name))
}

/// Opens the folders of `path` in the live share, making missing ones.
fn ensure_dirs(root: &OwnedFd, source: &OwnedFd, path: &str) -> Result<OwnedFd, Refusal> {
    let mut dir = open_beneath(root, "", libc::O_DIRECTORY | libc::O_RDONLY, 0)?;
    let mut original = open_beneath(source, "", libc::O_DIRECTORY | libc::O_RDONLY, 0)?;
    for part in components(path)? {
        original = open_beneath(&original, part, libc::O_DIRECTORY | libc::O_RDONLY, 0)?;
        if let Err(Refusal("not-found", _)) = stat_at(&dir, part) {
            mkdir_mode(&dir, part, fstat(&original)?.st_mode & 0o770)?;
        }
        dir = open_beneath(&dir, part, libc::O_DIRECTORY | libc::O_RDONLY, 0)?;
    }
    Ok(dir)
}

fn mkdir_mode(dir: &OwnedFd, name: &str, mode: u32) -> Result<(), Refusal> {
    nix::sys::stat::mkdirat(dir, name, Mode::from_bits_truncate(mode)).map_err(errno)
}

mod restores;
pub(crate) use restores::smart::cloud as smart_tree;
pub use restores::smart::recover_staged_restores;
pub(crate) mod smart_file;

fn restore(
    live: Place,
    from: Place,
    who: (u32, u32),
    job: &restores::Job,
) -> Result<Value, Refusal> {
    drop_privileges(who)?;
    restore_paths(job, |path| restore_one(&live, &from, path, job))
}

fn restore_paths(
    job: &restores::Job,
    mut one: impl FnMut(&str) -> Result<String, Refusal>,
) -> Result<Value, Refusal> {
    let mut restored = Vec::new();
    for path in &job.paths {
        match one(path) {
            Ok(name) => restored.push(name),
            Err(mut e) => {
                if !restored.is_empty() {
                    e.1.push_str(&format!("; already restored {}", restored.join(", ")));
                }
                return Err(e);
            }
        }
    }
    Ok(json!({"restored":restored}))
}

fn restore_one(
    live: &Place,
    from: &Place,
    path: &str,
    job: &restores::Job,
) -> Result<String, Refusal> {
    job.check()?;
    let (parent, name) = parent_and_name(path)?;
    let source_dir = open_beneath(&from.root, &parent, libc::O_DIRECTORY | libc::O_RDONLY, 0)?;
    let st = stat_at(&source_dir, &name)?;
    if !is_file(&st) && !is_dir(&st) {
        return Err(refuse(
            "request-invalid",
            "only files and folders can be restored",
        ));
    }
    let target_dir = ensure_dirs(&live.root, &from.root, &parent)?;
    let free = free_name(&target_dir, &name)?;
    let existing = readable(&target_dir, &name)?
        .filter(is_dir)
        .map(|_| open_beneath(&target_dir, &name, libc::O_DIRECTORY | libc::O_RDONLY, 0))
        .transpose()?;
    publish(&target_dir, &free, |stage| {
        copy(&source_dir, &name, stage, "item", job, existing.as_ref(), 0)?;
        job.check()
    })?;
    Ok(if parent.is_empty() {
        free
    } else {
        format!("{parent}/{free}")
    })
}

// A private staging directory also keeps inherited default ACLs on the destination.
// Never chmod a finished file to a broader mask than creation allowed.
fn publish(
    dir: &OwnedFd,
    name: &str,
    write: impl FnOnce(&OwnedFd) -> Result<(), Refusal>,
) -> Result<(), Refusal> {
    let mut nonce = [0; 16];
    getrandom(&mut nonce)?;
    let temp = format!("{STAGE}{}", data_encoding::HEXLOWER.encode(&nonce));
    mkdir_mode(dir, &temp, 0o700)?;
    let stage = open_beneath(dir, &temp, libc::O_DIRECTORY | libc::O_RDONLY, 0)?;
    let st = fstat(&stage)?;
    if st.st_uid != nix::unistd::geteuid().as_raw() || st.st_mode & 0o077 != 0 {
        return Err(refuse(
            "request-invalid",
            "staging directory is not private",
        ));
    }
    let result = (|| {
        write(&stage)?;
        nix::unistd::fsync(&stage).map_err(errno)?;
        rename(&stage, "item", dir, name)
    })();
    // A writer can rename a sibling in the live directory. Clean up only
    // through the pinned private directory, never recurse via its public name.
    if result.is_err() && stat_at(&stage, "item").is_ok() {
        remove_tree(&stage, "item", true, &AtomicBool::new(false))?;
    }
    if stat_at(dir, &temp).is_ok_and(|v| v.st_dev == st.st_dev && v.st_ino == st.st_ino) {
        unlink_at(dir, &temp, true)?;
    }
    result?;
    nix::unistd::fsync(dir).map_err(errno)
}

/// Photo libraries and sync tools sort by a file's own date.
fn keep_date(from: &std::fs::File, to: &std::fs::File) -> Result<(), Refusal> {
    from.metadata()
        .and_then(|m| m.modified())
        .and_then(|date| to.set_modified(date))
        .map_err(io)
}

fn copy(
    from: &OwnedFd,
    name: &str,
    to: &OwnedFd,
    as_name: &str,
    job: &restores::Job,
    existing: Option<&OwnedFd>,
    depth: usize,
) -> Result<(), Refusal> {
    if depth > 128 {
        return Err(refuse("request-invalid", "folder nesting too deep"));
    }
    job.check()?;
    let st = stat_at(from, name)?;
    job.admit(to, if is_file(&st) { st.st_size as u64 } else { 0 })?;
    if is_dir(&st) {
        let source = open_beneath(
            from,
            name,
            libc::O_DIRECTORY | libc::O_RDONLY | libc::O_NOFOLLOW,
            0,
        )?;
        mkdir_mode(to, as_name, 0o700 | (st.st_mode & 0o070))?;
        let target = open_beneath(to, as_name, libc::O_DIRECTORY | libc::O_RDONLY, 0)?;

        for entry in rustix::fs::Dir::read_from(&source).map_err(|e| io(e.into()))? {
            let entry = entry.map_err(|e| io(e.into()))?;
            let inner = entry
                .file_name()
                .to_str()
                .map_err(|_| refuse("request-invalid", "invalid file name"))?;
            if matches!(inner, "." | "..") {
                continue;
            }
            if hidden(true, inner) || inner.starts_with(UPLOAD_PREFIX) || inner.starts_with(STAGE) {
                continue;
            }
            let child = if let Some(dir) = existing {
                readable(dir, inner)?
                    .filter(is_dir)
                    .map(|_| open_beneath(dir, inner, libc::O_DIRECTORY | libc::O_RDONLY, 0))
                    .transpose()?
            } else {
                None
            };
            copy(
                &source,
                inner,
                &target,
                inner,
                job,
                child.as_ref(),
                depth + 1,
            )?;
        }
        let mode = fstat(&target)?.st_mode & st.st_mode & 0o770;
        nix::sys::stat::fchmod(&target, Mode::from_bits_truncate(mode)).map_err(errno)?;
        nix::unistd::fsync(&target).map_err(errno)?;
    } else if is_file(&st) {
        let mut source = std::fs::File::from(open_beneath(
            from,
            name,
            libc::O_RDONLY | libc::O_NOFOLLOW,
            0,
        )?);
        let fd = open_beneath(
            to,
            as_name,
            libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW,
            st.st_mode & 0o660,
        )?;
        let mut target = std::fs::File::from(fd);
        use std::io::{Read, Write};
        let mut buffer = vec![0; 1024 * 1024];
        loop {
            let n = source.read(&mut buffer).map_err(io)?;
            if n == 0 {
                break;
            }
            job.chunk(to, n as u64)?;
            target.write_all(&buffer[..n]).map_err(io)?;
        }
        keep_date(&source, &target)?;
        target.sync_all().map_err(io)?;
        job.copied();
    }
    // Links and devices are not restored.
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp() -> tempfile::TempDir {
        tempfile::tempdir().unwrap()
    }

    #[test]
    fn names_and_paths_stay_inside_the_share() {
        assert!(valid_name("holiday.jpg").is_ok());
        for bad in ["", ".", "..", "a/b", "x\0y"] {
            assert!(valid_name(bad).is_err(), "{bad:?}");
        }
        assert!(components("photos/../../etc").is_err());
        assert_eq!(components("/photos//2026/").unwrap(), ["photos", "2026"]);
    }

    #[test]
    fn symlinks_are_never_followed() {
        let dir = temp();
        std::fs::create_dir(dir.path().join("inside")).unwrap();
        std::fs::write(dir.path().join("inside/file"), "ok").unwrap();
        std::os::unix::fs::symlink("/etc", dir.path().join("out")).unwrap();
        std::os::unix::fs::symlink("inside", dir.path().join("in")).unwrap();
        let root = open_root(dir.path().to_str().unwrap()).unwrap();
        assert!(open_beneath(&root, "inside/file", libc::O_RDONLY, 0).is_ok());
        assert!(open_beneath(&root, "out/passwd", libc::O_RDONLY, 0).is_err());
        assert!(open_beneath(&root, "in/file", libc::O_RDONLY, 0).is_err());
        assert!(open_beneath(&root, "../", libc::O_RDONLY | libc::O_DIRECTORY, 0).is_err());
    }

    #[test]
    fn deleting_a_folder_removes_links_not_their_targets() {
        let dir = temp();
        let outside = temp();
        std::fs::write(outside.path().join("keep"), "x").unwrap();
        std::fs::create_dir_all(dir.path().join("a/b")).unwrap();
        std::fs::write(dir.path().join("a/b/f"), "x").unwrap();
        std::os::unix::fs::symlink(outside.path(), dir.path().join("a/link")).unwrap();
        let root = open_root(dir.path().to_str().unwrap()).unwrap();
        assert!(remove_tree(&root, "a", false, &AtomicBool::new(true)).is_err());
        assert!(dir.path().join("a/b/f").exists());
        remove(&root, "a").unwrap();
        assert!(!dir.path().join("a").exists());
        assert!(outside.path().join("keep").exists());
    }

    #[test]
    fn failed_publish_removes_staging_and_keeps_a_racing_writer() {
        let dir = temp();
        let root = open_root(dir.path().to_str().unwrap()).unwrap();
        for race in [false, true] {
            let result = publish(&root, "item", |stage| {
                let fd = open_beneath(stage, "item", libc::O_CREAT | libc::O_WRONLY, 0o600)?;
                nix::unistd::write(&fd, b"partial").unwrap();
                if !race {
                    return Err(refuse("command-failed", "interrupted"));
                }
                std::fs::write(dir.path().join("item"), "winner").unwrap();
                Ok(())
            });
            assert!(result.is_err());
            assert_eq!(dir.path().read_dir().unwrap().count(), usize::from(race));
        }
        assert_eq!(std::fs::read(dir.path().join("item")).unwrap(), b"winner");
    }

    #[test]
    fn folder_retry_retires_only_the_matching_unpublished_attempt() {
        let tmp = temp();
        let dir = open_root(tmp.path().to_str().unwrap()).unwrap();
        let st = fstat(&dir).unwrap();
        let begin = |uid, name| start_folder(&dir, uid, name, (st.st_uid, st.st_gid));
        let old = begin("first", "album").unwrap();
        let other = begin("second", "album").unwrap();
        let sibling = begin("first", "other").unwrap();
        std::fs::write(tmp.path().join(&old).join("partial"), b"x").unwrap();
        assert!(!tmp.path().join("album").exists());
        let next = begin("first", "album").unwrap();
        assert_ne!(old, next);
        assert!(!tmp.path().join(&old).exists());
        assert!(tmp.path().join(other).is_dir());
        assert!(tmp.path().join(sibling).is_dir());
        assert!(rename(&dir, &old, &dir, "album").is_err());
        mkdir_at(&dir, "album").unwrap();
        assert!(rename(&dir, &next, &dir, "album").is_err());
        assert!(begin("first", "album").is_err());
        assert!(tmp.path().join(next).is_dir());
    }

    #[test]
    fn groups_decide_what_the_browser_shows_until_membership_ends() {
        let dir = temp();
        let state = StateFiles::new(dir.path().join("storage"), dir.path().join("runtime"));
        state
            .update_durable(|d| {
                *d = serde_json::from_value(json!({
                    "groups": [{ "id": "g1", "name": "Family", "members": ["anna", "ben"] }],
                    "shares": [{
                        "name": "docs", "path": "/srv/pools/tank/docs", "source": "tank/docs",
                        "readOnly": false, "access": [{ "user": "ben", "level": "none" }],
                        "groups": [{ "group": "g1", "level": "write" }],
                    }],
                }))
                .unwrap();
                Ok(())
            })
            .unwrap();
        let level = |account: &str| shares(&state, account).first().map(|s| s.level);
        assert_eq!(level("anna"), Some(ShareLevel::Write));
        assert_eq!(level("ben"), None);
        assert_eq!(level("stranger"), None);
        assert_eq!(level(crate::storage::shares::GUEST), None);
        state
            .update_durable(|d| {
                d.groups[0].members.retain(|m| m != "anna");
                Ok(())
            })
            .unwrap();
        assert_eq!(level("anna"), None);
        assert!(place(&state, "anna", &json!({ "share": "docs" }), false).is_err());
    }

    #[test]
    fn history_uses_live_grants_and_refuses_locked_shares() {
        let dir = temp();
        let state = StateFiles::new(dir.path().join("storage"), dir.path().join("runtime"));
        let root = dir.path().join("docs");
        std::fs::create_dir_all(root.join(".zfs/snapshot/before")).unwrap();
        std::fs::write(root.join(".zfs/snapshot/before/report"), "old").unwrap();
        std::fs::write(root.join("report"), "current").unwrap();
        state.update_durable(|d| {
            d.pools.push(serde_json::from_value(json!({"name":"pool","kind":"zfs","layout":"single","disks":[]})).unwrap());
            d.shares.push(serde_json::from_value(json!({"name":"docs","path":root,"source":"pool/docs","readOnly":false,"access":[{"user":"reader","level":"read"},{"user":"editor","level":"write"}]})).unwrap());
            Ok(())
        }).unwrap();
        let params = json!({"share":"docs","snapshot":"before","paths":["report"]});
        let file = json!({"share":"docs","snapshot":"before","path":"report"});
        let mut view = place(&state, "reader", &json!({"share":"docs"}), false).unwrap();
        // A managed share must never fall back to the service identity
        // when a permitted account has no corresponding Unix login.
        assert!(
            open(
                &state,
                "reader",
                "read",
                &json!({"share":"docs","path":"report"})
            )
            .is_err()
        );
        assert!(
            handle(
                &state,
                "editor",
                "rename",
                &json!({"share":"docs","path":"report","name":"moved"})
            )
            .is_err()
        );
        assert!(
            handle(
                &state,
                "editor",
                "mkdir",
                &json!({"share":"docs","name":"hidden"})
            )
            .is_err()
        );
        assert!(open(&state, "editor", "upload", &json!({"share":"docs"})).is_err());
        view.live = Some(view.root);
        view.root = open_root(root.join(".zfs/snapshot/before").to_str().unwrap()).unwrap();
        let listing = list(&view, None).unwrap();
        assert_eq!(listing["entries"][0]["current"]["size"], 7);
        assert_eq!(listing["writable"], false);
        assert!(place(&state, "reader", &json!({"share":"docs"}), false).is_ok());
        assert!(handle(&state, "reader", "restore", &params).is_err());
        assert!(handle(&state, "editor", "delete", &params).is_err());
        assert!(handle(&state, "stranger", "list", &params).is_err());
        assert!(open(&state, "stranger", "read", &file).is_err());
        assert!(
            handle(
                &state,
                "editor",
                "restore",
                &json!({"share":"docs","snapshot":"","paths":["report"]})
            )
            .is_err()
        );
        state
            .update_runtime(|r| {
                r.locked_pools.insert("pool".into(), "locked".into());
                Ok(())
            })
            .unwrap();
        assert!(handle(&state, "editor", "snapshots", &params).is_err());
        assert!(open(&state, "reader", "read", &file).is_err());
    }
}
