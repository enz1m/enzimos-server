//! What a backup needs to know about Smart Pools: the folders that no share
//! shows, and what a new pool can't know about the one it replaces.
use super::{
    Folder, Layout, Result, Store, audit, bring, policy::LayoutPolicy, records::Area, require,
    schedule, workloads, writers,
};
use crate::storage::{inventory, state::StateFiles};
use enzimos_server_protocol::SnapshotPolicy;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

pub(crate) use super::audit::Reading;

/// A folder that nobody may open, where it lies on its pool.
pub(crate) struct Unshared {
    pub(crate) folder: Folder,
    pub(crate) path: String,
    pub(crate) published: String,
    /// The mount that a change of the pool may have to take away.
    pub(crate) home: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Person {
    uid: String,
    name: String,
    /// The number of the account, which the rights on the files have.
    number: Option<u32>,
    edit: bool,
}

/// All that belongs to a folder besides its files.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct FolderNote {
    pub(crate) pool: String,
    home: String,
    people: Vec<Person>,
    previous_versions: Option<bool>,
    schedule: SnapshotPolicy,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Home {
    id: String,
    /// What it is called for the apps and VMs on it.
    alias: String,
    kind: &'static str,
    /// How many disks it can lose.
    survives: u8,
    cache: bool,
    used: Option<u64>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PoolNote {
    pub(crate) id: String,
    pub(crate) name: String,
    encrypted: bool,
    /// The sizes of its disks.
    disks: Vec<u64>,
    homes: Vec<Home>,
}

fn each(
    mut skipped: Option<&mut Vec<String>>,
    mut visit: impl FnMut(&Store, &str, &Layout) -> Result<()>,
) -> Result<()> {
    let Some(mount) = inventory::SMART.get() else {
        return Ok(());
    };
    let store = Store::open_wait(mount.clone(), Duration::from_secs(20))?;
    for pool in store.enrolled_pools()? {
        let layout = match store.history(&pool) {
            Ok(h) if h.destroyed || h.head.is_none() => continue,
            Ok(_) => store.verified_layout(&pool),
            Err(e) => Err(e),
        };
        let error = match layout {
            Ok(layout) => match visit(&store, &pool, &layout) {
                Ok(()) => continue,
                Err(e) if skipped.is_none() => return Err(e),
                Err(e) => e,
            },
            Err(e) => e,
        };
        tracing::warn!(%pool, %error, "Smart Pool not read for the backup");
        if let Some(names) = skipped.as_deref_mut() {
            names.push(store.pool_name(&pool).unwrap_or(pool));
        }
    }
    Ok(())
}

fn live(layout: &Layout) -> impl Iterator<Item = &Folder> {
    layout.folders.iter().filter(|f| f.retained_until.is_none())
}

/// Every folder that isn't in `shown` and can be read.
pub(crate) fn unshared(shown: &BTreeSet<String>) -> Result<Vec<Unshared>> {
    let mut found = Vec::new();
    each(None, |_, pool, layout| {
        for folder in live(layout).filter(|f| !shown.contains(&f.id)) {
            match audit::root_in_layout(pool, Some(layout), folder) {
                Ok(_) => {
                    let home = audit::home_path(pool, Some(layout), folder);
                    let path = format!("{home}/f{}", folder.id);
                    if bring::owned(&folder.name, &path) {
                        continue;
                    }
                    found.push(Unshared {
                        path,
                        published: super::readiness::target(&layout.name, &folder.name),
                        folder: folder.clone(),
                        home,
                    });
                }
                Err(e) => tracing::warn!(folder = %folder.id, %e, "Smart folder not readable"),
            }
        }
        Ok(())
    })?;
    Ok(found)
}

fn mirror(area: &Area) -> (&'static str, u8) {
    let policy = LayoutPolicy::from_stage_a_area(area.preset, area.legs.len());
    let policy = area.policy.as_ref().unwrap_or(&policy);
    let survives = policy.healthy_survivability();
    (if survives == 0 { "single" } else { "mirror" }, survives)
}

/// What a storage is called that keeps files safe in this way.
pub(super) fn kind(layout: &Layout, home: &str) -> Option<&'static str> {
    if let Some(area) = layout.areas.iter().find(|a| a.fs_uuid == home) {
        return Some(match mirror(area) {
            (_, 0) => "single",
            (_, 1) => "safe",
            _ => "superSafe",
        });
    }
    let parity = layout.parity_sets.iter().any(|p| p.fs_uuid == home);
    let fast = layout.fast_mirrors.iter().any(|m| m.fs_uuid == home);
    parity.then_some("parity").or(fast.then_some("fastMirror"))
}

fn homes(pool: &str, layout: &Layout) -> Vec<Home> {
    let areas = layout.areas.iter().map(|a| (&a.fs_uuid, mirror(a)));
    let parity = layout.parity_sets.iter().map(|p| {
        let survives = p.policy.healthy_survivability();
        (&p.fs_uuid, ("parity", survives))
    });
    let fast = layout.fast_mirrors.iter();
    let fast = fast.map(|m| (&m.fs_uuid, ("fastMirror", 1)));
    let all = areas.chain(parity).chain(fast);
    all.map(|(id, (kind, survives))| {
        let used = || {
            let root = writers::home_mount_path(pool, layout, id).ok()?;
            super::linux::mounted(&root, id, 5).ok()?.then_some(())?;
            let space = rustix::fs::statvfs(&root).ok()?;
            Some((space.f_blocks - space.f_bfree) * space.f_frsize)
        };
        Home {
            id: id.clone(),
            alias: workloads::alias(pool, id),
            kind,
            survives,
            cache: writers::home_has_attached_cache(layout, id),
            used: used(),
        }
    })
    .collect()
}

/// What to write down about the pools and about their folders, by folder ID.
pub(crate) fn notes() -> Result<(Vec<PoolNote>, BTreeMap<String, FolderNote>)> {
    let (mut pools, mut folders) = (Vec::new(), BTreeMap::new());
    let state = StateFiles::system();
    each(None, |store, pool, layout| {
        let issued = store.issued_filter()?;
        let schedules = schedule::policies(&state, pool)?;
        for folder in live(layout) {
            let people = folder.grants.iter().filter(|g| issued(&folder.id, g));
            let note = FolderNote {
                pool: pool.to_owned(),
                home: folder.area.clone(),
                people: people
                    .map(|g| Person {
                        uid: g.account_uid.clone(),
                        number: bring::number(&g.name_at_grant),
                        name: g.name_at_grant.clone(),
                        edit: g.edit == Some(true),
                    })
                    .collect(),
                previous_versions: folder.previous_versions,
                schedule: schedules.get(&folder.id).copied().unwrap_or_default(),
            };
            folders.insert(folder.id.clone(), note);
        }
        pools.push(PoolNote {
            id: pool.to_owned(),
            name: layout.name.clone(),
            encrypted: layout.members.iter().any(|m| m.luks.is_some()),
            disks: layout.members.iter().map(|m| m.disk.size_bytes).collect(),
            homes: homes(pool, layout),
        });
        Ok(())
    })?;
    Ok((pools, folders))
}

/// Keeps the folder readable until the pool needs its mount back.
pub(crate) fn hold(home: &str) -> Result<Reading> {
    let reading = Reading::of(home.to_owned())?;
    require(crate::storage::mounted_at(home), "area unavailable")?;
    Ok(reading)
}

/// Export only issued, local permissions. Never derive authority from a
/// foreign disk's account names, even when the folder itself matches.
pub(crate) fn settings() -> Result<serde_json::Value> {
    use serde_json::json;
    let mut pools = Vec::new();
    let mut skipped = Vec::new();
    each(Some(&mut skipped), |store, pool, layout| {
        let issued = store.issued_filter()?;
        let shares = super::names::of_pool(pool);
        let folders = live(layout)
            .map(|f| {
                let people = f.grants.iter()
                    .filter(|g| issued(&f.id,g))
                    .map(|g| json!({"uid":g.account_uid,"name":g.name_at_grant,"edit":g.edit==Some(true)}))
                    .collect::<Vec<_>>();
                json!({"identity":identity(f),"share":shares.get(&f.name),"people":people,
                "previousVersions":f.previous_versions.unwrap_or(true)})
            })
            .collect::<Vec<_>>();
        pools.push(json!({"pool":pool,"name":layout.name,"folders":folders}));
        Ok(())
    })?;
    Ok(json!({"pools":pools,"skipped":skipped}))
}

pub(super) fn identity(f: &Folder) -> serde_json::Value {
    serde_json::json!({"id":f.id,"name":f.name,"area":f.area,"uuid":f.subvolume_uuid,"number":f.subvolume_id})
}
