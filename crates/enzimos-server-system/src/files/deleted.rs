use super::*;
use std::fs::File;
use std::io::{Read, Write};

mod network;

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

/// Whether the calling thread could open what was deleted from `parent` if it
/// were still there. Folders that are gone no longer restrict it.
fn could_open(p: &Place, parent: &str, item: &OwnedFd) -> Result<bool, Refusal> {
    use nix::unistd::AccessFlags;
    let mut dir = directory(&p.root, "")?;
    for part in components(parent)? {
        dir = match directory(&dir, part) {
            Ok(next) => next,
            Err(Refusal("not-found", _)) => break,
            Err(_) => return Ok(false),
        };
    }
    let mut needed = AccessFlags::R_OK;
    if is_dir(&fstat(item)?) {
        needed |= AccessFlags::X_OK;
    }
    Ok(may_access(item, needed))
}

fn may_access(fd: &OwnedFd, needed: nix::unistd::AccessFlags) -> bool {
    nix::unistd::faccessat(fd, "", needed, nix::fcntl::AtFlags::AT_EMPTY_PATH).is_ok()
}

/// Others who may write to the parent can put another folder under the name of
/// a new one before it is opened. Only a new one may change its owner.
fn just_made(dir: &OwnedFd, maker: u32) -> Result<(), Refusal> {
    if fstat(dir)?.st_uid != maker || empty(dir).is_err() {
        return Err(refuse("file-changed", "The folder changed. Try again."));
    }
    Ok(())
}

/// Something in the bin that another person deleted.
struct Theirs<'a> {
    from: &'a OwnedFd,
    name: &'a str,
    path: &'a str,
    person: u32,
}

impl Theirs<'_> {
    fn check(&self, p: &Place, who: (u32, u32)) -> Result<(), Refusal> {
        let (parent, _) = parent_and_name(self.path)?;
        let item = restores::open_beneath(self.from, self.name, libc::O_PATH, 0)?;
        match run_as(who, false, p, || could_open(p, &parent, &item))? {
            true => Ok(()),
            false => Err(refuse("not-found", "Unknown item")),
        }
    }

    /// The caller needs access to the folder. Only the move itself is
    /// privileged, because the bin belongs to the other person.
    fn restore(&self, p: &Place, who: (u32, u32)) -> Result<String, Refusal> {
        use nix::unistd::AccessFlags;
        let (parent, name) = parent_and_name(self.path)?;
        as_restorer(who, p, || {
            let mut dir = directory(&p.root, "")?;
            for part in components(&parent)? {
                dir = match directory(&dir, part) {
                    Err(Refusal("not-found", _)) => {
                        mkdir_at(&dir, part)?;
                        let made = directory(&dir, part)?;
                        just_made(&made, who.0)?;
                        privileged(|| chown_fd(&made, (self.person, who.1), 0o2770))?;
                        made
                    }
                    found => found?,
                };
            }
            if !may_access(&dir, AccessFlags::W_OK | AccessFlags::X_OK) {
                return Err(refuse("read-only", "no write access to the folder"));
            }
            privileged(|| rename_free(self.from, self.name, &dir, &name))
        })
    }
}

/// Someone who may change the files in a folder.
struct Editor<'a> {
    account: &'a str,
    uid: &'a str,
    who: (u32, u32),
    /// It comes from the API, which sets it for administrators only. They
    /// still need edit access to the folder, like for its other files.
    everyone: bool,
}

impl<'a> Editor<'a> {
    fn of(account: &'a str, params: &'a Value, p: &Place) -> Result<Self, Refusal> {
        let who = owner(account)?;
        let uid = param_str(params, "uid")?;
        if uid.is_empty() || who.0 == 0 || p.share.read_only {
            return Err(swapped());
        }
        Ok(Self {
            account,
            uid,
            who,
            everyone: params["everyone"] == true,
        })
    }

    /// The item, and whether this person deleted it.
    fn find(&self, p: &Place, bin: Option<&OwnedFd>, key: &str) -> Result<(Slot, bool), Refusal> {
        let slot = lookup(bin.ok_or_else(swapped)?, key, &p.share.source)?;
        let mine = slot.record.uid == self.uid && slot.record.user == self.who.0;
        if !mine {
            if !self.everyone {
                return Err(refuse("not-found", "Unknown item"));
            }
            theirs(&slot).check(p, self.who)?;
        }
        Ok((slot, mine))
    }

    fn find_network(&self, p: &Place, id: &str) -> Result<network::Item, Refusal> {
        if !self.everyone {
            return Err(refuse("not-found", "Unknown item"));
        }
        let item = network::find(&p.root, self.account, id)?;
        theirs_network(&item).check(p, self.who)?;
        Ok(item)
    }
}

/// CIFS and SMB mounts can synthesize ownership and ignore private modes.
fn can_keep(root: &OwnedFd) -> Result<bool, Refusal> {
    let kind = rustix::fs::fstatfs(root).map_err(|e| io(e.into()))?.f_type;
    Ok(!matches!(kind as u32, 0xff534d42 | 0xfe534d42 | 0x517b))
}

/// This changes nothing and can take long, so nobody waits for it: what others
/// restore or delete meanwhile is left out.
pub(super) fn list(
    state: &StateFiles,
    account: &str,
    params: &Value,
    p: &Place,
) -> Result<Value, Refusal> {
    let editor = Editor::of(account, params, p)?;
    if !can_keep(&p.root)? {
        return Ok(json!({"items":[],"everyone":editor.everyone}));
    }
    let bin = match repository(&p.root, false) {
        Err(Refusal("not-found", _)) => None,
        result => Some(result?),
    };
    let mut items = Vec::new();
    let mut withheld = false;
    for key in bin.as_ref().map(entries).transpose()?.unwrap_or_default() {
        p.asked.step();
        let Ok((slot, mine)) = editor.find(p, bin.as_ref(), &key) else {
            withheld = true;
            continue;
        };
        if !slot.purging {
            let record = slot.record;
            let mut item = json!({"id":key,"path":record.path,"deletedAt":record.at});
            if !mine {
                item["uid"] = json!(record.uid);
            }
            items.push(item);
        }
    }
    let mut more = false;
    if editor.everyone {
        let (ids, rest) = network::list(&p.root, account, || p.asked.step())?;
        more = rest;
        for id in ids {
            p.asked.step();
            let item = editor.find_network(p, &id);
            withheld |= item.is_err();
            if let Ok(item) = item {
                items.push(json!({"id":id,"path":item.path,"deletedAt":item.at,"network":true,"deletedBy":item.person}));
            }
        }
    }
    if !may_change(state, account, params, p) {
        return Err(refuse("read-only", "Access changed"));
    }
    let mut answer = json!({"items":items,"everyone":editor.everyone && !withheld,"more":more});
    if let Some(share) = crate::storage::shares::eligible_shares(state)
        .unwrap_or_default()
        .iter()
        .find(|s| s.name == p.share.name && s.source == p.share.source)
    {
        answer["networkDays"] = json!(share.recycle_days);
    }
    Ok(answer)
}

pub(super) fn handle(
    state: &StateFiles,
    account: &str,
    action: &str,
    params: &Value,
) -> Result<Value, Refusal> {
    let _editing = Editing::begin(params)?;
    let p = place(state, account, params, true)?;
    let editor = Editor::of(account, params, &p)?;
    let (who, uid) = (editor.who, editor.uid);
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
    if !can_keep(&p.root)? {
        return match action {
            "delete" => Ok(partial(&[], "trash-unavailable")),
            _ => Err(swapped()),
        };
    }
    let bin = match repository(&p.root, action == "delete") {
        Err(Refusal("not-found", _)) if action != "delete" => None,
        Err(Refusal("folder-full", _)) if action == "delete" => {
            return Ok(partial(&[], "folder-full"));
        }
        result => Some(result?),
    };
    let _lock = match &bin {
        Some(bin) => {
            let lock = File::from(bin.try_clone().map_err(io)?);
            lock.lock().map_err(io)?;
            Some(lock)
        }
        None => None,
    };
    if !may_change(state, account, params, &p) {
        return Err(refuse("read-only", "Access changed"));
    }
    if action == "delete" {
        let bin = bin.as_ref().ok_or_else(swapped)?;
        let mut ids = Vec::new();
        for (path, stamp) in &pending {
            if !may_change(state, account, params, &p) {
                return Ok(partial(&ids, "read-only"));
            }
            match save(bin, &p, who, uid, path.clone(), stamp) {
                Ok(key) => ids.push(key),
                Err(e) => return Ok(partial(&ids, e.0)),
            }
        }
        return Ok(json!({"deleted":ids.len(),"ids":ids}));
    }
    let ids = string_list(params, "ids")?;
    if action == "purge" && params["others"] != true {
        for id in &ids {
            if network::is_id(id) || !editor.find(&p, bin.as_ref(), id)?.1 {
                return Err(refuse(
                    "request-invalid",
                    "Someone else deleted this. Deleting it for good requires confirmation",
                ));
            }
        }
    }
    let mut renamed = Vec::new();
    let mut restored = |path: &str, name: String| {
        if parent_and_name(path).is_ok_and(|(_, old)| old != name) {
            renamed.push(name);
        }
    };
    for key in ids {
        if !may_change(state, account, params, &p) {
            return Err(swapped());
        }
        if network::is_id(&key) {
            let item = editor.find_network(&p, &key)?;
            if action == "purge" {
                let name = std::ffi::CString::new(item.name.as_str()).map_err(|_| swapped())?;
                clear_item(&item.from, &name)?;
            } else {
                restored(&item.path, theirs_network(&item).restore(&p, who)?);
            }
            network::tidy(&item);
            continue;
        }
        let (slot, mine) = editor.find(&p, bin.as_ref(), &key)?;
        if action == "purge" {
            purge(&slot)?;
        } else if action == "undelete" && !slot.purging {
            let back = if mine {
                let (parent, name) = parent_and_name(&slot.record.path)?;
                run_as(who, false, &p, || {
                    let dest = directory(&p.root, &parent)?;
                    rename_free(&slot.work, ITEM, &dest, &name)
                })?
            } else {
                theirs(&slot).restore(&p, who)?
            };
            restored(&slot.record.path, back);
        } else {
            return Err(swapped());
        }
        if let Some(bin) = &bin {
            retire(bin, &key, &slot.dir);
        }
    }
    Ok(json!({ "renamed": renamed }))
}

fn theirs(slot: &Slot) -> Theirs<'_> {
    Theirs {
        from: &slot.work,
        name: ITEM,
        path: &slot.record.path,
        person: slot.record.user,
    }
}

fn theirs_network(item: &network::Item) -> Theirs<'_> {
    Theirs {
        from: &item.from,
        name: &item.name,
        path: &item.path,
        person: item.keeper,
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_empty_folder_of_the_maker_counts_as_new() {
        let temp = tempfile::tempdir().unwrap();
        let dir = open_root(temp.path().to_str().unwrap()).unwrap();
        let me = nix::unistd::geteuid().as_raw();
        assert!(just_made(&dir, me).is_ok());
        assert!(just_made(&dir, me + 1).is_err());
        std::fs::write(temp.path().join("file"), "x").unwrap();
        assert!(just_made(&dir, me).is_err());
    }
}
