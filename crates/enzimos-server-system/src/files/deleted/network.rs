use super::*;

/// Starts the IDs of files that Samba keeps under `.recycle/PERSON`.
const PREFIX: &str = "network:";
const VISITED: usize = 20_000;
const SHOWN: usize = 1_000;

pub(super) struct Item {
    pub path: String,
    pub at: i64,
    /// Empty if the folder doesn't belong to the account it is named after.
    pub person: String,
    pub keeper: u32,
    pub from: OwnedFd,
    pub name: String,
    bin: OwnedFd,
}

pub(super) fn is_id(id: &str) -> bool {
    id.starts_with(PREFIX)
}

fn recycle(root: &OwnedFd) -> Result<Option<OwnedFd>, Refusal> {
    let root = root.try_clone().map_err(io)?;
    Ok(crate::storage::shares::recycle_root(&root.into(), None).ok())
}

/// Samba creates its folders without group access. A folder with group access
/// was moved here whole.
fn whole(st: &libc::stat) -> bool {
    is_file(st) || is_dir(st) && st.st_mode & 0o070 != 0
}

/// Reads the usable names in `dir`, and counts every entry against `left`.
/// The answer is false if there was more.
fn names(
    dir: &OwnedFd,
    left: &mut usize,
    step: impl Fn(),
    mut found: impl FnMut(&str, &libc::stat),
) -> Result<bool, Refusal> {
    for entry in rustix::fs::Dir::read_from(dir).map_err(|e| io(e.into()))? {
        let entry = entry.map_err(|e| io(e.into()))?;
        step();
        if matches!(entry.file_name().to_bytes(), b"." | b"..") {
            continue;
        }
        if *left == 0 {
            return Ok(false);
        }
        *left -= 1;
        if let Ok(name) = entry.file_name().to_str()
            && valid_name(name).is_ok()
            && let Ok(st) = stat_at(dir, name)
        {
            found(name, &st);
        }
    }
    Ok(true)
}

/// The IDs of what others deleted over the network, newest first, and whether
/// there is more. Calls `step` whenever the disk has answered.
pub(super) fn list(
    root: &OwnedFd,
    account: &str,
    step: impl Fn(),
) -> Result<(Vec<String>, bool), Refusal> {
    let Some(recycle) = recycle(root)? else {
        return Ok((Vec::new(), false));
    };
    let mut left = VISITED;
    let mut found = Vec::new();
    let mut folders = Vec::new();
    let mut complete = names(&recycle, &mut left, &step, |person, st| {
        if person != account && is_dir(st) && !whole(st) {
            folders.push(person.to_owned());
        }
    })?;
    while let Some(folder) = folders.pop() {
        let Ok(dir) = directory(&recycle, &folder) else {
            continue;
        };
        let read = names(&dir, &mut left, &step, |name, st| {
            let path = below(&folder, name);
            if whole(st) {
                let id = format!(
                    "{PREFIX}{}:{}:{}:{path}",
                    st.st_ino, st.st_ctime, st.st_ctime_nsec
                );
                found.push(((st.st_ctime, st.st_ctime_nsec), id));
            } else if is_dir(st) {
                folders.push(path);
            }
        });
        complete &= matches!(read, Ok(true));
        if left == 0 {
            complete &= folders.is_empty();
            break;
        }
    }
    found.sort_by(|a, b| b.cmp(a));
    complete &= found.len() <= SHOWN;
    found.truncate(SHOWN);
    Ok((found.into_iter().map(|(_, id)| id).collect(), !complete))
}

pub(super) fn find(root: &OwnedFd, account: &str, id: &str) -> Result<Item, Refusal> {
    let mut parts = id.strip_prefix(PREFIX).ok_or_else(swapped)?.splitn(4, ':');
    let mut number = || {
        parts
            .next()
            .and_then(|n| n.parse::<i64>().ok())
            .ok_or_else(swapped)
    };
    let expected = (number()?, number()?, number()?);
    let (person, path) = parts
        .next()
        .and_then(|p| p.split_once('/'))
        .ok_or_else(swapped)?;
    valid_name(person)?;
    if person == account {
        return Err(swapped());
    }
    let recycle = recycle(root)?.ok_or_else(swapped)?;
    let bin = directory(&recycle, person)?;
    let (parent, name) = parent_and_name(path)?;
    let from = directory(&bin, &parent)?;
    let st = stat_at(&from, &name)?;
    if !whole(&st) || (st.st_ino as i64, st.st_ctime, st.st_ctime_nsec) != expected {
        return Err(swapped());
    }
    let keeper = fstat(&bin)?.st_uid;
    let known = nix::unistd::User::from_name(person)
        .ok()
        .flatten()
        .is_some_and(|user| user.uid.as_raw() == keeper);
    Ok(Item {
        path: below(&parent, &name),
        at: st.st_ctime,
        person: if known {
            person.to_owned()
        } else {
            String::new()
        },
        keeper,
        from,
        name,
        bin,
    })
}

/// Removes the folders that Samba made for the item and that are now empty.
pub(super) fn tidy(item: &Item) {
    let mut path = item.path.as_str();
    while let Some((folder, _)) = path.rsplit_once('/') {
        let (parent, name) = folder.rsplit_once('/').unwrap_or(("", folder));
        if !directory(&item.bin, parent).is_ok_and(|dir| unlink_at(&dir, name, true).is_ok()) {
            return;
        }
        path = folder;
    }
}
