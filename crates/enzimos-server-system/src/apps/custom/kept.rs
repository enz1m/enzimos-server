//! Data that stayed on the server when its custom app was removed. A new app
//! takes over the id of the data, so data sets and backups keep their names.
use super::status::refusal;
use super::storage::{self, Held, Storage};
use super::{Record, Result, State, Work, custom, lock};
use crate::storage::{
    POOL_ROOT,
    smart_pools::workloads::{destroyed_home, is_alias},
    state::{ManagedPool, StateFiles},
    valid_name,
};
use enzimos_server_apps::custom::Stack;
use enzimos_server_protocol::PoolKind;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::os::unix::fs::MetadataExt;
use std::path::Path;

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Kept {
    /// Empty for data without a record, from before removals were noted.
    name: String,
    removed: Option<i64>,
    pub(super) pool: String,
    pub storage_id: String,
    storage: Storage,
    pub(super) data_gib: u32,
    pub snapshots: BTreeSet<String>,
    /// The place each folder had in the app.
    folders: BTreeMap<String, String>,
    pub users: BTreeMap<String, u32>,
}
impl Kept {
    pub(super) fn of(r: &Record) -> Self {
        Self {
            name: r.plan.stack.name.clone(),
            removed: Some(crate::storage::now()),
            pool: r.plan.stack.pool.clone(),
            storage_id: r.storage_id.clone(),
            storage: Storage {
                paths: BTreeMap::new(),
                identities: BTreeMap::new(),
                ..r.plan.storage.clone()
            },
            data_gib: r.plan.stack.data_gib,
            snapshots: Held::of(r).own,
            folders: folders(&r.plan.stack),
            users: r.plan.users.clone(),
        }
    }
    /// Data that came back from a backup, before its app is set up on it.
    pub(super) fn returned(id: &str, stack: &Stack, users: BTreeMap<String, u32>) -> Result<Self> {
        Ok(Self {
            name: stack.name.clone(),
            data_gib: stack.data_gib,
            folders: folders(stack),
            users,
            ..Self::found(&stack.pool, id)?
        })
    }
    /// Data that came back from a backup made after its app was removed.
    pub(super) fn returned_alone(
        id: &str,
        pool: &str,
        saved: Self,
        users: BTreeMap<String, u32>,
    ) -> Result<Self> {
        Ok(Self {
            name: saved.name,
            removed: saved.removed,
            data_gib: saved.data_gib,
            folders: saved.folders,
            users,
            ..Self::found(pool, id)?
        })
    }
    pub(super) fn held(&self) -> Held<'_> {
        Held {
            pool: &self.pool,
            data: &self.storage,
            id: &self.storage_id,
            own: self.snapshots.clone(),
        }
    }
    /// Whether the data is gone, and not only out of reach. A restore that
    /// failed early leaves an empty place.
    pub(super) fn lost(&self) -> bool {
        destroyed_home(&self.pool)
            || self.held().verify().is_ok() && self.is_empty()
            || storage::gone(&self.held()).unwrap_or_else(|e| {
                e == refusal::POOL_CHANGED || e == refusal::POOL_UNKNOWN && !is_alias(&self.pool)
            })
    }
    /// Data without a record, described by what is on the pool.
    fn found(pool: &str, id: &str) -> Result<Self> {
        let dataset = format!("{pool}/app-{id}");
        let storage = Storage {
            pool_uuid: storage::pool_id(pool)?,
            root: format!("{POOL_ROOT}/{dataset}"),
            dataset,
            paths: BTreeMap::new(),
            identities: BTreeMap::new(),
        };
        Ok(Self {
            name: String::new(),
            removed: None,
            pool: pool.into(),
            storage_id: storage::identity(pool, &storage)?,
            storage,
            data_gib: 0,
            snapshots: BTreeSet::new(),
            folders: BTreeMap::new(),
            users: BTreeMap::new(),
        })
    }
    pub(super) fn is_empty(&self) -> bool {
        std::fs::read_dir(&self.storage.root).is_ok_and(|mut rows| rows.next().is_none())
    }
    fn folder_names(&self) -> Result<Vec<String>> {
        let unreadable = |_| "App data root unreadable";
        let mut names = vec![];
        for entry in std::fs::read_dir(&self.storage.root).map_err(unreadable)? {
            let entry = entry.map_err(unreadable)?;
            if entry.file_type().map_err(unreadable)?.is_dir()
                && let Ok(name) = entry.file_name().into_string()
                && !name.starts_with('.')
            {
                names.push(name);
            }
        }
        names.sort();
        Ok(names)
    }
}

fn folders(stack: &Stack) -> BTreeMap<String, String> {
    let mounts = stack.services.values().flat_map(|s| &s.mounts);
    mounts
        .filter(|m| m.kind == custom::Kind::Data)
        .map(|m| (m.source.clone(), m.target.clone()))
        .collect()
}

/// When something last changed in the folders, looking one level deep.
fn changed(root: &str) -> Option<i64> {
    let inside = |path: &Path| {
        let rows = std::fs::read_dir(path).into_iter().flatten().flatten();
        rows.map(|row| row.path()).collect::<Vec<_>>()
    };
    inside(Path::new(root))
        .into_iter()
        .flat_map(|folder| inside(&folder).into_iter().chain([folder]))
        .filter_map(|path| Some(std::fs::symlink_metadata(path).ok()?.mtime()))
        .max()
}

pub(crate) fn is_id(id: &str) -> bool {
    id.len() == 21 && id.starts_with('c') && id[1..].bytes().all(|b| b.is_ascii_hexdigit())
}

fn leftover<'a>(pool: &str, datasets: &'a [String], db: &State) -> Vec<&'a str> {
    datasets
        .iter()
        .filter_map(|d| d.strip_prefix(pool)?.strip_prefix("/app-"))
        .filter(|id| is_id(id) && !db.apps.contains_key(*id))
        .collect()
}

pub(crate) fn datasets(pool: &ManagedPool) -> Vec<String> {
    if pool.kind == PoolKind::Array || !valid_name(&pool.name) {
        return Vec::new();
    }
    if !is_alias(&pool.name) {
        return pool.datasets.clone();
    }
    std::fs::read_dir(Path::new(POOL_ROOT).join(&pool.name))
        .into_iter()
        .flatten()
        .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
        .map(|name| format!("{}/{name}", pool.name))
        .collect()
}

fn all(db: &State) -> Result<Vec<(String, String)>> {
    let durable = StateFiles::system()
        .workloads_checked()
        .map_err(|_| "Storage unavailable")?;
    let mut found = vec![];
    for pool in &durable.pools {
        let home = Path::new(POOL_ROOT).join(&pool.name);
        let datasets = datasets(pool);
        for id in leftover(&pool.name, &datasets, db) {
            if home.join(format!("app-{id}")).is_dir() {
                found.push((id.to_owned(), pool.name.clone()));
            }
        }
    }
    Ok(found)
}
fn ids(found: Vec<(String, String)>) -> BTreeSet<String> {
    found.into_iter().map(|(id, _)| id).collect()
}
pub(super) fn count(db: &State) -> usize {
    all(db).map_or(0, |found| ids(found).len())
}

/// The kept data with this id, if it is the data that was kept.
pub(super) fn find(db: &State, id: &str) -> Result<Kept> {
    // A copy from a backup may lie on another pool than the one left behind.
    let noted = db.kept.get(id).map(|kept| &kept.pool);
    let (_, pool) = all(db)?
        .into_iter()
        .filter(|(found, _)| found == id)
        .min_by_key(|(_, pool)| Some(pool) != noted)
        .ok_or(refusal::KEPT_GONE)?;
    let kept = match db.kept.get(id) {
        Some(kept) if kept.pool == pool => kept.clone(),
        Some(_) => return Err(refusal::KEPT_GONE.into()),
        None => Kept::found(&pool, id)?,
    };
    if storage::pool_id(&pool)? != kept.storage.pool_uuid {
        return Err(refusal::KEPT_GONE.into());
    }
    kept.held().verify().map_err(|_| refusal::KEPT_GONE)?;
    Ok(kept)
}

/// What is noted about kept data, by its dataset: the name of its app and the note.
pub(super) fn notes(db: &State) -> BTreeMap<String, (String, Value)> {
    let notes = db.kept.values().filter(|kept| !kept.name.is_empty());
    notes
        .map(|kept| {
            (
                kept.storage.dataset.clone(),
                (kept.name.clone(), json!(kept)),
            )
        })
        .collect()
}

fn check_unused(db: &State, id: &str, kept: &Kept) -> Result<()> {
    storage::check_unused(db, id, &kept.storage)?;
    let state = StateFiles::system();
    crate::apps::boundary::check_allocation(&state, Path::new(&kept.storage.root))
        .map_err(|_| refusal::KEPT_USED.into())
}

/// The kept data for a new app, checked against what the app wants to do.
pub(super) fn offer(db: &State, id: &str, stack: &Stack) -> Result<Kept> {
    let kept = replacement(db, id, stack)?;
    if kept.folder_names()?.is_empty() && !folders(stack).is_empty() {
        return Err(refusal::KEPT_FOLDERS.into());
    }
    let gib = storage::size(&kept.pool, &kept.storage)?
        .1
        .div_ceil(1 << 30);
    if gib > u64::from(stack.data_gib) {
        return Err(format!("{}{gib}", refusal::KEPT_LARGER));
    }
    Ok(kept)
}

pub(super) fn replacement(db: &State, id: &str, stack: &Stack) -> Result<Kept> {
    let kept = find(db, id)?;
    if kept.pool != stack.pool {
        return Err(refusal::KEPT_GONE.into());
    }
    check_unused(db, id, &kept)?;
    let there = kept.folder_names()?;
    let wanted: BTreeSet<_> = storage::owned_data_mounts(stack)
        .into_values()
        .flatten()
        .collect();
    if !there.is_empty() && !there.iter().any(|name| wanted.contains(name)) {
        return Err(format!("{}{}", refusal::KEPT_FOLDERS, there.join(", ")));
    }
    Ok(kept)
}

/// Takes the restore point of kept data before a new app starts on it. Its
/// name is saved first, so that it is known as the server's own.
pub(super) fn snapshot(id: &str, mut kept: Kept) -> Result<(Kept, String)> {
    let name = storage::snapshot_name()?;
    kept.snapshots.insert(name.clone());
    {
        let g = lock()?;
        let mut db = State::read()?;
        db.kept.insert(id.into(), kept.clone());
        db.save(&g)?;
    }
    // The restore point keeps the folder's rights.
    storage::close(Path::new(&kept.storage.root))?;
    storage::snapshot(&kept.pool, &kept.storage, &name)?;
    Ok((kept, name))
}

pub(super) fn list() -> Result<Value> {
    let db = State::read()?;
    let mut rows = vec![];
    for id in ids(all(&db)?) {
        let Ok(kept) = find(&db, &id) else { continue };
        let (bytes, data) = storage::size(&kept.pool, &kept.storage).unwrap_or_default();
        let folders: Vec<_> = kept
            .folder_names()?
            .into_iter()
            .map(|name| json!({"target":kept.folders.get(&name),"name":name}))
            .collect();
        let limit = u64::from(kept.data_gib).max(data.div_ceil(1 << 30));
        rows.push(json!({
            "id":id,"changed":changed(&kept.storage.root),"name":kept.name,"removed":kept.removed,"pool":kept.pool,
            "bytes":bytes,"dataGib":limit,"folders":folders,
        }));
    }
    Ok(json!({"kept":rows}))
}

/// Deletes kept data for good, unless it was used since the page showed it
/// with this date. A second call finishes what the first one left.
pub(super) fn delete(_work: &Work, id: &str, removed: Option<i64>) -> Result<()> {
    super::refuse_restore(id)?;
    let db = State::read()?;
    if db.apps.contains_key(id) {
        return Err(refusal::KEPT_USED.into());
    }
    let kept = match db.kept.get(id) {
        Some(kept) => kept.clone(),
        None => find(&db, id)?,
    };
    if kept.removed != removed {
        return Err(refusal::KEPT_GONE.into());
    }
    check_unused(&db, id, &kept)?;
    storage::delete_data(&kept.held())?;
    let g = lock()?;
    let mut db = State::read()?;
    db.kept.remove(id);
    db.save(&g)
}

#[test]
fn only_data_of_removed_custom_apps_counts_as_kept() {
    let (removed, other) = ("c0123456789abcdef0123", "c0123456789abcdef0124");
    let datasets = [
        format!("tank/app-{removed}"),
        format!("tank/app-{removed}/inner"),
        format!("fast/app-{other}"),
        "tank/app-immich".into(),
        "tank/app-calibre-web-automated".into(),
        "tank/photos".into(),
    ];
    let db = State::default();
    assert_eq!(leftover("tank", &datasets, &db), [removed]);
    assert_eq!(leftover("fast", &datasets, &db), [other]);
}
