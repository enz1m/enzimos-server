//! The dashboard's file browser: listing, uploading, downloading, renaming, moving and deleting
//! files in the shares an account may open, and getting files back from snapshots.

use std::collections::BTreeMap;
use std::os::fd::OwnedFd;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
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

mod answering;
pub(crate) mod deleted;
pub(crate) use deleted::{BIN as DELETED_BIN, sweep as expire_deleted};
pub(crate) mod search;
pub mod uploads;

impl Visible {
    fn pool(&self) -> Option<&str> {
        let below = self.path.strip_prefix(POOL_ROOT)?.strip_prefix('/')?;
        below.split('/').next().filter(|name| !name.is_empty())
    }

    /// What a pool can need back while a file is open.
    fn mounts(&self) -> Vec<String> {
        let mut mounts = Vec::new();
        if let Some((home, _)) = &self.history {
            mounts.extend([self.path.clone(), home.clone()]);
        }
        if let Some(pool) = self.pool() {
            mounts.push(format!("{POOL_ROOT}/{pool}"));
        }
        mounts
    }

    fn imported(&self) -> bool {
        self.read_only && self.history.is_none() && !self.source.contains('/')
    }
}

/// The shares `account` may open, with what it may do there.
pub fn shares(state: &StateFiles, account: &str) -> Vec<Visible> {
    let configs = crate::storage::shares::eligible_shares(state).unwrap_or_default();
    given(configs, &state.durable().groups, account)
}

fn given(
    configs: Vec<crate::storage::state::ShareConfig>,
    groups: &[enzimos_server_protocol::ShareGroup],
    account: &str,
) -> Vec<Visible> {
    configs
        .into_iter()
        .filter_map(|s| {
            let level = match effective(&s, groups, account).level {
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

/// The folders `account` was given that aren't among the `open` ones, and whether these are all.
fn paused(
    state: &StateFiles,
    account: &str,
    params: &Value,
    open: &[(Visible, bool)],
) -> (Vec<Visible>, bool) {
    let durable = state.durable_checked();
    let mut complete = durable.is_ok();
    let mut all = durable.map_or_else(
        |_| Vec::new(),
        |durable| given(durable.shares, &durable.groups, account),
    );
    if let Some(uid) = params["uid"].as_str() {
        match readiness::given_folders(uid, account) {
            Ok((folders, known)) => {
                all.extend(folders);
                complete &= known;
            }
            Err(e) => {
                tracing::debug!("shared folders not known yet: {e:#}");
                complete = false;
            }
        }
    }
    all.retain(|s| !open.iter().any(|(o, _)| o.name == s.name));
    (all, complete)
}

fn refuse(code: &'static str, detail: impl Into<String>) -> Refusal {
    Refusal(code, detail.into())
}

/// A disk couldn't read something in a folder.
const UNREAD: &str = "disk-read-failed";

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

pub fn valid_name(name: &str) -> Result<(), Refusal> {
    if name.is_empty()
        || name == "."
        || name == ".."
        || name.starts_with(STAGE)
        || hidden(name)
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
    open_relative(dir, path, flags, mode, nix::fcntl::ResolveFlag::empty())
}

fn open_relative(
    dir: &OwnedFd,
    path: &str,
    flags: i32,
    mode: u32,
    extra: nix::fcntl::ResolveFlag,
) -> Result<OwnedFd, Refusal> {
    open_at(dir, path, flags, mode, extra).map_err(errno)
}

fn open_at(
    dir: &OwnedFd,
    path: &str,
    flags: i32,
    mode: u32,
    extra: nix::fcntl::ResolveFlag,
) -> nix::Result<OwnedFd> {
    use nix::fcntl::{OFlag, OpenHow, ResolveFlag};
    let path = if path.is_empty() { "." } else { path };
    let how = OpenHow::new()
        .flags(OFlag::from_bits_truncate(flags) | OFlag::O_CLOEXEC)
        .mode(Mode::from_bits_truncate(mode))
        .resolve(
            extra
                | ResolveFlag::RESOLVE_BENEATH
                | ResolveFlag::RESOLVE_NO_SYMLINKS
                | ResolveFlag::RESOLVE_NO_MAGICLINKS,
        );
    nix::fcntl::openat2(dir, path, how)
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

struct Place {
    share: Visible,
    root: OwnedFd,
    path: String,
    live: Option<OwnedFd>,
    asked: std::sync::Arc<answering::Asked>,
}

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
    let share = allowed(state, account, params)?;
    enter(state, share, params, write)
}

/// The share a request names, when `account` may open it.
fn allowed(state: &StateFiles, account: &str, params: &Value) -> Result<Visible, Refusal> {
    let name = param_str(params, "share")?;
    visible(state, account, params)
        .into_iter()
        .find(|s| s.name == name)
        .ok_or_else(|| {
            let (paused, _) = paused(state, account, params, &[]);
            if paused.iter().any(|s| s.name == name) {
                return refuse(
                    "share-paused",
                    "This folder is paused right now. It opens again once its pool is available.",
                );
            }
            refuse(
                "not-found",
                "This folder can't be opened right now. It may be paused, or your access has changed. Try again later.",
            )
        })
}

fn enter(
    state: &StateFiles,
    share: Visible,
    params: &Value,
    write: bool,
) -> Result<Place, Refusal> {
    answering::require(&share)?;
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
        asked: Default::default(),
    })
}

// Credential changes are confined to a disposable Linux thread, never a Tokio worker.
fn as_caller<T: Send>(
    account: &str,
    p: &Place,
    action: impl FnOnce() -> Result<T, Refusal> + Send,
) -> Result<T, Refusal> {
    run_as(owner(account)?, false, p, action)
}

/// Like `as_caller`, for work that gives files back to their former owners.
fn as_restorer<T: Send>(
    who: (u32, u32),
    p: &Place,
    action: impl FnOnce() -> Result<T, Refusal> + Send,
) -> Result<T, Refusal> {
    run_as(who, true, p, action)
}

fn run_as<T: Send>(
    who: (u32, u32),
    restorer: bool,
    p: &Place,
    action: impl FnOnce() -> Result<T, Refusal> + Send,
) -> Result<T, Refusal> {
    // Imported disks have foreign ownership and a separate read-only policy.
    if p.share.imported() {
        return action();
    }
    std::thread::scope(|scope| {
        std::thread::Builder::new()
            .spawn_scoped(scope, move || {
                drop_privileges(who, restorer)?;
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

/// What `privileged` may use. Nothing of it applies outside that call.
const RESTORER: rustix::thread::CapabilitySet = rustix::thread::CapabilitySet::CHOWN
    .union(rustix::thread::CapabilitySet::FOWNER)
    .union(rustix::thread::CapabilitySet::FSETID)
    .union(rustix::thread::CapabilitySet::DAC_OVERRIDE);

fn drop_privileges((uid, gid): (u32, u32), restorer: bool) -> Result<(), Refusal> {
    use rustix::thread::{self, CapabilitySet, CapabilitySets, Gid, Uid};
    // The service's umask would take other editors' access to new files.
    nix::sched::unshare(nix::sched::CloneFlags::CLONE_FS).map_err(errno)?;
    nix::sys::stat::umask(Mode::empty());
    thread::set_keep_capabilities(restorer)
        .and_then(|_| thread::set_thread_groups(&[]))
        .and_then(|_| thread::set_thread_gid(Gid::from_raw(gid)))
        .and_then(|_| thread::set_thread_uid(Uid::from_raw(uid)))
        .and_then(|_| {
            let empty = CapabilitySet::empty();
            let permitted = thread::capabilities(None)?.permitted & RESTORER;
            let sets = CapabilitySets {
                effective: empty,
                permitted,
                inheritable: empty,
            };
            thread::set_capabilities(None, sets)
        })
        .map_err(|e| io(e.into()))
}

fn privileged<T>(step: impl FnOnce() -> Result<T, Refusal>) -> Result<T, Refusal> {
    use rustix::thread::{capabilities, set_capabilities};
    let before = capabilities(None).map_err(|e| io(e.into()))?;
    let mut raised = before;
    raised.effective |= before.permitted & RESTORER;
    set_capabilities(None, raised).map_err(|e| io(e.into()))?;
    let result = step();
    if set_capabilities(None, before).is_err() {
        std::process::abort();
    }
    result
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

/// Snapshot names are reserved in every path component.
fn hidden(name: &str) -> bool {
    matches!(name, ".zfs" | ".snapshots")
}

/// What the dashboard never shows, whoever asks.
fn internal(top: bool, name: &str) -> bool {
    matches!(name, "." | "..")
        || (top && hidden(name))
        || name.starts_with(UPLOAD_PREFIX)
        || name.starts_with(STAGE)
}

const RECYCLE: &str = ".recycle";

fn has_recycle_bin(p: &Place) -> bool {
    p.root
        .try_clone()
        .and_then(|root| crate::storage::shares::recycle_root(&root.into(), None))
        .is_ok()
}

fn below(folder: &str, name: &str) -> String {
    if folder.is_empty() {
        name.to_owned()
    } else {
        format!("{folder}/{name}")
    }
}

fn contents(account: &str, p: &Place, params: &Value) -> Result<Value, Refusal> {
    let order = Order::from(params)?;
    let mut answer = as_caller(account, p, || list(p, params["cursor"].as_str(), order))?;
    if p.live.is_none() && p.share.level == ShareLevel::Write && has_recycle_bin(p) {
        if p.path.is_empty()
            && let Some(entries) = answer["entries"].as_array_mut()
        {
            entries.retain(|e| e["name"] != RECYCLE);
        }
        let network = format!("{RECYCLE}/{account}");
        if as_caller(account, p, || {
            let dir =
                restores::open_beneath(&p.root, &network, libc::O_DIRECTORY | libc::O_RDONLY, 0)?;
            Ok(rustix::fs::Dir::read_from(&dir)
                .map_err(|e| io(e.into()))?
                .flatten()
                .any(|e| !matches!(e.file_name().to_bytes(), b"." | b"..")))
        })
        .unwrap_or(false)
        {
            answer["networkDeleted"] = json!(network);
        }
    }
    if params["borrow"] == true {
        answer["mounts"] = json!(p.share.mounts());
    }
    Ok(answer)
}

/// `files-shares`, `files-list`, `files-search`, `files-mkdir`, `files-start-folder`, `files-rename`,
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
            let open = answering::glance(visible(state, account, params));
            let (paused, complete) = paused(state, account, params, &open);
            if !complete && open.is_empty() && paused.is_empty() {
                return Err(refuse(
                    "shares-checking",
                    "The server is still checking your shared folders. Try again shortly.",
                ));
            }
            let mut entries = open
                .into_iter()
                .map(|(s, silent)| {
                    let snapshots = s.history.is_some() || snapshot_root(state, &s, "x").is_ok();
                    json!({
                        "interrupted":restores::merge::interrupted(state,&s,params), "unavailable": silent,
                        "name": s.name, "displayName": s.display_name, "pool": s.pool(), "level": s.level,
                        "readOnly": s.read_only, "snapshots": snapshots, "restore":restorable(&s,params["uid"].as_str().unwrap_or_default(),account)
                    })
                })
                .collect::<Vec<_>>();
            entries.extend(paused.into_iter().map(|s| {
                json!({
                    "interrupted": null, "unavailable": true, "paused": true,
                    "name": s.name, "displayName": s.display_name, "pool": s.pool(), "level": s.level,
                    "readOnly": s.read_only, "snapshots": false, "restore": false
                })
            }));
            if !complete {
                for entry in &mut entries {
                    entry["incomplete"] = json!(true);
                }
            }
            Ok(json!(entries))
        }
        "list" => {
            let share = allowed(state, account, params)?;
            let (state, account, params) = (state.clone(), account.to_owned(), params.clone());
            answering::wait(&share.clone(), move |asked| {
                let mut p = enter(&state, share, &params, false)?;
                p.asked = asked;
                contents(&account, &p, &params)
            })
        }
        "search" => search::handle(state, account, params),
        "search-stop" => {
            search::stop(account, param_str(params, "id")?);
            Ok(Value::Null)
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
        "copy" => {
            let uid = param_str(params, "uid")?;
            let destination = json!({"uid":uid,"share":param_str(params,"share")?,"path":param_str(params,"to")?});
            let copy_path = |path: &str| {
                let parts = components(path)?;
                if parts.iter().any(|part| part.starts_with(UPLOAD_PREFIX)) {
                    return Err(refuse(
                        "request-invalid",
                        "cannot copy an upload in progress",
                    ));
                }
                Ok(parts.join("/"))
            };
            copy_path(param_str(params, "to")?)?;
            let live = place(state, account, &destination, true)?;
            if !restorable(&live.share, uid, account) {
                return Err(refuse("read-only", "editor access required"));
            }
            let source = json!({"uid":uid,"share":param_str(params,"from")?});
            let from = place(state, account, &source, false)?;
            let mut paths = string_list(params, "paths")?;
            for path in &mut paths {
                *path = copy_path(path)?;
                if path.is_empty()
                    || from.share.source == live.share.source
                        && (live.path == *path || live.path.starts_with(&format!("{path}/")))
                {
                    return Err(refuse(
                        "request-invalid",
                        "invalid copy destination or name",
                    ));
                }
            }
            restores::start(state, account, &destination, live, from, paths, true)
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
            if params["merge"] == "dismiss" {
                return restores::merge::dismiss(state, account, param_str(params, "uid")?, &live);
            }
            valid_name(param_str(params, "snapshot")?)?;
            let from = place(state, account, params, false)?;
            if from.share.source != live.share.source {
                return Err(refuse("not-found", "share changed"));
            }
            if params.get("merge").is_some() {
                return restores::start(state, account, params, live, from, vec![], true);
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
        "discard" if params.get("cleanup").is_some() => {
            uploads::discard(state, params["cleanup"].clone())?;
            Ok(Value::Null)
        }
        "trash" => deleted::handle(state, account, "delete", params),
        "delete" | "undelete" | "purge" => deleted::handle(state, account, action, params),
        "deleted" => {
            let share = allowed(state, account, params)?;
            let (state, account, params) = (state.clone(), account.to_owned(), params.clone());
            answering::wait(&share.clone(), move |asked| {
                let mut p = enter(&state, share, &params, true)?;
                p.asked = asked;
                deleted::list(&state, &account, &params, &p)
            })
        }
        "mkdir" | "start-folder" | "rename" | "move" | "erase" | "commit" | "discard" => {
            let _editing = Editing::begin(params)?;
            let p = place(state, account, params, true)?;
            let ended = AtomicBool::new(false);
            let run = || as_caller(account, &p, || mutate(account, &p, action, params, &ended));
            if !matches!(action, "move" | "erase") {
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
            let source = |path: &str| {
                let (parent, name) = parent_and_name(path)?;
                let dir = open_beneath(&p.root, &parent, libc::O_DIRECTORY | libc::O_RDONLY, 0)?;
                Ok::<_, Refusal>((dir, name))
            };
            // Nothing moves unless everything can.
            let mut names = std::collections::HashSet::new();
            for (index, path) in paths.iter().enumerate() {
                unless_ended(ended)?;
                let (dir, name) = source(path)?;
                // A folder cannot go inside itself.
                if to == *path || to.starts_with(&format!("{path}/")) {
                    return Err(refuse(
                        "request-invalid",
                        format!("{name} cannot go inside itself"),
                    ));
                }
                let st = readable(&dir, &name)?
                    .ok_or_else(|| refuse("not-found", "no such file or folder"))?;
                // A folder's date changes with everything saved in it.
                let was = &params["was"][index];
                if is_file(&st) && !was.is_null() && *was != json!([st.st_size, st.st_mtime]) {
                    return Err(refuse("file-changed", format!("{name} has changed")));
                }
                if stat_at(&target, &name).is_ok() || !names.insert(name) {
                    return Err(refuse(
                        "exists",
                        "something with that name is already there",
                    ));
                }
            }
            for (index, path) in paths.iter().enumerate() {
                let moved = unless_ended(ended)
                    .and_then(|()| source(path))
                    .and_then(|(dir, name)| rename(&dir, &name, &target, &name));
                match moved {
                    Err(e) if index > 0 => return Ok(json!({ "moved": index, "error": e.0 })),
                    moved => moved?,
                }
            }
            Ok(json!({ "moved": paths.len() }))
        }
        "erase" => {
            if params["permanent"] != true {
                return Err(swapped());
            }
            let paths = string_list(params, "paths")?;
            for (index, path) in paths.iter().enumerate() {
                let (parent, name) = parent_and_name(path)?;
                let dir = restores::open_beneath(
                    &p.root,
                    &parent,
                    libc::O_DIRECTORY | libc::O_RDONLY,
                    0,
                )?;
                if let Some(versions) = params.get("versions")
                    && versions[index] != deleted::version(&dir, &name)?
                {
                    return Err(swapped());
                }
                let name = match folder_attempt(&name) {
                    Some(prefix) => detach(&dir, &name, prefix)?,
                    None => name,
                };
                remove_tree(&dir, &name, None, ended)?;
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

/// The part of an unfinished folder upload's name that every attempt at it shares.
fn folder_attempt(name: &str) -> Option<&str> {
    let (prefix, nonce) = name.split_at_checked(name.len().checked_sub(32)?)?;
    let key = prefix
        .strip_prefix(UPLOAD_PREFIX)?
        .strip_prefix("folder-")?
        .strip_suffix('-')?;
    let hex = |text: &str| text.bytes().all(|b| b.is_ascii_hexdigit());
    (key.len() == 64 && hex(key) && hex(nonce)).then_some(prefix)
}

fn fresh_attempt(prefix: &str) -> Result<String, Refusal> {
    let mut nonce = [0; 16];
    getrandom(&mut nonce)?;
    Ok(format!(
        "{prefix}{}",
        data_encoding::HEXLOWER.encode(&nonce)
    ))
}

/// Renames an unfinished folder upload before it is deleted, so that a late rename cannot publish
/// a partial tree. Fails if the folder was published first.
fn detach(dir: &OwnedFd, name: &str, prefix: &str) -> Result<String, Refusal> {
    let discarded = fresh_attempt(prefix)?;
    rename(dir, name, dir, &discarded)?;
    Ok(discarded)
}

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
    let mut stale = Vec::new();
    for entry in rustix::fs::Dir::read_from(dir).map_err(|e| io(e.into()))? {
        let entry = entry.map_err(|e| io(e.into()))?;
        if let Ok(old) = entry.file_name().to_str()
            && folder_attempt(old) == Some(prefix.as_str())
        {
            stale.push(old.to_owned());
        }
    }
    for old in stale {
        let info = stat_at(dir, &old)?;
        if is_dir(&info) && info.st_uid == who.0 {
            remove(dir, &detach(dir, &old, &prefix)?)?;
        }
    }
    let stage = fresh_attempt(&prefix)?;
    mkdir_at(dir, &stage)?;
    let fd = open_beneath(dir, &stage, libc::O_DIRECTORY | libc::O_RDONLY, 0)?;
    chown_fd(&fd, who, 0o2770)?;
    Ok(stage)
}

/// Opens a file to download (`read`) or a new hidden file to upload into (`upload`, in the folder
/// `path`). Returns the descriptor and what the caller needs to know: its size, its name, and for
/// an upload the hidden name to commit.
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
                let cleanup = uploads::Temporary::new(&dir, &fd, &temp, p.share.pool());
                match cleanup {
                    Ok(cleanup) => Ok((
                        fd,
                        json!({
                            "temp": temp, "mounts": p.share.mounts(), "pool": p.share.pool(), "cleanup": cleanup,
                        }),
                    )),
                    Err(error) => {
                        let _ = unlink_at(&dir, &temp, false);
                        Err(error)
                    }
                }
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

const PAGE: usize = 128;
const MOST: usize = 2000;

#[derive(Debug, Clone, Copy)]
enum By {
    Name,
    Size,
    Modified,
}

/// How a listing is sorted, and how much of it one answer holds.
#[derive(Debug, Clone, Copy)]
struct Order {
    by: By,
    down: bool,
    page: usize,
}

impl Order {
    fn from(params: &Value) -> Result<Self, Refusal> {
        let by = match params["sort"].as_str() {
            None | Some("name") => By::Name,
            Some("size") => By::Size,
            Some("modified") => By::Modified,
            Some(_) => return Err(refuse("request-invalid", "unknown sort order")),
        };
        let page = params["limit"].as_u64().map_or(PAGE, |n| n as usize);
        Ok(Self {
            by,
            down: params["down"] == true,
            page: page.clamp(1, MOST),
        })
    }

    fn key(self, file: bool, value: i64, name: &str) -> Key {
        Key {
            file,
            value,
            lower: name.to_lowercase(),
            name: name.to_owned(),
            down: self.down,
        }
    }

    /// The size of a folder says nothing about what is in it.
    fn value(self, st: &libc::stat) -> i64 {
        match self.by {
            By::Name => 0,
            By::Size if is_dir(st) => 0,
            By::Size => st.st_size,
            By::Modified => st.st_mtime,
        }
    }

    fn after(self, cursor: &str) -> Result<Key, Refusal> {
        let (kind, value, name) = cursor
            .split_at_checked(1)
            .filter(|(kind, _)| matches!(*kind, "d" | "f"))
            .and_then(|(kind, rest)| {
                let (value, name) = match self.by {
                    By::Name => (0, rest),
                    _ => {
                        let (value, name) = rest.split_once('/')?;
                        (value.parse().ok()?, name)
                    }
                };
                (!name.is_empty() && name.len() <= 255).then_some((kind, value, name))
            })
            .ok_or_else(|| refuse("request-invalid", "invalid directory cursor"))?;
        Ok(self.key(kind == "f", value, name))
    }

    fn cursor(self, last: &Key) -> String {
        let kind = if last.file { "f" } else { "d" };
        match self.by {
            By::Name => format!("{kind}{}", last.name),
            _ => format!("{kind}{}/{}", last.value, last.name),
        }
    }
}

/// Folders come before files. Equal sizes and dates go by name.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Key {
    file: bool,
    value: i64,
    lower: String,
    name: String,
    down: bool,
}

impl Ord for Key {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        let order =
            (self.value, &self.lower, &self.name).cmp(&(other.value, &other.lower, &other.name));
        let order = if self.down { order.reverse() } else { order };
        self.file.cmp(&other.file).then(order)
    }
}

impl PartialOrd for Key {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

/// Why a folder itself can't be listed.
fn unlisted(e: nix::errno::Errno) -> Refusal {
    use nix::errno::Errno;
    match e {
        Errno::EIO | Errno::EUCLEAN => refuse(UNREAD, format!("A disk can't read it: {e}")),
        e => errno(e),
    }
}

/// Leaves out what is gone or closed to the caller, but nothing that a disk can't read. The
/// folder would look complete without it.
fn seen<T>(entry: nix::Result<T>) -> Result<Option<T>, Refusal> {
    use nix::errno::Errno;
    match entry {
        Ok(entry) => Ok(Some(entry)),
        Err(Errno::ENOENT | Errno::EACCES | Errno::EPERM | Errno::ELOOP | Errno::EXDEV) => Ok(None),
        // A socket, a folder that became a file, or a path too long to open.
        Err(Errno::ENXIO | Errno::ENOTDIR | Errno::ENAMETOOLONG) => Ok(None),
        Err(e @ (Errno::EMFILE | Errno::ENFILE | Errno::ENOMEM)) => Err(errno(e)),
        Err(e) => Err(refuse(UNREAD, format!("A disk can't read it: {e}"))),
    }
}

/// `Some(None)` is an entry that a disk can't read. Only that entry is missing then, not the
/// whole folder.
fn or_unread<T>(seen: Result<Option<T>, Refusal>) -> Result<Option<Option<T>>, Refusal> {
    match seen {
        Err(e) if e.0 == UNREAD => Ok(Some(None)),
        seen => Ok(seen?.map(Some)),
    }
}

/// What the path is, if the caller may open it.
fn opened(dir: &OwnedFd, path: &str) -> nix::Result<libc::stat> {
    #[cfg(test)]
    if path.ends_with("unreadable") {
        return Err(nix::errno::Errno::EIO);
    }
    let open = |flags| open_at(dir, path, flags, 0, nix::fcntl::ResolveFlag::empty());
    let fd = match open(libc::O_RDONLY | libc::O_NONBLOCK) {
        // The caller may open it, but another program has a lease on it.
        Err(nix::errno::Errno::EAGAIN) => open(libc::O_PATH),
        fd => fd,
    }?;
    nix::sys::stat::fstat(&fd)
}

/// An entry as the dashboard shows it, unless the caller may not open it.
fn describe(
    p: &Place,
    dir: &OwnedFd,
    folder: &str,
    name: &str,
    st: &libc::stat,
) -> Result<Option<Value>, Refusal> {
    let kind = |st: &libc::stat| {
        if is_dir(st) {
            "folder"
        } else if is_file(st) {
            "file"
        } else {
            "other"
        }
    };
    if !p.share.imported() && (kind(st) == "other" || seen(opened(dir, name))?.is_none()) {
        return Ok(None);
    }
    let mut item =
        json!({ "name": name, "kind": kind(st), "size": st.st_size, "modified": st.st_mtime });
    if let Some(live) = &p.live {
        let current = match opened(live, &below(folder, name)) {
            Err(nix::errno::Errno::ENOENT | nix::errno::Errno::ENOTDIR) => None,
            now => match seen(now)? {
                None => return Ok(None),
                now => now,
            },
        };
        item["current"] = current.map_or(
            Value::Null,
            |v| json!({ "size": v.st_size, "modified": v.st_mtime, "kind": kind(&v) }),
        );
    }
    Ok(Some(item))
}

/// Looks at entries of a folder with several threads that take `each` at a time. Hard disks
/// answer many waiting reads in far less time than one by one.
fn together<'a, T: Sync, R: Send>(
    items: &'a [T],
    each: usize,
    look: impl Fn(&'a T) -> Result<Option<R>, Refusal> + Sync,
) -> Result<Vec<R>, Refusal> {
    let parts = Mutex::new(items.chunks(each));
    let next = || parts.lock().unwrap_or_else(|e| e.into_inner()).next();
    std::thread::scope(|scope| {
        let work = || {
            let mut seen = Vec::new();
            while let Some(part) = next() {
                for item in part {
                    seen.extend(look(item)?);
                }
            }
            Ok(seen)
        };
        let threads = (0..items.len().div_ceil(each).min(16))
            .map(|_| std::thread::Builder::new().spawn_scoped(scope, work));
        let threads: Vec<_> = threads.collect();
        let mut all = Vec::new();
        for thread in threads {
            let seen = thread.map_err(io)?.join();
            all.extend(seen.map_err(|_| refuse("internal", "reader stopped"))??);
        }
        Ok(all)
    })
}

fn list(p: &Place, cursor: Option<&str>, order: Order) -> Result<Value, Refusal> {
    let flags = libc::O_DIRECTORY | libc::O_RDONLY;
    let dir = open_at(&p.root, &p.path, flags, 0, nix::fcntl::ResolveFlag::empty());
    let dir = dir.map_err(unlisted)?;
    let failed = |e: rustix::io::Errno| unlisted(nix::errno::Errno::from_raw(e.raw_os_error()));
    let read = rustix::fs::Dir::read_from(&dir).map_err(failed)?;
    let after = cursor.map(|c| order.after(c)).transpose()?;
    let look = |name: &str| {
        let flags = nix::fcntl::AtFlags::AT_SYMLINK_NOFOLLOW;
        or_unread(seen(nix::sys::stat::fstatat(&dir, name, flags)))
    };
    let mut found = Vec::new();
    for entry in read {
        p.asked.step();
        let entry = entry.map_err(failed)?;
        let name = entry.file_name();
        let Ok(name) = name.to_str() else { continue };
        if internal(p.path.is_empty(), name) {
            continue;
        }
        let folder = match entry.file_type() {
            rustix::fs::FileType::Unknown => look(name)?.flatten().is_some_and(|st| is_dir(&st)),
            kind => kind.is_dir(),
        };
        found.push((order.key(!folder, 0, name), entry.ino(), None));
    }
    if !matches!(order.by, By::Name) {
        // Entries made together are next to each other on the disk.
        found.sort_unstable_by_key(|(_, ino, _)| *ino);
        found = together(&found, 16, |(key, ino, _)| {
            p.asked.step();
            let Some(st) = look(&key.name)? else {
                return Ok(None);
            };
            let key = match &st {
                Some(st) => order.key(!is_dir(st), order.value(st), &key.name),
                None => key.clone(),
            };
            Ok(Some((key, *ino, Some(st))))
        })?;
    }
    found.retain(|(key, ..)| after.as_ref().is_none_or(|a| key > a));
    found.sort_unstable_by(|(a, ..), (b, ..)| a.cmp(b));
    // Where the next page starts. What can't be read doesn't fill a page.
    let past = |entries: &[(&Key, Option<Value>)]| {
        let mut shown = (0..entries.len()).filter(|i| entries[*i].1.is_some());
        shown.nth(order.page)
    };
    let mut entries = Vec::new();
    for part in found.chunks(order.page + 1) {
        let mut shown = together(part, 1, |(key, _, st)| {
            p.asked.step();
            // A row has the size and date it was sorted by.
            let st = match st {
                None => look(&key.name)?,
                st => *st,
            };
            let item = match st {
                None => None,
                Some(None) => Some(None),
                Some(Some(st)) => or_unread(describe(p, &dir, &p.path, &key.name, &st))?,
            };
            Ok(item.map(|item| (key, item)))
        })?;
        shown.sort_unstable_by_key(|(key, _)| *key);
        entries.extend(shown);
        if past(&entries).is_some() {
            break;
        }
    }
    let next = past(&entries).map(|end| {
        entries.truncate(end);
        order.cursor(entries[end - 1].0)
    });
    let (entries, unreadable): (Vec<_>, Vec<_>) =
        entries.into_iter().partition(|(_, item)| item.is_some());
    let entries: Vec<_> = entries.into_iter().filter_map(|(_, item)| item).collect();
    let unreadable: Vec<_> = unreadable.iter().map(|(key, _)| &key.name).collect();
    Ok(
        json!({ "share": p.share.name, "path": p.path, "writable": p.live.is_none() && p.share.level == ShareLevel::Write, "entries": entries, "unread": unreadable.len(), "unreadable": unreadable, "next": next }),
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
    remove_tree(dir, name, None, &AtomicBool::new(false))
}
/// `staged` is the restore whose unfinished copy this is.
fn remove_tree(
    dir: &OwnedFd,
    name: &str,
    staged: Option<&restores::Job>,
    ended: &AtomicBool,
) -> Result<(), Refusal> {
    unless_ended(ended)?;
    let st = stat_at(dir, name)?;
    if is_dir(&st) {
        let child = restores::open_beneath(
            dir,
            name,
            libc::O_DIRECTORY | libc::O_RDONLY | libc::O_NOFOLLOW,
            0,
        )?;
        if let Some(job) = staged {
            job.made_folder(&child)?;
            privileged(|| {
                nix::unistd::fchown(&child, Some(nix::unistd::geteuid()), None).map_err(errno)?;
                nix::sys::stat::fchmod(&child, Mode::S_IRWXU).map_err(errno)
            })?;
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
        if staged.is_none() && is_file(&st) {
            readable(dir, name)?;
        }
        unlink_at(dir, name, false)?;
    }
    Ok(())
}

/// `name`, or `name (2).ext`, `name (3).ext`... when it is taken.
fn free_name(dir: &OwnedFd, name: &str) -> Result<String, Refusal> {
    let available = |candidate: &str| match stat_at(dir, candidate) {
        Ok(_) => Ok(false),
        Err(Refusal("not-found", _)) => Ok(true),
        Err(e) => Err(e),
    };
    if available(name)? {
        return Ok(name.to_owned());
    }
    let (stem, ext) = match name.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() => (s, format!(".{e}")),
        _ => (name, String::new()),
    };
    for n in 2..10_000 {
        let suffix = format!(" ({n})");
        let room = 255 - suffix.len();
        let first = stem.chars().next().map_or(0, char::len_utf8);
        let extension = &ext[..ext.floor_char_boundary(room - first)];
        let prefix = &stem[..stem.floor_char_boundary(room - extension.len())];
        let candidate = format!("{prefix}{suffix}{extension}");
        if available(&candidate)? {
            return Ok(candidate);
        }
    }
    Err(refuse("exists", name))
}

#[test]
fn a_numbered_copy_keeps_whole_characters_and_the_extension() {
    let temp = tempfile::tempdir().unwrap();
    let dir = open_root(temp.path().to_str().unwrap()).unwrap();
    let name = format!("{}.jpg", "界".repeat(83));
    std::fs::write(temp.path().join(&name), b"").unwrap();
    let copy = free_name(&dir, &name).unwrap();
    assert_eq!(copy, format!("{} (2).jpg", "界".repeat(82)));
}

/// Moves an entry under `name`, or its next free number, and returns the name it got.
fn rename_free(from: &OwnedFd, old: &str, to: &OwnedFd, name: &str) -> Result<String, Refusal> {
    loop {
        let free = free_name(to, name)?;
        match rename(from, old, to, &free) {
            // Someone else took it in between.
            Err(Refusal("exists", _)) if stat_at(to, &free).is_ok() => {}
            result => return result.map(|()| free),
        }
    }
}

fn ensure_dirs(
    root: &OwnedFd,
    source: &OwnedFd,
    path: &str,
    job: &restores::Job,
) -> Result<OwnedFd, Refusal> {
    use restores::open_beneath;
    let mut dir = open_beneath(root, "", libc::O_DIRECTORY | libc::O_RDONLY, 0)?;
    let mut original = open_beneath(source, "", libc::O_DIRECTORY | libc::O_RDONLY, 0)?;
    for part in components(path)? {
        original = open_beneath(&original, part, libc::O_DIRECTORY | libc::O_RDONLY, 0)?;
        if let Err(Refusal("not-found", _)) = stat_at(&dir, part) {
            make_dir(&dir, part, &original, job)?;
        }
        dir = open_beneath(&dir, part, libc::O_DIRECTORY | libc::O_RDONLY, 0)?;
    }
    Ok(dir)
}

/// An empty folder with the access of `original`. It appears complete.
fn make_dir(
    parent: &OwnedFd,
    name: &str,
    original: &OwnedFd,
    job: &restores::Job,
) -> Result<(), Refusal> {
    publish(parent, name, job, |stage| {
        let dir = job.new_folder(stage, "item")?;
        let made = dir.id()?;
        job.access(original, &dir, 0o2770, name)?;
        nix::unistd::fsync(&dir.0).map_err(errno)?;
        Ok(Some(made))
    })
}

fn mkdir_mode(dir: &OwnedFd, name: &str, mode: u32) -> Result<(), Refusal> {
    nix::sys::stat::mkdirat(dir, name, Mode::from_bits_truncate(mode)).map_err(errno)
}

mod restores;
pub use restores::recover_staged_restores;
pub(crate) use restores::smart::cloud as smart_tree;
pub(crate) use restores::{restoring, retry_staged_restores};
pub(crate) mod smart_file;

fn restore(
    live: Place,
    from: Place,
    who: (u32, u32),
    job: &restores::Job,
) -> Result<Value, Refusal> {
    drop_privileges(who, true)?;
    restore_paths(job, |paths| {
        if job.copying() {
            let (parent, name) = parent_and_name(&paths[0])?;
            let source =
                restores::open_beneath(&from.root, &parent, libc::O_DIRECTORY | libc::O_RDONLY, 0)?;
            let dest = restores::open_beneath(
                &live.root,
                &live.path,
                libc::O_DIRECTORY | libc::O_RDONLY,
                0,
            )?;
            let free = job.copy_name(&dest, &live.path, &paths[0])?;
            publish(&dest, &free, job, |stage| {
                copy(&source, &name, stage, "item", job, None, 0)
            })?;
            Ok(vec![free])
        } else {
            restore_next(&live, &from, paths, job)
        }
    })
}

/// `next` restores the first of the paths left, or several that go together.
fn restore_paths(
    job: &restores::Job,
    mut next: impl FnMut(&[String]) -> Result<Vec<String>, Refusal>,
) -> Result<Value, Refusal> {
    let mut restored = Vec::new();
    let mut left = &job.paths[..];
    while !left.is_empty() {
        match next(left) {
            Ok(names) => {
                left = &left[names.len()..];
                restored.extend(names);
            }
            Err(mut e) => {
                if !restored.is_empty() {
                    let action = if job.copying() { "copied" } else { "restored" };
                    e.1.push_str(&format!("; already {action} {}", restored.join(", ")));
                }
                return Err(e);
            }
        }
    }
    Ok(json!({"restored":restored}))
}

fn siblings(paths: &[String]) -> &[String] {
    let parent = |p: &String| p.rsplit_once('/').map(|(parent, _)| parent.to_owned());
    let same = paths.iter().take_while(|p| parent(p) == parent(&paths[0]));
    &paths[..same.count()]
}

fn restore_next(
    live: &Place,
    from: &Place,
    paths: &[String],
    job: &restores::Job,
) -> Result<Vec<String>, Refusal> {
    job.check()?;
    let (parent, name) = parent_and_name(&paths[0])?;
    let way = restores::Way::new(&live.root, &from.root, &parent)?;
    let supported = |name: &str| {
        let st = stat_at(&way.source, name)?;
        if !is_file(&st) && !is_dir(&st) {
            return Err(refuse(
                "request-invalid",
                "only files and folders can be restored",
            ));
        }
        Ok(())
    };
    let Some((top, _)) = way.missing.first() else {
        supported(&name)?;
        let free = free_name(&way.parent, &name)?;
        let existing = readable(&way.parent, &name)?
            .filter(is_dir)
            .map(|_| open_beneath(&way.parent, &name, libc::O_DIRECTORY | libc::O_RDONLY, 0))
            .transpose()?;
        publish(&way.parent, &free, job, |stage| {
            copy(&way.source, &name, stage, "item", job, existing.as_ref(), 0)
        })?;
        return Ok(vec![if parent.is_empty() {
            free
        } else {
            format!("{parent}/{free}")
        }]);
    };
    // Once the folder is back, this person may not be able to add the others.
    let paths = siblings(paths);
    publish(&way.parent, top, job, |stage| {
        let mut folders: Vec<New> = Vec::new();
        for (part, _) in &way.missing {
            folders.push(match folders.last() {
                Some(above) => job.new_folder(above, part)?,
                None => job.new_folder(stage, "item")?,
            });
        }
        let made = folders[0].id()?;
        let inside = &folders[folders.len() - 1];
        for path in paths {
            let (_, name) = parent_and_name(path)?;
            supported(&name)?;
            copy(&way.source, &name, inside, &name, job, None, 0)?;
        }
        for (dir, (part, original)) in folders.iter().zip(&way.missing).rev() {
            job.access(original, dir, 0o2770, part)?;
            nix::unistd::fsync(&dir.0).map_err(errno)?;
        }
        Ok(Some(made))
    })?;
    Ok(paths.to_vec())
}

type Id = (u64, u64);

fn id(st: &libc::stat) -> Id {
    (st.st_dev, st.st_ino)
}

/// An entry this thread has just created and still owns, reached only through
/// the descriptor from then.
struct New(OwnedFd);

impl std::ops::Deref for New {
    type Target = OwnedFd;
    fn deref(&self) -> &OwnedFd {
        &self.0
    }
}

impl New {
    fn folder(parent: &OwnedFd, name: &str, mode: u32) -> Result<Self, Refusal> {
        mkdir_mode(parent, name, mode)?;
        let dir = Self(restores::open_beneath(
            parent,
            name,
            libc::O_DIRECTORY | libc::O_RDONLY | libc::O_NOFOLLOW,
            0,
        )?);
        dir.own()?;
        empty(&dir)?;
        Ok(dir)
    }

    fn file(parent: &OwnedFd, name: &str, mode: u32) -> Result<Self, Refusal> {
        let flags = libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW;
        restores::open_beneath(parent, name, flags, mode).map(Self)
    }

    fn id(&self) -> Result<Id, Refusal> {
        Ok(id(&fstat(self)?))
    }

    fn own(&self) -> Result<(), Refusal> {
        if fstat(self)?.st_uid != nix::unistd::geteuid().as_raw() {
            return Err(swapped());
        }
        Ok(())
    }
}

fn swapped() -> Refusal {
    refuse(
        "request-invalid",
        "The restored copy was changed by someone else",
    )
}

fn empty(dir: &OwnedFd) -> Result<(), Refusal> {
    for entry in rustix::fs::Dir::read_from(dir).map_err(|e| io(e.into()))? {
        let entry = entry.map_err(|e| io(e.into()))?;
        if !matches!(entry.file_name().to_bytes(), b"." | b"..") {
            return Err(swapped());
        }
    }
    Ok(())
}

fn stage_name() -> Result<String, Refusal> {
    let mut nonce = [0; 16];
    getrandom(&mut nonce)?;
    Ok(format!("{STAGE}{}", data_encoding::HEXLOWER.encode(&nonce)))
}

/// Make a folder beside the destination that only the service can enter. The person restoring
/// works in a second one inside it, so nobody can exchange what is given owners there.
fn enclose(parent: &OwnedFd, temp: &str) -> Result<OwnedFd, Refusal> {
    use rustix::thread::{CapabilitySet, capabilities};
    let outer = New::folder(parent, temp, 0o700)?;
    privileged(|| {
        let now = capabilities(None).map_err(|e| io(e.into()))?;
        if now.effective.contains(CapabilitySet::CHOWN) {
            nix::unistd::fchown(&outer.0, Some(nix::unistd::Uid::from_raw(0)), None)
                .map_err(errno)?;
        }
        if fstat(&outer)?.st_mode & 0o077 != 0 {
            return Err(swapped());
        }
        empty(&outer)
    })
    .inspect_err(|_| {
        let _ = close(parent, temp, &outer);
    })?;
    Ok(outer.0)
}

const WORK: &str = "work";

fn close(parent: &OwnedFd, temp: &str, outer: &OwnedFd) -> Result<(), Refusal> {
    privileged(|| {
        match unlink_at(outer, WORK, true) {
            Ok(()) | Err(Refusal("not-found", _)) => (),
            Err(e) => return Err(e),
        }
        // A writer can rename it in the live directory.
        if stat_at(parent, temp).ok().map(|st| id(&st)) == Some(id(&fstat(outer)?)) {
            unlink_at(parent, temp, true)?;
        }
        Ok(())
    })
}

/// An enclosed folder that is on record, and the one inside to work in.
fn workspace(parent: &OwnedFd, job: &restores::Job) -> Result<(String, OwnedFd, New), Refusal> {
    let temp = stage_name()?;
    let outer = enclose(parent, &temp)?;
    let work = job
        .note(parent, &temp, &outer)
        .and_then(|_| privileged(|| New::folder(&outer, WORK, 0o700)))
        .inspect_err(|_| {
            let _ = close(parent, &temp, &outer);
        })?;
    Ok((temp, outer, work))
}

/// Only what was made here may leave the working folder.
fn still(stage: &OwnedFd, item: &str, made: Option<Id>) -> Result<(), Refusal> {
    if made.is_none() || made != Some(id(&stat_at(stage, item)?)) {
        return Err(swapped());
    }
    Ok(())
}

fn publish(
    dir: &OwnedFd,
    name: &str,
    job: &restores::Job,
    write: impl FnOnce(&OwnedFd) -> Result<Option<Id>, Refusal>,
) -> Result<(), Refusal> {
    let (temp, outer, stage) = workspace(dir, job)?;
    let mut result = (|| {
        let made = write(&stage)?;
        job.check()?;
        nix::unistd::fsync(&stage.0).map_err(errno)?;
        still(&stage, "item", made)?;
        // Moving a folder needs write access to the folder itself.
        job.publish(&stage, dir, name)
    })();
    if result.is_err() && stat_at(&stage, "item").is_ok() {
        result = remove_tree(&stage, "item", Some(job), &AtomicBool::new(false)).and(result);
    }
    let closed = close(dir, &temp, &outer);
    result.and(closed)?;
    nix::unistd::fsync(dir).map_err(errno)
}

/// Take owner, group, mode and access lists from the earlier version. A file
/// gets them before its first byte, a folder before others can reach it.
fn same_access(from: &impl std::os::fd::AsFd, to: &New) -> Result<(), Refusal> {
    use rustix::{fs, io::Errno};
    to.own()?;
    let to = &to.0;
    let st = fs::fstat(from).map_err(|e| io(e.into()))?;
    let dir = is_dir(&fstat(to)?);
    privileged(|| {
        nix::unistd::fchown(to, Some(st.st_uid.into()), Some(st.st_gid.into())).map_err(errno)?;
        let mut buf = vec![0; 65536];
        for list in ["system.posix_acl_access", "system.posix_acl_default"] {
            if list.ends_with("default") && !dir {
                continue;
            }
            match fs::fgetxattr(from, list, &mut buf[..]) {
                Ok(n) => fs::fsetxattr(to, list, &buf[..n], fs::XattrFlags::empty()),
                // Drop what the parent folder passed on.
                Err(Errno::NODATA | Errno::NOTSUP) => match fs::fremovexattr(to, list) {
                    Err(Errno::NODATA | Errno::NOTSUP) => Ok(()),
                    result => result,
                },
                Err(e) => Err(e),
            }
            .map_err(|e| io(e.into()))?;
        }
        let bits = if dir { 0o7777 } else { 0o777 };
        nix::sys::stat::fchmod(to, Mode::from_bits_truncate(st.st_mode & bits)).map_err(errno)
    })
}

fn keep_date(from: &std::fs::File, to: &std::fs::File) -> Result<(), Refusal> {
    let date = from.metadata().and_then(|m| m.modified()).map_err(io)?;
    privileged(|| to.set_modified(date).map_err(io))
}

fn copy(
    from: &OwnedFd,
    name: &str,
    to: &OwnedFd,
    as_name: &str,
    job: &restores::Job,
    existing: Option<&OwnedFd>,
    depth: usize,
) -> Result<Option<Id>, Refusal> {
    if depth > 128 {
        return Err(refuse("request-invalid", "folder nesting too deep"));
    }
    job.check()?;
    let st = stat_at(from, name)?;
    job.admit(to, if is_file(&st) { st.st_size as u64 } else { 0 })?;
    if is_dir(&st) {
        let source = restores::open_beneath(
            from,
            name,
            libc::O_DIRECTORY | libc::O_RDONLY | libc::O_NOFOLLOW,
            0,
        )?;
        let target = job.new_folder(to, as_name)?;
        let made = target.id()?;
        for entry in rustix::fs::Dir::read_from(&source).map_err(|e| io(e.into()))? {
            let entry = entry.map_err(|e| io(e.into()))?;
            let inner = entry
                .file_name()
                .to_str()
                .map_err(|_| refuse("request-invalid", "invalid file name"))?;
            if matches!(inner, "." | "..") {
                continue;
            }
            if hidden(inner) {
                job.omit(inner);
                continue;
            }
            if inner.starts_with(UPLOAD_PREFIX) || inner.starts_with(STAGE) {
                continue;
            }
            if !job.copying() && existing.is_some() {
                let info = stat_at(&source, inner)?;
                if !is_dir(&info) && !is_file(&info) {
                    job.omit(inner);
                    continue;
                }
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
        job.access(&source, &target, 0o2770, name)?;
        nix::unistd::fsync(&target.0).map_err(errno)?;
        Ok(Some(made))
    } else if is_file(&st) {
        let mut source = std::fs::File::from(restores::open_beneath(
            from,
            name,
            libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_NONBLOCK,
            0,
        )?);
        let before = source.metadata().map_err(io)?;
        if !before.is_file() {
            return Err(swapped());
        }
        let file = New::file(to, as_name, 0o600)?;
        let made = file.id()?;
        job.access(&source, &file, 0o660, name)?;
        let mut target = std::fs::File::from(file.0);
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
        if job.copying() {
            let after = source.metadata().map_err(io)?;
            if before.len() != after.len()
                || before.len() != target.metadata().map_err(io)?.len()
                || before.modified().map_err(io)? != after.modified().map_err(io)?
            {
                return Err(swapped());
            }
        } else {
            keep_date(&source, &target)?;
        }
        target.sync_all().map_err(io)?;
        job.copied();
        Ok(Some(made))
    } else if depth > 0 && !job.copying() {
        job.omit(name);
        Ok(None)
    } else {
        Err(refuse(
            "request-invalid",
            format!(
                "Cannot {} “{name}”. Only regular files and folders are supported.",
                if job.copying() { "copy" } else { "restore" }
            ),
        ))
    }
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
        assert!(remove_tree(&root, "a", None, &AtomicBool::new(true)).is_err());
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
            let result = publish(&root, "item", &restores::Job::default(), |stage| {
                let fd = New::file(stage, "item", 0o600)?;
                nix::unistd::write(&fd.0, b"partial").unwrap();
                if !race {
                    return Err(refuse("command-failed", "interrupted"));
                }
                std::fs::write(dir.path().join("item"), "winner").unwrap();
                fd.id().map(Some)
            });
            assert!(result.is_err());
            assert_eq!(dir.path().read_dir().unwrap().count(), usize::from(race));
        }
        assert_eq!(std::fs::read(dir.path().join("item")).unwrap(), b"winner");
    }

    #[test]
    fn entries_brought_back_together_each_get_their_own_name() {
        let (bin, dir) = (temp(), temp());
        std::fs::write(dir.path().join("note.txt"), "newer").unwrap();
        for n in 0..32 {
            std::fs::write(bin.path().join(n.to_string()), n.to_string()).unwrap();
        }
        let open = |d: &tempfile::TempDir| open_root(d.path().to_str().unwrap()).unwrap();
        std::thread::scope(|s| {
            for n in 0..32 {
                let (from, to, dir) = (open(&bin), open(&dir), &dir);
                s.spawn(move || {
                    let name = rename_free(&from, &n.to_string(), &to, "note.txt").unwrap();
                    let text = std::fs::read_to_string(dir.path().join(name)).unwrap();
                    assert_eq!(text, n.to_string());
                });
            }
        });
        let newer = std::fs::read(dir.path().join("note.txt")).unwrap();
        assert_eq!(newer, b"newer");
        assert!(dir.path().join("note (33).txt").exists());
    }

    #[test]
    fn a_folder_swapped_in_is_neither_moved_out_nor_removed() {
        for cancelled in [false, true] {
            let dir = temp();
            let root = open_root(dir.path().to_str().unwrap()).unwrap();
            std::fs::create_dir(dir.path().join("other")).unwrap();
            std::fs::write(dir.path().join("other/file"), "keep").unwrap();
            let job = restores::Job::default();
            let result = publish(&root, "restored", &job, |stage| {
                let made = job.new_folder(stage, "item")?.id()?;
                rename(stage, "item", &root, "aside")?;
                rename(&root, "other", stage, "item")?;
                if cancelled {
                    return Err(refuse("request-invalid", "cancelled"));
                }
                Ok(Some(made))
            });
            assert!(result.is_err());
            assert!(!dir.path().join("restored").exists());
            let work = std::fs::read_dir(dir.path())
                .unwrap()
                .map(|e| e.unwrap().path().join(WORK).join("item/file"))
                .find(|p| p.exists());
            assert_eq!(std::fs::read(work.unwrap()).unwrap(), b"keep");
        }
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

    fn docs(dir: &tempfile::TempDir) -> Place {
        Place {
            share: Visible {
                name: "docs".into(),
                display_name: None,
                path: String::new(),
                source: "pool/docs".into(),
                level: ShareLevel::Write,
                read_only: false,
                history: None,
            },
            root: open_root(dir.path().to_str().unwrap()).unwrap(),
            path: String::new(),
            live: None,
            asked: Default::default(),
        }
    }

    #[test]
    fn a_folder_being_erased_can_no_longer_be_published() {
        let dir = temp();
        let p = docs(&dir);
        let who = fstat(&p.root).unwrap();
        let begin = || start_folder(&p.root, "first", "album", (who.st_uid, who.st_gid)).unwrap();
        let erase = |name: &str, ended: bool| {
            let params = json!({"paths": [name], "permanent": true});
            mutate("anna", &p, "erase", &params, &AtomicBool::new(ended)).map_err(|e| e.0)
        };
        let publish = |name: &str| rename(&p.root, name, &p.root, "album");
        let stage = begin();
        assert_eq!(erase(&stage, true).unwrap_err(), "forbidden");
        assert!(publish(&stage).is_err());
        let stage = begin();
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
        std::fs::write(dir.path().join(&stage).join("photo"), "x").unwrap();
        publish(&stage).unwrap();
        assert_eq!(erase(&stage, false).unwrap_err(), "not-found");
        assert!(dir.path().join("album/photo").exists());
    }

    #[test]
    fn a_move_changes_nothing_unless_every_file_can_go() {
        let dir = temp();
        for folder in ["a", "b", "to"] {
            std::fs::create_dir(dir.path().join(folder)).unwrap();
        }
        for file in ["a/plan", "a/note", "b/plan"] {
            std::fs::write(dir.path().join(file), "text").unwrap();
        }
        let p = docs(&dir);
        let go = |params: Value| mutate("anna", &p, "move", &params, &AtomicBool::new(false));
        let there = |file: &str| dir.path().join(file).exists();
        let refused = go(json!({"to": "to", "paths": ["a/plan", "b/plan"]}));
        assert_eq!(refused.unwrap_err().0, "exists");
        let refused = go(json!({"to": "to", "paths": ["a/plan", "a/note"], "was": [null, [9, 1]]}));
        assert_eq!(refused.unwrap_err().0, "file-changed");
        assert!(there("a/plan") && there("a/note") && there("b/plan"));
        let date = std::fs::metadata(dir.path().join("a/note")).unwrap();
        let date = std::os::unix::fs::MetadataExt::mtime(&date);
        let moved =
            go(json!({"to": "to", "paths": ["a/plan", "a/note"], "was": [null, [4, date]]}));
        assert_eq!(moved.unwrap(), json!({"moved": 2}));
        assert!(there("to/plan") && there("to/note") && !there("a/plan"));
    }

    #[test]
    fn every_sort_order_pages_through_all_entries_once() {
        let dir = temp();
        let state = StateFiles::new(dir.path().join("storage"), dir.path().join("runtime"));
        let root = dir.path().join("docs");
        std::fs::create_dir_all(root.join("folder")).unwrap();
        for (name, size) in [("b", 1), ("a", 1), ("C", 3), ("d", 2)] {
            std::fs::write(root.join(name), "x".repeat(size)).unwrap();
        }
        // Its folder is open to the reader, the file itself is not.
        std::fs::write(root.join("closed"), "xx").unwrap();
        let closed = std::os::unix::fs::PermissionsExt::from_mode(0o000);
        std::fs::set_permissions(root.join("closed"), closed).unwrap();
        // What a disk can't read is counted, and the rest stays open.
        std::fs::write(root.join("b unreadable"), "x").unwrap();
        state.update_durable(|d| {
            d.shares.push(serde_json::from_value(json!({"name":"docs","path":root,"source":"pool/docs","readOnly":false,"access":[{"user":"reader","level":"read"}]})).unwrap());
            Ok(())
        }).unwrap();
        let p = place(&state, "reader", &json!({"share":"docs"}), false).unwrap();
        for (sort, down, expected) in [
            ("name", false, "folder a b C d"),
            ("name", true, "folder d C b a"),
            ("size", false, "folder a b d C"),
            ("size", true, "folder C d b a"),
        ] {
            let order = Order::from(&json!({"sort":sort,"down":down,"limit":2})).unwrap();
            let (mut names, mut unread, mut next) = (Vec::new(), 0, None);
            loop {
                let page = list(&p, next.as_deref(), order).unwrap();
                for entry in page["entries"].as_array().unwrap() {
                    names.push(entry["name"].as_str().unwrap().to_owned());
                }
                unread += page["unread"].as_u64().unwrap();
                next = page["next"].as_str().map(str::to_owned);
                if next.is_none() {
                    break;
                }
            }
            assert_eq!(
                (names.join(" ").as_str(), unread),
                (expected, 1),
                "{sort} {down}"
            );
        }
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
    fn pages_hold_every_readable_entry_once_with_folders_ahead() {
        let dir = temp();
        for i in 0..300 {
            std::fs::write(dir.path().join(format!("File {i:03}")), "x").unwrap();
        }
        std::fs::create_dir(dir.path().join("zoo")).unwrap();
        std::os::unix::fs::symlink("zoo", dir.path().join("a link")).unwrap();
        let place = Place {
            share: Visible {
                name: "docs".into(),
                display_name: None,
                path: String::new(),
                source: "tank/docs".into(),
                level: ShareLevel::Read,
                read_only: false,
                history: None,
            },
            root: open_root(dir.path().to_str().unwrap()).unwrap(),
            path: String::new(),
            live: None,
            asked: Default::default(),
        };
        let (mut names, mut pages, mut next) = (Vec::new(), 0, None);
        loop {
            let page = list(&place, next.as_deref(), Order::from(&json!({})).unwrap()).unwrap();
            let entries = page["entries"].as_array().unwrap();
            names.extend({ entries.iter() }.map(|e| e["name"].as_str().unwrap().to_owned()));
            pages += 1;
            next = page["next"].as_str().map(str::to_owned);
            if next.is_none() {
                break;
            }
        }
        let files = (0..300).map(|i| format!("File {i:03}"));
        let expected: Vec<_> = std::iter::once("zoo".to_owned()).chain(files).collect();
        assert_eq!((names, pages), (expected, 3));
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
        let listing = list(&view, None, Order::from(&json!({})).unwrap()).unwrap();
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
