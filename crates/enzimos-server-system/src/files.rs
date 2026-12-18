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

use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;

use nix::sys::stat::Mode;

use enzimos_server_protocol::{PoolKind, ShareLevel};
use serde_json::{Value, json};

use crate::operation::Refusal;
use crate::storage::shares::GROUP;
use crate::storage::state::StateFiles;
use crate::storage::{POOL_ROOT, param_str};

/// A share as one account sees it.
#[derive(Debug, Clone)]
pub struct Visible {
    pub name: String,
    pub path: String,
    pub source: String,
    pub level: ShareLevel,
    pub read_only: bool,
}

/// The shares `account` may open, with what it may do there.
pub fn shares(state: &StateFiles, account: &str) -> Vec<Visible> {
    let mut configs = state.durable().shares;
    configs.extend(state.runtime().imports.into_iter().flat_map(|i| i.shares));
    configs
        .into_iter()
        .filter_map(|s| {
            let own = s.access.iter().find(|a| a.user == account).map(|a| a.level);
            // Anyone's access covers signed-in people too.
            let level = match (own, s.guest) {
                (Some(ShareLevel::Write), _) | (_, Some(ShareLevel::Write)) => ShareLevel::Write,
                (Some(ShareLevel::Read), _) | (_, Some(ShareLevel::Read)) => ShareLevel::Read,
                (None, None) => return None,
            };
            let level = if s.read_only { ShareLevel::Read } else { level };
            Some(Visible {
                name: s.name,
                path: s.path,
                source: s.source,
                level,
                read_only: s.read_only,
            })
        })
        .collect()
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

/// One request, resolved: the share and the folder or file it names.
struct Place {
    share: Visible,
    root: OwnedFd,
    path: String,
}

/// The snapshot root of a share, if it has snapshots.
fn snapshot_root(state: &StateFiles, share: &Visible, snapshot: &str) -> Result<String, Refusal> {
    valid_name(snapshot)?;
    if snapshot.starts_with('.') {
        return Err(refuse("request-invalid", "not a snapshot"));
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
    let share = shares(state, account)
        .into_iter()
        .find(|s| s.name == name)
        .ok_or_else(|| refuse("not-found", format!("no share {name} you can open")))?;
    let snapshot = params["snapshot"].as_str().filter(|s| !s.is_empty());
    if write && (share.level != ShareLevel::Write || snapshot.is_some()) {
        return Err(refuse(
            "read-only",
            format!("you can only read {}", share.name),
        ));
    }
    let path = components(params["path"].as_str().unwrap_or(""))?.join("/");
    let root = match snapshot {
        Some(snap) => open_root(&snapshot_root(state, &share, snap)?)?,
        None => open_root(&share.path)?,
    };
    Ok(Place { share, root, path })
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

/// `files-shares`, `files-list`, `files-mkdir`, `files-rename`,
/// `files-move`, `files-delete`, `files-restore`, `files-snapshots`,
/// `files-commit` and `files-discard`.
pub fn handle(
    state: &StateFiles,
    account: &str,
    action: &str,
    params: &Value,
) -> Result<Value, Refusal> {
    match action {
        "shares" => Ok(json!(shares(state, account)
            .into_iter()
            .map(|s| json!({ "name": s.name, "level": s.level, "readOnly": s.read_only, "snapshots": snapshot_root(state, &s, "x").is_ok() }))
            .collect::<Vec<_>>())),
        "list" => list(&place(state, account, params, false)?),
        "snapshots" => {
            let p = place(state, account, params, false)?;
            snapshot_root(state, &p.share, "x")?;
            let list = crate::storage::snapshots::list_snapshots(&state.durable(), &p.share.source);
            Ok(json!(list.into_iter().map(|(name, at)| json!({ "name": name, "createdAt": at })).collect::<Vec<_>>()))
        }
        "mkdir" => {
            let p = place(state, account, params, true)?;
            let name = param_str(params, "name")?;
            valid_name(name)?;
            let dir = open_beneath(&p.root, &p.path, libc::O_DIRECTORY | libc::O_RDONLY, 0)?;
            mkdir_at(&dir, name)?;
            let made = open_beneath(&dir, name, libc::O_DIRECTORY | libc::O_RDONLY, 0)?;
            chown_fd(&made, owner(account)?, 0o2770)?;
            Ok(json!({ "made": name }))
        }
        "rename" => {
            let p = place(state, account, params, true)?;
            let (parent, old) = parent_and_name(&p.path)?;
            let new = param_str(params, "name")?;
            valid_name(new)?;
            let dir = open_beneath(&p.root, &parent, libc::O_DIRECTORY | libc::O_RDONLY, 0)?;
            rename(&dir, &old, &dir, new)?;
            Ok(json!({ "renamed": new }))
        }
        "move" => {
            let p = place(state, account, params, true)?;
            let to = components(param_str(params, "to")?)?.join("/");
            let target = open_beneath(&p.root, &to, libc::O_DIRECTORY | libc::O_RDONLY, 0)?;
            let paths = string_list(params, "paths")?;
            for path in &paths {
                let (parent, name) = parent_and_name(path)?;
                // A folder cannot go inside itself.
                if to == *path || to.starts_with(&format!("{path}/")) {
                    return Err(refuse("request-invalid", format!("{name} cannot go inside itself")));
                }
                let dir = open_beneath(&p.root, &parent, libc::O_DIRECTORY | libc::O_RDONLY, 0)?;
                rename(&dir, &name, &target, &name)?;
            }
            Ok(json!({ "moved": paths.len() }))
        }
        "delete" => {
            let p = place(state, account, params, true)?;
            let paths = string_list(params, "paths")?;
            for path in &paths {
                let (parent, name) = parent_and_name(path)?;
                let dir = open_beneath(&p.root, &parent, libc::O_DIRECTORY | libc::O_RDONLY, 0)?;
                remove(&dir, &name)?;
            }
            Ok(json!({ "deleted": paths.len() }))
        }
        "restore" => {
            // Read from the snapshot, write into the live share.
            param_str(params, "snapshot")?;
            let mut live_params = params.clone();
            live_params["snapshot"] = Value::Null;
            let live = place(state, account, &live_params, true)?;
            let from = place(state, account, params, false)?;
            let who = owner(account)?;
            let mut restored = Vec::new();
            for path in string_list(params, "paths")? {
                let (parent, name) = parent_and_name(&path)?;
                let source_dir = open_beneath(&from.root, &parent, libc::O_DIRECTORY | libc::O_RDONLY, 0)?;
                let target_dir = ensure_dirs(&live.root, &parent, who)?;
                let free = free_name(&target_dir, &name)?;
                copy(&source_dir, &name, &target_dir, &free, who)?;
                restored.push(if parent.is_empty() { free } else { format!("{parent}/{free}") });
            }
            Ok(json!({ "restored": restored }))
        }
        "commit" => {
            // An upload is written under a hidden name, then named.
            let p = place(state, account, params, true)?;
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
            let p = place(state, account, params, true)?;
            let temp = param_str(params, "temp")?;
            if !temp.starts_with(UPLOAD_PREFIX) {
                return Err(refuse("request-invalid", "not an upload"));
            }
            valid_name(temp)?;
            let dir = open_beneath(&p.root, &p.path, libc::O_DIRECTORY | libc::O_RDONLY, 0)?;
            remove(&dir, temp)?;
            Ok(Value::Null)
        }
        _ => Err(refuse("request-invalid", format!("unknown file action {action}"))),
    }
}

const UPLOAD_PREFIX: &str = ".enzimos-upload-";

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
            let fd = open_beneath(
                &p.root,
                &p.path,
                libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_NONBLOCK,
                0,
            )?;
            let st = fstat(&fd)?;
            if !is_file(&st) {
                return Err(refuse("request-invalid", "only files can be opened"));
            }
            let name = p.path.rsplit('/').next().unwrap_or_default().to_owned();
            Ok((
                fd,
                json!({ "size": st.st_size, "name": name, "modified": st.st_mtime }),
            ))
        }
        "upload" => {
            let p = place(state, account, params, true)?;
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
            Ok((fd, json!({ "temp": temp })))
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

fn list(p: &Place) -> Result<Value, Refusal> {
    let dir = open_beneath(&p.root, &p.path, libc::O_DIRECTORY | libc::O_RDONLY, 0)?;
    let top = p.path.is_empty();
    let read = std::fs::read_dir(format!("/proc/self/fd/{}", dir.as_raw_fd())).map_err(io)?;
    let mut entries = Vec::new();
    for entry in read.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if hidden(top, name) || name.starts_with(UPLOAD_PREFIX) {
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
        entries.push(
            json!({ "name": name, "kind": kind, "size": st.st_size, "modified": st.st_mtime }),
        );
    }
    entries.sort_by(|a, b| {
        (
            a["kind"] != "folder",
            a["name"].as_str().map(str::to_lowercase),
        )
            .cmp(&(
                b["kind"] != "folder",
                b["name"].as_str().map(str::to_lowercase),
            ))
    });
    Ok(
        json!({ "share": p.share.name, "path": p.path, "writable": p.share.level == ShareLevel::Write, "entries": entries }),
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
    let st = stat_at(dir, name)?;
    if is_dir(&st) {
        let child = open_beneath(
            dir,
            name,
            libc::O_DIRECTORY | libc::O_RDONLY | libc::O_NOFOLLOW,
            0,
        )?;
        let names: Vec<String> = std::fs::read_dir(format!("/proc/self/fd/{}", child.as_raw_fd()))
            .map_err(io)?
            .flatten()
            .filter_map(|e| e.file_name().to_str().map(String::from))
            .collect();
        for inner in names {
            remove(&child, &inner)?;
        }
        unlink_at(dir, name, true)?;
    } else {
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
fn ensure_dirs(root: &OwnedFd, path: &str, who: (u32, u32)) -> Result<OwnedFd, Refusal> {
    let mut dir = open_beneath(root, "", libc::O_DIRECTORY | libc::O_RDONLY, 0)?;
    for part in components(path)? {
        if stat_at(&dir, part).is_err() {
            mkdir_at(&dir, part)?;
            let made = open_beneath(&dir, part, libc::O_DIRECTORY | libc::O_RDONLY, 0)?;
            chown_fd(&made, who, 0o2770)?;
        }
        dir = open_beneath(&dir, part, libc::O_DIRECTORY | libc::O_RDONLY, 0)?;
    }
    Ok(dir)
}

/// Copies a file or folder from a snapshot into the share, owned by `who`.
fn copy(
    from: &OwnedFd,
    name: &str,
    to: &OwnedFd,
    as_name: &str,
    who: (u32, u32),
) -> Result<(), Refusal> {
    let st = stat_at(from, name)?;
    if is_dir(&st) {
        let source = open_beneath(
            from,
            name,
            libc::O_DIRECTORY | libc::O_RDONLY | libc::O_NOFOLLOW,
            0,
        )?;
        mkdir_at(to, as_name)?;
        let target = open_beneath(to, as_name, libc::O_DIRECTORY | libc::O_RDONLY, 0)?;
        chown_fd(&target, who, 0o2770)?;
        let names: Vec<std::ffi::OsString> =
            std::fs::read_dir(format!("/proc/self/fd/{}", source.as_raw_fd()))
                .map_err(io)?
                .flatten()
                .map(|e| e.file_name())
                .collect();
        for inner in names {
            let inner = String::from_utf8_lossy(inner.as_bytes()).into_owned();
            copy(&source, &inner, &target, &inner, who)?;
        }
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
            0o660,
        )?;
        chown_fd(&fd, who, 0o660)?;
        let mut target = std::fs::File::from(fd);
        std::io::copy(&mut source, &mut target).map_err(io)?;
        target.sync_all().map_err(io)?;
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
        remove(&root, "a").unwrap();
        assert!(!dir.path().join("a").exists());
        assert!(outside.path().join("keep").exists());
    }

    #[test]
    fn taken_names_get_a_number() {
        let dir = temp();
        std::fs::write(dir.path().join("report.pdf"), "x").unwrap();
        std::fs::write(dir.path().join("report (2).pdf"), "x").unwrap();
        let root = open_root(dir.path().to_str().unwrap()).unwrap();
        assert_eq!(free_name(&root, "report.pdf").unwrap(), "report (3).pdf");
        assert_eq!(free_name(&root, "new.txt").unwrap(), "new.txt");
        assert_eq!(free_name(&root, ".hidden").unwrap(), ".hidden");
    }
}
