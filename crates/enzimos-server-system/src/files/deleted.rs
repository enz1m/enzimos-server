use super::*;
use std::fs::File;
use std::io::{Read, Write};

pub(crate) const BIN: &str = ".enzimos-restore-deleted";
pub(crate) const MARK: &str = ".enzimos-managed";
const PURGING: &str = "purging";
const ITEM: &str = "item";
const RECORD: &str = "record";
const KEEP: i64 = 30 * 86400;

#[derive(serde::Serialize, serde::Deserialize)]
struct Record {
    uid: String,
    user: u32,
    group: u32,
    source: String,
    path: String,
    at: i64,
    inode: u64,
}

fn directory(parent: &OwnedFd, name: &str) -> Result<OwnedFd, Refusal> {
    restores::open_beneath(parent, name, libc::O_RDONLY | libc::O_DIRECTORY, 0)
}

fn private(fd: &OwnedFd) -> Result<(), Refusal> {
    let st = fstat(fd)?;
    if st.st_uid != 0 || st.st_mode & 0o077 != 0 {
        return Err(swapped());
    }
    Ok(())
}

pub(crate) fn managed(folder: (u64, u64), marker: (u64, u64)) -> bool {
    folder.0 == 0 && folder.1 & 0o077 == 0 && marker.0 == 0 && marker.1 & 0o777 == 0o400
}

pub(crate) fn has_bin(root: &OwnedFd) -> Result<bool, Refusal> {
    let st = match stat_at(root, BIN) {
        Ok(st) if is_dir(&st) => st,
        Ok(_) | Err(Refusal("not-found", _)) => return Ok(false),
        Err(e) => return Err(e),
    };
    if st.st_uid != 0 || st.st_mode & 0o077 != 0 {
        return Ok(false);
    }
    let dir = directory(root, BIN)?;
    match stat_at(&dir, MARK) {
        Ok(marker) => Ok(is_file(&marker)
            && managed(
                (st.st_uid.into(), st.st_mode.into()),
                (marker.st_uid.into(), marker.st_mode.into()),
            )),
        Err(Refusal("not-found", _)) => Ok(false),
        Err(e) => Err(e),
    }
}

pub(crate) fn remove_restored_bin(root: &OwnedFd) -> Result<(), Refusal> {
    let st = fstat(root)?;
    if !has_bin(root)? {
        return Ok(());
    }
    clear_item(root, c".enzimos-restore-deleted")?;
    // Removing the bin changes the restored folder's modification time.
    rustix::fs::futimens(
        root,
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
    .map_err(|e| io(e.into()))
}

fn repository(root: &OwnedFd, create: bool) -> Result<OwnedFd, Refusal> {
    if create {
        match New::folder(root, BIN, 0o700) {
            Ok(_) | Err(Refusal("exists", _)) => (),
            Err(e) => return Err(e),
        }
    }
    let dir = directory(root, BIN)?;
    private(&dir)?;
    if create && matches!(stat_at(&dir, MARK), Err(Refusal("not-found", _))) {
        // A restart may have interrupted initialization. Never adopt existing contents.
        empty(&dir)?;
        File::from(New::file(&dir, MARK, 0o400)?.0)
            .sync_all()
            .map_err(io)?;
        rustix::fs::fsync(&dir).map_err(|e| io(e.into()))?;
    }
    let st = stat_at(&dir, MARK)?;
    if !is_file(&st) || st.st_uid != 0 || st.st_mode & 0o777 != 0o400 {
        return Err(swapped());
    }
    Ok(dir)
}

fn entries(bin: &OwnedFd) -> Result<Vec<String>, Refusal> {
    let mut keys = Vec::new();
    for entry in rustix::fs::Dir::read_from(bin).map_err(|e| io(e.into()))? {
        let entry = entry.map_err(|e| io(e.into()))?;
        if let Ok(name) = entry.file_name().to_str()
            && crate::operation::valid_id(name)
        {
            keys.push(name.to_owned());
        }
    }
    Ok(keys)
}

struct Slot {
    dir: OwnedFd,
    work: OwnedFd,
    record: Record,
    purging: bool,
}

fn lookup(bin: &OwnedFd, key: &str, source: &str) -> Result<Slot, Refusal> {
    if !crate::operation::valid_id(key) {
        return Err(swapped());
    }
    let dir = directory(bin, key)?;
    private(&dir)?;
    let purging = match stat_at(&dir, PURGING) {
        Ok(_) => true,
        Err(Refusal("not-found", _)) => false,
        Err(e) => return Err(e),
    };
    let fd = restores::open_beneath(
        &dir,
        if purging { PURGING } else { RECORD },
        libc::O_RDONLY | libc::O_NONBLOCK,
        0,
    )?;
    private(&fd)?;
    if !is_file(&fstat(&fd)?) {
        return Err(swapped());
    }
    let record: Record =
        serde_json::from_reader(File::from(fd).take(65536)).map_err(|_| swapped())?;
    let work = directory(&dir, WORK)?;
    let st = stat_at(&work, ITEM)?;
    if record.source != source
        || record.inode != st.st_ino
        || !(is_file(&st) || is_dir(&st))
        || record.at <= 0
        || record.user == 0
        || fstat(&work)?.st_uid != record.user
    {
        return Err(swapped());
    }
    parent_and_name(&record.path)?;
    Ok(Slot {
        dir,
        work,
        record,
        purging,
    })
}

fn retire(bin: &OwnedFd, key: &str, dir: &OwnedFd) {
    // Never discard the recovery record while a payload remains.
    if unlink_at(dir, WORK, true).is_ok() {
        let _ = unlink_at(dir, RECORD, false);
        let _ = unlink_at(dir, PURGING, false);
        let _ = unlink_at(bin, key, true);
    }
}

fn save(
    bin: &OwnedFd,
    p: &Place,
    who: (u32, u32),
    uid: &str,
    path: String,
    stamp: &str,
) -> Result<String, Refusal> {
    let (parent, name) = parent_and_name(&path)?;
    let (from, st) = run_as(who, false, p, || {
        let from = directory(&p.root, &parent)?;
        let st = readable(&from, &name)?.ok_or_else(swapped)?;
        if !is_dir(&st) && !is_file(&st) {
            return Err(swapped());
        }
        Ok((from, st))
    })?;
    let mut nonce = [0; 16];
    getrandom(&mut nonce)?;
    let key = data_encoding::HEXLOWER.encode(&nonce);
    let slot = New::folder(bin, &key, 0o700)?;
    let result = (|| {
        // Only the service can reach the slot. The rename itself uses the caller's rights.
        let work = New::folder(&slot, WORK, 0o700)?;
        chown_fd(&work, who, 0o700)?;
        let record = Record {
            uid: uid.to_owned(),
            user: who.0,
            group: who.1,
            source: p.share.source.clone(),
            path,
            at: crate::storage::now(),
            inode: st.st_ino,
        };
        let mut file = File::from(New::file(&slot, RECORD, 0o600)?.0);
        file.write_all(&serde_json::to_vec(&record).map_err(|_| swapped())?)
            .map_err(io)?;
        file.sync_all().map_err(io)?;
        run_as(who, false, p, || {
            if version(&from, &name)? != stamp {
                return Err(swapped());
            }
            rename(&from, &name, &work, ITEM)?;
            if id(&stat_at(&work, ITEM)?) != id(&st) {
                rename(&work, ITEM, &from, &name)?;
                return Err(swapped());
            }
            Ok(())
        })
    })();
    result.inspect_err(|_| retire(bin, &key, &slot))?;
    Ok(key)
}

fn purge(slot: &Slot) -> Result<(), Refusal> {
    if !slot.purging {
        rename(&slot.dir, RECORD, &slot.dir, PURGING)?;
    }
    rustix::fs::fsync(&slot.dir).map_err(|e| io(e.into()))?;
    clear_item(&slot.work, c"item")
}

// Open directories only. Unlink other entries by name, including links and
// names that cannot be represented in the dashboard.
fn clear_item(parent: &OwnedFd, name: &std::ffi::CStr) -> Result<(), Refusal> {
    use nix::fcntl::{OFlag, OpenHow, ResolveFlag, openat2};
    use nix::unistd::{UnlinkatFlags, unlinkat};
    let how = OpenHow::new()
        .flags(OFlag::O_RDONLY | OFlag::O_DIRECTORY | OFlag::O_CLOEXEC | OFlag::O_NOFOLLOW)
        .resolve(
            ResolveFlag::RESOLVE_BENEATH
                | ResolveFlag::RESOLVE_NO_XDEV
                | ResolveFlag::RESOLVE_NO_SYMLINKS,
        );
    let child = match openat2(parent, name, how) {
        Ok(fd) => fd,
        Err(nix::errno::Errno::ENOTDIR | nix::errno::Errno::ELOOP) => {
            return unlinkat(parent, name, UnlinkatFlags::NoRemoveDir).map_err(errno);
        }
        Err(e) => return Err(errno(e)),
    };
    for entry in rustix::fs::Dir::read_from(&child).map_err(|e| io(e.into()))? {
        let entry = entry.map_err(|e| io(e.into()))?;
        if !matches!(entry.file_name().to_bytes(), b"." | b"..") {
            clear_item(&child, entry.file_name())?;
        }
    }
    unlinkat(parent, name, UnlinkatFlags::RemoveDir).map_err(errno)
}

pub(super) fn version(dir: &OwnedFd, name: &str) -> Result<String, Refusal> {
    let st = stat_at(dir, name)?;
    if !is_file(&st) && !is_dir(&st) {
        return Err(swapped());
    }
    Ok(format!(
        "{}:{}:{}:{}",
        st.st_dev, st.st_ino, st.st_ctime, st.st_ctime_nsec
    ))
}

pub(super) fn handle(
    state: &StateFiles,
    account: &str,
    action: &str,
    params: &Value,
) -> Result<Value, Refusal> {
    let _editing = Editing::begin(params)?;
    let p = place(state, account, params, true)?;
    let who = owner(account)?;
    let uid = param_str(params, "uid")?;
    if uid.is_empty() || who.0 == 0 || p.share.read_only {
        return Err(swapped());
    }
    if action == "purge" && params["permanent"] != true {
        return Err(refuse(
            "request-invalid",
            "Permanent deletion requires confirmation",
        ));
    }
    let mut pending = Vec::new();
    if action == "delete" {
        for path in string_list(params, "paths")? {
            let (parent, name) = parent_and_name(&path)?;
            let stamp = run_as(who, false, &p, || {
                version(&directory(&p.root, &parent)?, &name)
            })?;
            pending.push((path, stamp));
        }
    }
    let partial = |ids: &[String], code: &str| {
        let remaining: Vec<_> = pending
            .iter()
            .skip(ids.len())
            .filter(|(path, stamp)| {
                let Ok((parent, name)) = parent_and_name(path) else {
                    return false;
                };
                run_as(who, false, &p, || {
                    version(&directory(&p.root, &parent)?, &name)
                })
                .is_ok_and(|v| v == *stamp)
            })
            .collect();
        json!({"ids":ids,"deleted":ids.len(),"remaining":remaining,"error":code})
    };
    // CIFS and SMB mounts can synthesize ownership and ignore private modes.
    if matches!(
        rustix::fs::fstatfs(&p.root)
            .map_err(|e| io(e.into()))?
            .f_type as u32,
        0xff534d42 | 0xfe534d42 | 0x517b
    ) {
        return match action {
            "delete" => Ok(partial(&[], "trash-unavailable")),
            "deleted" => Ok(json!([])),
            _ => Err(swapped()),
        };
    }
    let bin = match repository(&p.root, action == "delete") {
        Err(Refusal("not-found", _)) if action == "deleted" => return Ok(json!([])),
        Err(Refusal("folder-full", _)) if action == "delete" => {
            return Ok(partial(&[], "folder-full"));
        }
        result => result?,
    };
    let lock = File::from(bin.try_clone().map_err(io)?);
    lock.lock().map_err(io)?;
    if !may_change(state, account, params, &p) {
        return Err(refuse("read-only", "Access changed"));
    }
    let mine = |key: &str| {
        let slot = lookup(&bin, key, &p.share.source)?;
        if slot.record.uid != uid || slot.record.user != who.0 {
            return Err(refuse("not-found", "Unknown item"));
        }
        Ok(slot)
    };
    if action == "deleted" {
        let mut items = Vec::new();
        for key in entries(&bin)? {
            if let Ok(slot) = mine(&key)
                && !slot.purging
            {
                items.push(json!({"id":key,"path":slot.record.path,"deletedAt":slot.record.at}));
            }
        }
        return Ok(json!(items));
    }
    if action == "delete" {
        let mut ids = Vec::new();
        for (path, stamp) in &pending {
            if !may_change(state, account, params, &p) {
                return Ok(partial(&ids, "read-only"));
            }
            match save(&bin, &p, who, uid, path.clone(), stamp) {
                Ok(key) => ids.push(key),
                Err(e) => return Ok(partial(&ids, e.0)),
            }
        }
        return Ok(json!({"deleted":ids.len(),"ids":ids}));
    }
    let mut renamed = Vec::new();
    for key in string_list(params, "ids")? {
        if !may_change(state, account, params, &p) {
            return Err(swapped());
        }
        let slot = mine(&key)?;
        if action == "purge" {
            purge(&slot)?;
        } else if action == "undelete" && !slot.purging {
            let (parent, name) = parent_and_name(&slot.record.path)?;
            let back = run_as(who, false, &p, || {
                let dest = directory(&p.root, &parent)?;
                rename_free(&slot.work, ITEM, &dest, &name)
            })?;
            if back != name {
                renamed.push(back);
            }
        } else {
            return Err(swapped());
        }
        retire(&bin, &key, &slot.dir);
    }
    Ok(json!({ "renamed": renamed }))
}

fn expire(path: &str, source: &str, now: i64) -> Result<(), Refusal> {
    let root = crate::safe_fs::open_dir(std::path::Path::new(path)).map_err(io)?;
    let bin = repository(&root, false)?;
    let lock = File::from(bin.try_clone().map_err(io)?);
    if lock.try_lock().is_err() {
        return Ok(());
    }
    for key in entries(&bin)? {
        let Ok(slot) = lookup(&bin, &key, source) else {
            continue;
        };
        if !slot.purging && now.saturating_sub(slot.record.at) <= KEEP {
            continue;
        }
        if purge(&slot).is_ok() {
            retire(&bin, &key, &slot.dir);
        } else {
            tracing::warn!("Could not expire deleted item");
        }
    }
    Ok(())
}

pub(crate) fn sweep(state: &StateFiles, now: i64) {
    if let Ok(shares) = crate::storage::shares::eligible_shares(state) {
        for s in shares.into_iter().filter(|s| !s.read_only) {
            let _ = expire(&s.path, &s.source, now);
        }
    }
    if let Ok(folders) = readiness::writable_folders() {
        for (path, source) in folders {
            let _ = expire(&path, &source, now);
        }
    }
}
