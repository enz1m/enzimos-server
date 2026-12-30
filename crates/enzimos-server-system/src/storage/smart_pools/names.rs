//! What the shared folders are called on the network. A folder has its own
//! name there. If another share has that name, or computers can't open it, the
//! pool's name is added. A folder keeps the name it got, so that computers
//! still find it when the other share is gone.
use super::{Result, unavailable};
use crate::operation::Refusal;
use crate::storage::{mounts, shares, state, state::StateFiles};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Mutex, MutexGuard};

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Owner {
    pool: String,
    folder: String,
}

type Names = BTreeMap<String, Owner>;

static CHANGING: Mutex<()> = Mutex::new(());

/// Nobody else gives out a network name while this is held. Whoever saves a
/// share holds it from the last look at the names until the share is saved.
pub(crate) fn hold() -> Result<MutexGuard<'static, ()>> {
    CHANGING.lock().map_err(unavailable)
}

/// Never starts over when the file can't be read: the names of a pool that is
/// away are recorded nowhere else.
fn read(files: &StateFiles) -> Result<Names> {
    state::read_checked(&files.smart_names()).map_err(|e| {
        tracing::error!(error = %e.1, "network names unreadable");
        Refusal(
            "state-unreadable",
            "The list of network names can't be read, so nothing can be shared. Go back to an earlier version of the system under Updates."
                .into(),
        )
    })
}

fn change<T>(
    files: &StateFiles,
    _held: &MutexGuard<()>,
    change: impl FnOnce(&mut Names) -> T,
) -> Result<T> {
    let before = read(files)?;
    let mut names = before.clone();
    let out = change(&mut names);
    if names != before {
        state::write(&files.smart_names(), &names)?;
    }
    Ok(out)
}

/// Samba has its own meaning for some names, and Windows doesn't open others.
fn unusable(name: &str) -> bool {
    let device = name
        .strip_prefix("com")
        .or_else(|| name.strip_prefix("lpt"))
        .is_some_and(|n| n.len() == 1 && n != "0" && n.bytes().all(|b| b.is_ascii_digit()));
    device
        || shares::reserved_section(name)
        || matches!(name, "con" | "prn" | "aux" | "nul" | "pipe" | "mailslot")
}

pub(super) fn valid(name: &str) -> bool {
    name.starts_with(|c: char| c.is_ascii_lowercase())
        && name.len() <= 80
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
        && !unusable(name)
}

fn choose(
    names: &mut Names,
    used: &BTreeSet<String>,
    pool: &str,
    pool_name: &str,
    folder: &str,
) -> String {
    let owner = Owner {
        pool: pool.into(),
        folder: folder.into(),
    };
    let own =
        |(name, o): (&String, &Owner)| (*o == owner && !used.contains(name)).then(|| name.clone());
    if let Some(name) = names.iter().find_map(own) {
        return name;
    }
    names.retain(|_, o| *o != owner);
    let mut name = folder.to_owned();
    let mut n = 1;
    while !valid(&name) || used.contains(&name) || names.contains_key(&name) {
        name = match n {
            1 => format!("{folder}-{pool_name}"),
            _ => format!("{folder}-{pool_name}-{n}"),
        };
        n += 1;
    }
    names.insert(name.clone(), owner);
    name
}

/// The name to share this folder under.
pub(super) fn claim(pool: &str, pool_name: &str, folder: &str) -> Result<String> {
    let files = StateFiles::system();
    let held = hold()?;
    let used = used_names(&files)?;
    change(&files, &held, |names| {
        choose(names, &used, pool, pool_name, folder)
    })
}

pub(super) fn restore(pool: &str, folder: &str, share: &str) -> Result<()> {
    let files = StateFiles::system();
    let held = hold()?;
    super::require(
        valid(share) && !used_names(&files)?.contains(share),
        "share name unavailable",
    )?;
    change(&files, &held, |names| {
        let owner = Owner {
            pool: pool.into(),
            folder: folder.into(),
        };
        super::require(
            !names.contains_key(share) && !names.values().any(|v| v == &owner),
            "share name in use",
        )?;
        names.insert(share.into(), owner);
        Ok(())
    })?
}

fn used_names(files: &StateFiles) -> Result<BTreeSet<String>> {
    Ok(files
        .durable_checked()?
        .shares
        .into_iter()
        .chain(files.runtime().imports.into_iter().flat_map(|i| i.shares))
        .map(|s| s.name)
        .chain(mounts::names(files).map_err(unavailable)?)
        .map(|name| name.to_ascii_lowercase())
        .collect())
}

/// Lets go of the names of the pool's deleted folders. Their shares must be
/// closed, because another share can have the names right after this. Returns
/// whether there were any.
pub(super) fn release(pool: &str, live: &BTreeSet<String>) -> Result<bool> {
    change(&StateFiles::system(), &hold()?, |names| {
        let before = names.len();
        names.retain(|_, o| o.pool != pool || live.contains(&o.folder));
        names.len() != before
    })
}

/// The names of the pool's folders on the network, by folder name. None when
/// they can't be read: the pool itself is fine then and is shown.
pub(super) fn of_pool(pool: &str) -> BTreeMap<String, String> {
    read(&StateFiles::system())
        .unwrap_or_default()
        .into_iter()
        .filter(|(_, o)| o.pool == pool)
        .map(|(name, o)| (o.folder, name))
        .collect()
}

/// The names that other shares can't have.
pub(crate) fn taken(files: &StateFiles) -> Result<Vec<String>> {
    Ok(read(files)?.into_keys().collect())
}

#[test]
fn a_folder_keeps_its_own_name_and_adds_the_pool_only_when_it_must() {
    let mut names = Names::new();
    let used = BTreeSet::from(["photos".into()]);
    let mut name = |pool: &str, folder: &str| choose(&mut names, &used, pool, pool, folder);
    assert_eq!(name("home", "docs"), "docs");
    assert_eq!(name("work", "docs"), "docs-work");
    assert_eq!(name("home", "photos"), "photos-home");
    assert_eq!(name("home", "con"), "con-home");
    assert_eq!(name("home", "homes"), "homes-home");
    assert_eq!(name("a", "x-b"), "x-b");
    assert_eq!(name("b", "x"), "x");
    assert_eq!(name("home", "docs-work"), "docs-work-home");
    names.remove("docs");
    assert_eq!(
        choose(&mut names, &used, "work", "work", "docs"),
        "docs-work"
    );
    names.insert(
        "a-home".into(),
        Owner {
            pool: "b".into(),
            folder: "a-home".into(),
        },
    );
    let both = BTreeSet::from(["a".into()]);
    assert_eq!(choose(&mut names, &both, "home", "home", "a"), "a-home-2");
    for name in [
        "Docs", "docs.", "docs ", "ipc$", "admin$", "print$", "globál", "global", "printers",
        "lpt1", "",
    ] {
        assert!(!valid(name), "{name}");
    }
    let used = BTreeSet::from(["docs-work".into()]);
    assert_eq!(choose(&mut names, &used, "work", "work", "docs"), "docs");
}
