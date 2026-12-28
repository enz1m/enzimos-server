//! Folders that come back from a backup. One is made under a name of its own,
//! filled, and gets its real name and its people when every file is there.
use super::audit::Reading;
use super::backend::Operation;
use super::policy::{DiskScope, LayoutPolicy, MediaFilter, PresetTemplate, Recipe};
use super::writers::cohort::Cohort;
use super::{Folder, IntentMount, Layout, Result, Store, audit, invalid, require, workloads};
use crate::operation::Refusal;
use crate::storage::{inventory, state::StateFiles};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::time::{Duration, Instant};

const RESTORING: &str = "-restoring-";
const STILL_COMING: &str = "This folder is still coming back from a backup. Wait until that is done, or finish without it on the Backups page.";

/// A storage has to be this much larger than what comes back to it.
const SPARE: u64 = 1 << 30;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Kind {
    Safe,
    SuperSafe,
    Parity,
    FastMirror,
}

impl Kind {
    const ALL: [Self; 4] = [Self::Safe, Self::SuperSafe, Self::Parity, Self::FastMirror];

    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Safe => "safe",
            Self::SuperSafe => "superSafe",
            Self::Parity => "parity",
            Self::FastMirror => "fastMirror",
        }
    }
    /// Safe is the one that every pool with two disks can hold.
    pub(crate) fn of(name: &str) -> Self {
        if name == "doubleParity" {
            return Self::Parity;
        }
        let mut all = Self::ALL.into_iter();
        all.find(|k| k.name() == name).unwrap_or(Self::Safe)
    }
    fn policy(self) -> LayoutPolicy {
        LayoutPolicy::from_template(match self {
            Self::Safe => PresetTemplate::Safe,
            Self::SuperSafe => PresetTemplate::SuperSafe,
            Self::FastMirror => PresetTemplate::SuperFast,
            Self::Parity => {
                return LayoutPolicy {
                    recipe: Recipe::Parity { p: 1 },
                    scope: DiskScope::Auto,
                    media: MediaFilter::Any,
                    cache: None,
                };
            }
        })
    }
}

/// A person who may open the folder, by account ID and name.
#[derive(Clone, Default, serde::Deserialize)]
#[serde(default)]
pub(crate) struct Person {
    uid: String,
    name: String,
    number: Option<u32>,
    edit: bool,
}

pub(crate) fn number(name: &str) -> Option<u32> {
    audit::share_uid(name).ok()
}

/// The name of a folder until all of it is back. `stage` is told apart by its
/// last characters.
pub(crate) fn unfinished_name(name: &str, stage: &str) -> String {
    let name: String = name.chars().take(12).collect();
    let id = &stage[stage.len().saturating_sub(8)..];
    format!("{}{RESTORING}{id}", name.trim_end_matches(['-', '_']))
}

fn stage_token(stage: &str) -> &str {
    stage.rsplit('-').next().unwrap_or_default()
}

pub(super) fn unfinished(name: &str) -> bool {
    name.rsplit_once(RESTORING)
        .is_some_and(|(_, id)| id.len() == 8 && id.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// Refuses people and deletion while the server still writes the files.
pub(super) fn guard(pool: &str, kind: &str, layout: &Layout, params: &Value) -> Result<()> {
    let Some(folder) = layout.folders.iter().find(|f| params["folder"] == f.id) else {
        return Ok(());
    };
    if !unfinished(&folder.name) {
        return Ok(());
    }
    let people = || params["users"].as_array().is_some_and(|u| !u.is_empty());
    let refused = match kind {
        "smart-folder-share" => people(),
        "smart-folder-delete"
        | "smart-folder-restore-deleted"
        | "smart-folder-preset-set"
        | "smart-folder-restore-retained" => true,
        _ => false,
    };
    if refused {
        let home = audit::home_path(pool, Some(layout), folder);
        let prefix = if folder.retained_until.is_some() {
            ".deleted-"
        } else {
            "f"
        };
        let path = format!("{home}/{prefix}{}", folder.id);
        require(
            super::linux::mounted(&home, &folder.area, 5)? && super::folders::check(&path, folder)?,
            "folder changed",
        )?;
        require(!owned(&folder.name, &path), STILL_COMING)?;
    }
    Ok(())
}

pub(super) fn owned(name: &str, path: &str) -> bool {
    unfinished(name)
        && crate::cloud::coming_back(path).map_or(true, |mark| {
            mark.is_some_and(|stage| name.ends_with(&unfinished_name("", &stage)))
        })
}

struct Offer {
    params: Value,
    /// What still fits, as far as that can be told before it is made.
    free: u64,
}

pub(crate) struct Found {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) path: String,
    deleted: bool,
}

/// A Smart Pool that folders can come back to.
pub(crate) struct Target {
    mount: IntentMount,
    id: String,
    pub(crate) name: String,
}

pub(crate) fn pools(wanted: Option<&str>) -> Result<Vec<Target>> {
    let Some(mount) = inventory::SMART.get() else {
        return if wanted.is_some() {
            Err(invalid(STILL_COMING))
        } else {
            Ok(Vec::new())
        };
    };
    let store = Store::open_wait(mount.clone(), Duration::from_secs(20))?;
    let mut found = Vec::new();
    let mut incomplete = false;
    for id in store.enrolled_pools()? {
        let h = store.history(&id)?;
        if h.destroyed || h.head.is_none() {
            continue;
        }
        match store.verified_layout(&id) {
            Ok(layout) => found.push(Target {
                mount: mount.clone(),
                id,
                name: layout.name.clone(),
            }),
            Err(e) => {
                incomplete = true;
                tracing::warn!(pool = %id, %e, "Smart Pool not offered");
            }
        }
    }
    if let Some(name) = wanted {
        found.retain(|p| p.name == name);
        require(!found.is_empty() || !incomplete, STILL_COMING)?;
    }
    Ok(found)
}

impl Target {
    pub(crate) fn id(&self) -> &str {
        &self.id
    }

    fn store(&self) -> Result<Store> {
        Store::open_wait(self.mount.clone(), Duration::from_secs(20))
    }

    fn layout(&self) -> Result<Box<Layout>> {
        self.store()?.verified_layout(&self.id)
    }

    fn run(&self, kind: &'static str, mut params: Value) -> Result<Value> {
        params["pool"] = json!(self.id);
        Operation::new(kind, &self.mount, &StateFiles::system())
            .for_restore(None)
            .run_now(&params)
    }

    /// Whether another change or a closed pool is what stands in the way.
    pub(crate) fn passes(&self, refused: &Refusal) -> bool {
        refused.1 == STILL_COMING
            || refused.0 == "storage-state-unavailable"
            || super::pool_busy(&self.id)
            || super::pool_held(&self.id)
            || self
                .store()
                .is_ok_and(|s| s.has_active_job(&self.id).unwrap_or(true))
    }

    pub(crate) fn named(&self, name: &str) -> Result<Option<Found>> {
        self.find(|f| f.name == name)
    }

    /// The folder that is being filled for `stage`, whatever it will be called.
    pub(crate) fn unfinished(&self, stage: &str, cleanup: bool) -> Result<Option<Found>> {
        let end = unfinished_name("", stage);
        let store = self.store()?;
        let layout = store.verified_layout(&self.id)?;
        let token = stage_token(stage);
        // The build can outlive the restore worker, before its folder is visible.
        if super::create::pending(&store, &self.id)?
            .and_then(|j| j.folder)
            .is_some_and(|f| pending_stage(&f, stage))
        {
            return Err(invalid(STILL_COMING));
        }
        for f in layout.folders.iter().filter(|f| {
            f.name.ends_with(&end)
                && (f.retained_until.is_none() || (cleanup && f.retained_from.is_none()))
        }) {
            let busy = |_| invalid(STILL_COMING);
            let folder = self.locate(&layout, f).map_err(|_| invalid(STILL_COMING))?;
            let mark = crate::cloud::coming_back(&folder.path).map_err(busy)?;
            if mark.as_deref() == Some(stage)
                || (mark.is_none()
                    && f.id.ends_with(token)
                    && f.grants.is_empty()
                    && !crate::cloud::restored(&folder.path, stage)
                    && std::fs::read_dir(&folder.path)
                        .map_err(busy)?
                        .next()
                        .transpose()
                        .map_err(busy)?
                        .is_none())
            {
                return Ok(Some(folder));
            }
        }
        Ok(None)
    }

    fn find(&self, is: impl Fn(&Folder) -> bool) -> Result<Option<Found>> {
        let layout = self.layout()?;
        let mut live = layout.folders.iter().filter(|f| f.retained_until.is_none());
        let Some(folder) = live.find(|f| is(f)) else {
            return Ok(None);
        };
        self.locate(&layout, folder).map(Some)
    }

    fn locate(&self, layout: &Layout, folder: &Folder) -> Result<Found> {
        let home = audit::home_path(&self.id, Some(layout), folder);
        let deleted = folder.retained_until.is_some();
        let prefix = if deleted { ".deleted-" } else { "f" };
        let path = format!("{home}/{prefix}{}", folder.id);
        require(
            super::linux::mounted(&home, &folder.area, 5)? && super::folders::check(&path, folder)?,
            STILL_COMING,
        )?;
        Ok(Found {
            id: folder.id.clone(),
            name: folder.name.clone(),
            path,
            deleted,
        })
    }

    pub(crate) fn shared(&self, folder: &str) -> Result<bool> {
        let layout = self.layout()?;
        let found = layout.folders.iter().find(|f| f.id == folder);
        Ok(found.is_some_and(|f| !f.grants.is_empty()))
    }

    /// What protects it, in the words of a backup's notes.
    pub(crate) fn kind_of(&self, folder: &str) -> Result<Option<&'static str>> {
        let layout = self.layout()?;
        let of = layout.folders.iter().find(|f| f.id == folder);
        Ok(of.and_then(|f| super::backup::kind(&layout, &f.area)))
    }

    fn room_in(&self, layout: &Layout, home: &str) -> u64 {
        let free = || {
            let root = super::writers::home_mount_path(&self.id, layout, home).ok()?;
            super::linux::mounted(&root, home, 5).ok()?.then_some(())?;
            free_at(root.as_ref())
        };
        free().unwrap_or(0)
    }

    fn offer(&self, layout: &Layout, kind: Kind) -> Option<Offer> {
        // Every folder with parity on the same disks shares one storage.
        let ready = layout.parity_sets.iter().rev().find(|p| {
            p.state == super::records::ParitySetState::Ready
                && !layout.home_closed(&p.fs_uuid)
                && p.policy.recipe == (Recipe::Parity { p: 1 })
        });
        if let (Kind::Parity, Some(set)) = (kind, ready) {
            let members: Vec<_> = set.members.iter().map(|m| &m.member_guid).collect();
            return Some(Offer {
                params: json!({"members": members}),
                free: self.room_in(layout, &set.fs_uuid),
            });
        }
        let preset = match kind {
            Kind::Safe => Some(enzimos_server_protocol::SmartPreset::Safe),
            Kind::SuperSafe => Some(enzimos_server_protocol::SmartPreset::SuperSafe),
            _ => None,
        };
        let areas = layout.areas.iter().filter(|a| {
            Some(a.preset) == preset
                && a.exclusive_folder.is_none()
                && !layout.home_closed(&a.fs_uuid)
        });
        let areas: Vec<_> = areas
            .map(|a| (a, self.room_in(layout, &a.fs_uuid)))
            .collect();
        // The disks can be too full for a new area while an old one has room.
        let roomy = areas.iter().max_by_key(|(_, free)| *free);
        let roomy = roomy.map(|(area, free)| Offer {
            params: json!({"area": area.fs_uuid}),
            free: *free,
        });
        let request = json!({"pool": self.id, "policy": kind.policy()});
        let preview = super::backend::layout_preview(&request).ok();
        let Some(preview) = preview.filter(|p| p["valid"] == true) else {
            return roomy;
        };
        let members = &preview["participatingMembers"];
        let mut free = preview["usableBytes"].as_u64()?;
        let params = match kind {
            Kind::Parity => json!({"members": members, "most": preview["automaticMemberBytes"]}),
            Kind::FastMirror => {
                let wanted = |m: &&super::Member| {
                    let ids = members.as_array().into_iter().flatten();
                    ids.into_iter().any(|id| *id == m.records_guid)
                };
                let (ssd, hdd): (Vec<_>, Vec<_>) =
                    layout.members.iter().filter(wanted).partition(|m| {
                        super::backend::detect_member_media(m) == super::preview::MediaKind::Ssd
                    });
                let ids = |side: Vec<&super::Member>| -> Vec<_> {
                    side.into_iter().map(|m| m.records_guid.clone()).collect()
                };
                json!({"ssdSide": ids(ssd), "hddSide": ids(hdd), "most": free})
            }
            Kind::Safe | Kind::SuperSafe => {
                let ids = members.as_array().into_iter().flatten();
                let wanted: BTreeSet<&str> = ids.filter_map(Value::as_str).collect();
                let same = areas.iter().find(|(a, _)| {
                    a.legs.iter().map(String::as_str).collect::<BTreeSet<_>>() == wanted
                });
                match same {
                    Some((area, room)) => {
                        free = free.saturating_add(*room);
                        json!({"area": area.fs_uuid})
                    }
                    None => json!({"preset": preset, "members": members,
                        "bytes": preview["initialAreaBytes"].as_u64().unwrap_or(1 << 30)}),
                }
            }
        };
        let offer = Offer { params, free };
        Some(match roomy {
            Some(roomy) if roomy.free > free => roomy,
            _ => offer,
        })
    }

    pub(crate) fn app_home(&self, bytes: u64) -> Result<Option<String>> {
        let store = self.store()?;
        let layout = store.verified_layout(&self.id)?;
        if let Some(home) = workloads::restore_home(&store, &self.id, &layout, bytes) {
            return Ok(Some(home));
        }
        drop(store);
        let Some(offer) = self.offer(&layout, Kind::Safe) else {
            return Ok(None);
        };
        if !offer.params["area"].is_null() || offer.free.saturating_sub(SPARE) < bytes {
            return Ok(None);
        }
        let made = self.run("smart-pool-area-create", offer.params)?;
        let area = made["area"].as_str().ok_or_else(|| invalid(STILL_COMING))?;
        Ok(Some(workloads::alias(&self.id, area)))
    }

    /// The kinds that this pool can hold now, each with its free space.
    pub(crate) fn kinds(&self) -> Result<BTreeMap<&'static str, u64>> {
        let layout = self.layout()?;
        let offers = Kind::ALL.into_iter().filter_map(|kind| {
            let free = self.offer(&layout, kind)?.free.saturating_sub(SPARE);
            (free > 0).then_some((kind.name(), free))
        });
        Ok(offers.collect())
    }

    /// Makes an empty folder for `need` bytes that nobody can open. It is Safe
    /// where the pool can't hold `kind`. `others` also want a storage of their
    /// own in this pool. Without room, tells how much is missing.
    pub(crate) fn make(
        &self,
        name: &str,
        stage: &str,
        kind: Kind,
        need: u64,
        others: u32,
    ) -> Result<std::result::Result<Found, u64>> {
        require(unfinished(name), "not an unfinished folder")?;
        let layout = self.layout()?;
        let need = need.saturating_add(need / 20).saturating_add(SPARE);
        let (mut made, mut offer) = (kind, self.offer(&layout, kind));
        if offer.as_ref().is_none_or(|o| o.free < need) && kind != Kind::Safe {
            let safe = self.offer(&layout, Kind::Safe);
            if safe.as_ref().is_some_and(|o| o.free >= need) || offer.is_none() {
                (made, offer) = (Kind::Safe, safe);
            }
        }
        let Some(Offer { mut params, free }) = offer else {
            return Ok(Err(need));
        };
        if free < need {
            return Ok(Err(need - free));
        }
        // The size of these is final, so the others get their part.
        let part = |most: u64, unit: u64| {
            let fits = u128::from(most) * u128::from(need) / u128::from(free.max(1));
            let fits = u64::try_from(fits).unwrap_or(most).next_multiple_of(unit);
            (most / (u64::from(others) + 1)).max(fits).min(most) / unit * unit
        };
        let most = params.as_object_mut().and_then(|p| p.remove("most"));
        let most = most.and_then(|most| most.as_u64());
        params["name"] = json!(name);
        let operation = match made {
            Kind::Parity => {
                if let Some(most) = most {
                    params["memberBytes"] = json!(part(most, 1 << 30));
                }
                "smart-parity-folder-create"
            }
            Kind::FastMirror => {
                if let Some(most) = most.filter(|_| others > 0) {
                    params["sideBytes"] = json!(part(most, 1 << 30));
                }
                "smart-fast-mirror-folder-create"
            }
            Kind::Safe | Kind::SuperSafe => {
                if params["area"].is_null() {
                    let area = self.run("smart-pool-area-create", params.clone())?;
                    params = json!({"name": name, "area": area["area"]});
                }
                "smart-folder-create"
            }
        };
        // A restart can leave the folder empty before its first mark is written.
        let id = format!("{}{}", &super::nonce()?[..8], stage_token(stage));
        params["pool"] = json!(self.id);
        let result = Operation::new(operation, &self.mount, &StateFiles::system())
            .for_restore(Some(id))
            .run_now(&params)?;
        let folder = self
            .find(|f| f.name == name && result["folder"] == f.id)?
            .ok_or_else(|| invalid("created folder changed"))?;
        Ok(Ok(folder))
    }

    pub(crate) fn fill(&self, folder: &str, stage: &str) -> Result<Filling> {
        let mut store = Store::for_dispatch(self.mount.clone())?;
        let (revision, layout) = store.ready(&self.id)?;
        let of: &Folder = layout
            .folders
            .iter()
            .find(|f| f.id == folder && f.retained_until.is_none())
            .ok_or_else(|| invalid("missing folder"))?;
        require(
            of.grants.is_empty() && unfinished(&of.name),
            "not an unfinished folder",
        )?;
        require(
            !super::home_checking(&self.id, &layout, &of.area)
                && !super::backend::awaits_check(&store, &self.id, &layout, &of.area),
            super::BUSY,
        )?;
        let writers = super::backend::open_home(&mut store, &revision, &of.area)?;
        let home = super::writers::home_mount_path(&self.id, &layout, &of.area)?;
        let path = format!("{home}/f{}", of.id);
        crate::cloud::start_restore(std::path::Path::new(&path), stage).map_err(invalid)?;
        let reading = Reading::of(home)?;
        writers.begin_filling(reading.flag())?;
        Ok(Filling {
            mount: self.mount.clone(),
            pool: self.id.clone(),
            area: of.area.clone(),
            writers,
            reading: Some(reading),
            full: Arc::default(),
            released: false,
        })
    }

    pub(crate) fn finish(&self, folder: &str, name: &str) -> Result<()> {
        let mut store = Store::for_dispatch(self.mount.clone())?;
        let (base, layout) = store.ready(&self.id)?;
        store.rename_unfinished(&base, *layout, folder, name)
    }

    /// Opens the folder to the people who had it. The existing checks compare
    /// the rights on its files with them first.
    pub(crate) fn share(
        &self,
        folder: &str,
        people: &[Person],
        previous_versions: Option<bool>,
    ) -> Result<()> {
        let all: BTreeMap<_, _> = people
            .iter()
            .map(|p| (p.uid.clone(), p.name.clone()))
            .collect();
        require(
            all.len() == people.len()
                && people
                    .iter()
                    .all(|p| p.number.is_some() && p.number == number(&p.name)),
            "share account changed",
        )?;
        super::readiness::check_enabled(&all)?;
        let mut params =
            json!({"folder": folder, "users": all.values().collect::<Vec<_>>(), "principals": all});
        let editors: Vec<_> = people.iter().filter(|p| p.edit).map(|p| &p.name).collect();
        if !editors.is_empty() {
            params["editors"] = json!(editors);
        }
        if let Some(on) = previous_versions {
            params["previousVersions"] = json!(on);
        }
        self.run("smart-folder-share", params).map(drop)
    }

    pub(crate) fn discard(&self, folder: &Found) -> Result<()> {
        require(unfinished(&folder.name), "not an unfinished folder")?;
        let params = json!({"folder": folder.id, "confirm": folder.name});
        if !folder.deleted {
            self.run("smart-folder-delete", params.clone())?;
        }
        self.run("smart-folder-purge-deleted", params).map(drop)
    }
}

fn free_at(path: &std::path::Path) -> Option<u64> {
    let space = rustix::fs::statvfs(path).ok()?;
    Some(space.f_bavail.saturating_mul(space.f_frsize))
}

/// Keeps a home open while the server writes into it, and larger than what is
/// written. It ends when a disk is lost or the home has to close.
pub(crate) struct Filling {
    mount: IntentMount,
    pool: String,
    area: String,
    writers: Arc<Cohort>,
    reading: Option<Reading>,
    full: Arc<AtomicBool>,
    released: bool,
}

impl Filling {
    pub(crate) fn reading(&mut self) -> Option<Reading> {
        self.reading.take()
    }

    pub(crate) fn full(&self) -> bool {
        self.full.load(Relaxed)
    }

    /// Does `write` and lets the home close when that is over.
    pub(crate) fn during<T>(&mut self, dir: &std::path::Path, write: impl FnOnce() -> T) -> T {
        let done = &AtomicBool::new(false);
        let this = &*self;
        let result = std::thread::scope(|scope| {
            scope.spawn(|| this.keep_ahead(dir, done));
            let result = write();
            done.store(true, Relaxed);
            self.writers.filled();
            result
        });
        self.released = true;
        result
    }

    fn keep_ahead(&self, dir: &std::path::Path, done: &AtomicBool) {
        const PATIENCE: Duration = Duration::from_secs(10);
        const LAST: u64 = 512 << 20;
        let (mut grown, mut synced) = (Instant::now(), Instant::now());
        while !done.load(Relaxed) {
            match workloads::has_room(self.mount.clone(), &self.pool, &self.area) {
                Ok(more) => {
                    grown = Instant::now();
                    self.full.store(!more, Relaxed);
                    // What it has can still be enough.
                    if !more && free_at(dir).is_none_or(|free| free < LAST) {
                        return self.writers.stop_filling();
                    }
                }
                Err(e) if grown.elapsed() > PATIENCE => {
                    tracing::warn!(pool = %self.pool, %e, "restore paused, its storage can't grow now");
                    return self.writers.stop_filling();
                }
                Err(_) => {}
            }
            // Others wait for all of this when they save or the home closes.
            if synced.elapsed() > Duration::from_secs(5) {
                if let Ok(root) = std::fs::File::open(dir) {
                    let _ = rustix::fs::syncfs(root);
                }
                synced = Instant::now();
            }
            std::thread::sleep(Duration::from_millis(500));
        }
    }

    /// The home was written until now without a loss.
    pub(crate) fn whole(&self) -> bool {
        self.writers.admitting()
    }
}

impl Drop for Filling {
    fn drop(&mut self) {
        if !self.released {
            self.writers.filled();
        }
        let closed = Store::open_wait(self.mount.clone(), Duration::from_secs(3))
            .and_then(|mut store| store.close_idle(&self.pool, &self.writers));
        if let Err(e) = closed {
            tracing::warn!(pool = %self.pool, %e, "storage stays open after a restore");
        }
    }
}

fn pending_stage(f: &super::parity::NewFolder, stage: &str) -> bool {
    f.name.ends_with(&unfinished_name("", stage)) && f.id.ends_with(stage_token(stage))
}

#[test]
fn a_matching_temporary_name_alone_does_not_identify_a_pending_restore() {
    let stage = ".enzimos-restore-abcdef123456789012345678";
    let mut folder = super::parity::NewFolder {
        name: unfinished_name("photos", stage),
        id: "00000000abcdef123456789012345678".into(),
    };
    assert!(pending_stage(&folder, stage));
    assert!(!pending_stage(
        &folder,
        ".enzimos-restore-000000000000000012345678"
    ));
    folder.id = super::nonce().unwrap();
    assert!(!pending_stage(&folder, stage));
}
