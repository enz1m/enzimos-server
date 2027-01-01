//! Workload mounts are capabilities of a live writer cohort. They never enter
//! the disk manager's inventory and cannot be shared or adopted as ordinary pools.
use super::{
    Layout, Result, Store, activation, folders, invalid,
    journal::Journal,
    linux::{command, mounted},
    records, require, unavailable,
    writers::{self, cohort::Cohort},
};
use crate::storage::{
    POOL_ROOT, inventory,
    state::{ManagedPool, StateFiles},
};
use crate::vms::on_pool;
use enzimos_server_protocol::{PoolKind, PoolLayout, SmartPreset};
use enzimos_server_vms::layout::LIBRARY_PATH;
use serde::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    os::unix::fs::MetadataExt,
    path::Path,
    sync::{LazyLock, Mutex},
    time::{Duration, Instant},
};

/// What apps and VMs keep in a home.
const WORKLOADS: &str = ".server-workloads";

#[derive(Clone, Serialize)]
struct Home {
    pool: String,
    area: String,
    name: String,
    label: String,
    #[serde(rename = "poolName")]
    pool_name: String,
    protection: &'static str,
    free: Option<u64>,
    preferred: bool,
    active: bool,
    available: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    withdrawal: Option<Withdrawal>,
    #[serde(skip)]
    root: String,
    /// Whether every file survives losing a disk.
    #[serde(skip)]
    copies: bool,
}
#[derive(Clone, Serialize)]
struct Withdrawal {
    reason: &'static str,
    #[serde(skip)]
    next: Instant,
    #[serde(skip)]
    attempts: u32,
}
impl Withdrawal {
    fn new(reason: &'static str) -> Self {
        Self {
            reason,
            next: Instant::now(),
            attempts: 0,
        }
    }
    fn retry(&mut self, reason: &'static str) {
        self.reason = reason;
        self.next = Instant::now() + Duration::from_secs((5u64 << self.attempts.min(4)).min(60));
        self.attempts = self.attempts.saturating_add(1);
    }
}
fn pending(name: &str) -> Option<Withdrawal> {
    HOMES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(name)
        .and_then(|h| h.withdrawal.clone())
}
fn update(name: &str, change: impl FnOnce(&mut Home)) {
    if let Some(h) = HOMES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_mut(name)
    {
        change(h)
    }
}

/// Homes the owner gave to apps and VMs. They return after a restart or a
/// fault as soon as their pool can be written again.
const WANTED: &str = "workload-homes";

struct Attempt {
    next: Instant,
    at: Instant,
    failures: u32,
}
static ATTEMPTS: Mutex<BTreeMap<String, Attempt>> = Mutex::new(BTreeMap::new());
static ADMITTED: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());

pub(super) fn wanted(journal: &Journal) -> Result<BTreeSet<String>> {
    if journal.exists(WANTED)? {
        journal.single(WANTED)
    } else {
        Ok(BTreeSet::new())
    }
}

pub(super) fn want(journal: &Journal, name: &str, wants: bool) -> Result<()> {
    let mut names = wanted(journal)?;
    let changed = if wants {
        names.insert(name.to_owned())
    } else {
        names.remove(name)
    };
    if changed {
        journal.replace(WANTED, &names)?;
    }
    Ok(())
}

/// Homes of a deleted pool never return.
pub(super) fn unwant(journal: &Journal, pool: &str, l: &Layout) -> Result<()> {
    l.homes()
        .try_for_each(|area| want(journal, &alias(pool, area), false))
}

/// Homes that must stay closed because their pool is about to be deleted.
static HELD: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());

/// The homes that [`Stopped::stop`] closed. When this is dropped and their pool
/// still exists, they open again for the apps and VMs that ran there.
pub(super) struct Stopped {
    mount: super::IntentMount,
    homes: BTreeMap<String, BTreeSet<String>>,
}

impl Stopped {
    pub(super) fn none(mount: &super::IntentMount) -> Self {
        Self {
            mount: mount.clone(),
            homes: BTreeMap::new(),
        }
    }

    /// The caller holds [`crate::apps::backup::CHANGE`], but not the store.
    pub(super) fn stop(&mut self, pool: &str) -> Result<()> {
        let homes: Vec<Home> = {
            let all = HOMES.lock().unwrap_or_else(|e| e.into_inner());
            let of = |h: &&Home| h.pool == pool && (h.active || h.withdrawal.is_some());
            all.values().filter(of).cloned().collect()
        };
        let start = Instant::now();
        for home in homes {
            let vms = running_vms(&home.dest()).unwrap_or_default();
            self.homes.insert(home.name.clone(), vms);
            let mut held = HELD.lock().unwrap_or_else(|e| e.into_inner());
            held.insert(home.name.clone());
            drop(held);
            while let Err(e) = drain(&home, self.mount.clone()) {
                tracing::warn!(name = %home.name, %e, "apps and VMs still stopping");
                require(
                    start.elapsed() < Duration::from_secs(60),
                    "The apps and VMs of this pool are still stopping. Nothing was erased. Try again in a minute.",
                )?;
                std::thread::sleep(Duration::from_secs(1));
            }
        }
        Ok(())
    }
}

impl Drop for Stopped {
    fn drop(&mut self) {
        if self.homes.is_empty() {
            return;
        }
        let mut held = HELD.lock().unwrap_or_else(|e| e.into_inner());
        held.retain(|name| !self.homes.contains_key(name));
        drop(held);
        if writers::cohort::stopping() {
            return;
        }
        let wanted = Store::open_wait(self.mount.clone(), Duration::from_secs(20))
            .and_then(|store| wanted(&store.journal));
        let mut off = Vec::new();
        for (home, vms) in std::mem::take(&mut self.homes) {
            if wanted.as_ref().is_ok_and(|all| !all.contains(&home)) {
                continue;
            }
            // A home that can't open yet is tried again, but its VMs aren't.
            let opened = request(Some(&home)).inspect_err(|e| {
                tracing::warn!(%home, %e, "storage for apps not open again");
            });
            off.extend(vms.into_iter().filter(|vm| {
                opened.is_err() || crate::vms::virsh("vm-start-failed", &["start", vm]).is_err()
            }));
        }
        crate::resume::report(&StateFiles::system(), off);
    }
}

/// The apps and VMs that stop before a pool is deleted.
pub(super) fn running_on(state: &StateFiles, pool: &str) -> BTreeSet<String> {
    let homes: Vec<Home> = active().into_iter().filter(|h| h.pool == pool).collect();
    let names: BTreeSet<String> = homes.iter().map(|h| h.name.clone()).collect();
    let apps = crate::apps::Apps::system(state.clone());
    let docker_here = crate::apps::Apps::docker_root()
        .as_deref()
        .and_then(crate::apps::docker_home)
        .is_some_and(|p| names.contains(p));
    let own = apps
        .installed()
        .into_iter()
        .filter(|(app, template)| docker_here || !app.without_data(template))
        .map(|(app, _)| app);
    own.filter(|app| !apps.stopped(&app.id) && !apps.pools_of(app).is_disjoint(&names))
        .map(|app| app.name)
        .chain(crate::apps::custom::running_on(&names).unwrap_or_default())
        .chain((homes.iter()).flat_map(|h| running_vms(&h.dest()).unwrap_or_default()))
        .collect()
}

/// Wanted homes that apps and VMs can't use yet.
pub(crate) fn waiting() -> Result<Vec<String>> {
    let Some(mount) = inventory::SMART.get() else {
        return Ok(Vec::new());
    };
    waiting_in(&Store::review_within(
        mount.clone(),
        Duration::from_secs(3),
    )?)
}

/// All configured workload homes, including ones not yet admitted.
pub(crate) fn vm_homes() -> Result<Option<BTreeSet<String>>> {
    match inventory::SMART.get() {
        Some(mount) => wanted(&Store::review(mount.clone())?.journal).map(Some),
        None => Ok(None),
    }
}

/// The same, waiting as long for others as every review does.
pub(crate) fn waiting_for_review() -> Result<Vec<String>> {
    match inventory::SMART.get() {
        Some(mount) => waiting_in(&Store::review(mount.clone())?),
        None => Ok(Vec::new()),
    }
}

fn waiting_in(store: &Store) -> Result<Vec<String>> {
    let ready = admitted();
    let mut names = wanted(&store.journal)?;
    names.retain(|n| !ready.contains_key(n));
    Ok(names.into_iter().collect())
}

/// The folders on Smart Pools, as ID and name, and the names of the pools that
/// hold something that can't be read now.
pub(crate) fn kept() -> Result<(BTreeMap<String, String>, Vec<String>)> {
    let Some(mount) = inventory::SMART.get() else {
        return Ok(Default::default());
    };
    Store::review(mount.clone())?.without_lock(Duration::from_secs(20), kept_in)?
}

fn kept_in(store: &Store) -> Result<(BTreeMap<String, String>, Vec<String>)> {
    let (mut folders, mut away) = (BTreeMap::new(), Vec::new());
    let ready = admitted();
    let wanted = wanted(&store.journal)?;
    for pool in store.enrolled_pools()? {
        let history = store.history(&pool)?;
        if history.destroyed || history.head.is_none() {
            continue;
        }
        let last = || Some(super::store::get_cached_layout_snapshot(&pool)?.layout);
        let layout = store.verified_layout(&pool).ok().map(|l| *l).or_else(last);
        let Some(layout) = layout else {
            away.push(store.pool_name(&pool)?);
            continue;
        };
        let mut areas = (layout.fast_mirrors.iter().map(|m| &m.fs_uuid))
            .chain(layout.areas.iter().map(|a| &a.fs_uuid))
            .map(|area| alias(&pool, area));
        if areas.any(|home| wanted.contains(&home) && !ready.contains_key(&home)) {
            away.push(layout.name.clone());
        }
        let shown = layout.folders.into_iter();
        folders.extend(
            shown
                .filter(|f| f.retained_until.is_none())
                .map(|f| (f.id, f.name)),
        );
    }
    Ok((folders, away))
}

/// Give waiting homes back to their apps and VMs. A home that keeps failing is
/// tried less often.
pub(crate) fn readmit() -> Result<()> {
    for home in active() {
        if owns_library(&home.dest()) && home.verified() {
            open_library(&home.dest());
        }
    }
    for name in waiting()? {
        let held = HELD.lock().unwrap_or_else(|e| e.into_inner());
        if pending(&name).is_some() || held.contains(&name) {
            continue;
        }
        drop(held);
        let now = Instant::now();
        {
            let mut attempts = ATTEMPTS.lock().unwrap_or_else(|e| e.into_inner());
            let a = attempts.entry(name.clone()).or_insert(Attempt {
                next: now,
                at: now,
                failures: 0,
            });
            if a.next > now {
                continue;
            }
            if now.duration_since(a.at) > Duration::from_secs(900) {
                a.failures = 0;
            }
            a.at = now;
            a.next = now + Duration::from_secs((5u64 << a.failures.min(7)).min(600));
            a.failures += 1;
        }
        if let Err(e) = request(Some(&name)) {
            tracing::warn!(%name,%e,"storage for apps not ready");
        }
    }
    Ok(())
}

/// Homes admitted since the last call.
pub(crate) fn take_admitted() -> BTreeSet<String> {
    std::mem::take(&mut *ADMITTED.lock().unwrap_or_else(|e| e.into_inner()))
}

static HOMES: LazyLock<Mutex<BTreeMap<String, Home>>> = LazyLock::new(Default::default);
fn workload_mount(line: &str) -> Option<&str> {
    let (left, right) = line.split_once(" - ")?;
    let mut fields = left.split_whitespace();
    if fields.nth(3)? != "/.server-workloads" || !right.starts_with("btrfs ") {
        return None;
    }
    let path = fields.next()?;
    is_alias(path.strip_prefix(POOL_ROOT)?.strip_prefix('/')?).then_some(path)
}
pub(crate) fn is_alias(name: &str) -> bool {
    name.strip_prefix("smart-")
        .is_some_and(|suffix| suffix.len() == 24 && suffix.bytes().all(|c| c.is_ascii_hexdigit()))
}

/// Whether no enrolled, undestroyed Smart Pool can still own this alias.
/// Returns `false` if any undestroyed pool's layout is unknown (absent is not destroyed).
pub(crate) fn destroyed(name: &str) -> Result<bool> {
    let Some(mount) = inventory::SMART.get() else {
        return Ok(false);
    };
    let store = Store::review(mount.clone())?;
    for pool in store.enrolled_pools()? {
        let history = store.history(&pool)?;
        if history.destroyed || history.head.is_none() {
            continue;
        }
        let Some(layout) = super::absence::known_layout(&store.journal, &pool)? else {
            return Ok(false);
        };
        if layout.homes().any(|area| alias(&pool, area) == name) {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Positive local proof for forgetting an app without opening its data.
pub(crate) fn destroyed_home(name: &str) -> bool {
    destroyed_homes([name]).contains_key(name)
}

/// The destroyed homes among `names`, with the last known name of their pool.
pub(crate) fn destroyed_homes<'a>(
    names: impl IntoIterator<Item = &'a str>,
) -> BTreeMap<String, String> {
    let names = names
        .into_iter()
        .filter(|name| is_alias(name))
        .collect::<BTreeSet<_>>();
    inventory::SMART
        .get()
        .filter(|_| !names.is_empty())
        .and_then(|mount| Store::review(mount.clone()).ok())
        .and_then(|store| recorded_destroyed_homes(&store, &names).ok())
        .unwrap_or_default()
}

pub(super) fn review_removal(
    state: &StateFiles,
    pool: &str,
    area: &str,
) -> Result<serde_json::Value> {
    let name = alias(pool, area);
    let mut apps = crate::apps::Apps::system(state.clone())
        .installed()
        .into_iter()
        .filter(|(app, _)| app.pool == name)
        .map(|(app, _)| app.name)
        .collect::<BTreeSet<_>>();
    apps.extend(crate::apps::custom::stored_on(&name).map_err(invalid)?);
    let vms = state
        .durable_checked()?
        .vm_disks
        .into_iter()
        .filter(|vm| vm.pool == name)
        .map(|vm| vm.vm)
        .collect::<BTreeSet<_>>();
    Ok(serde_json::json!({"apps":apps,"vms":vms}))
}

fn removals(j: &Journal, pool: &str) -> Result<BTreeMap<String, String>> {
    let path = format!("pools/{pool}/removed-homes");
    if j.exists(&path)? {
        j.single(&path)
    } else {
        Ok(BTreeMap::new())
    }
}

// The journal decision proves removal even if the service stopped before cleanup.
pub(super) fn record_removal(store: &Store, pool: &str, area: &str, digest: &str) -> Result<()> {
    let mut removed = removals(&store.journal, pool)?;
    removed.insert(alias(pool, area), digest.to_owned());
    store
        .journal
        .replace(&format!("pools/{pool}/removed-homes"), &removed)
}

impl Store {
    pub fn forget_removed_homes(&self, pool: &str, state: &StateFiles) -> Result<()> {
        let mut removed = removals(&self.journal, pool)?;
        if removed.is_empty() {
            return Ok(());
        }
        let history = self.history(pool)?;
        removed.retain(|_, digest| history.discards.contains(digest));
        if !removed.is_empty() {
            on_pool::forget(state, |name| removed.contains_key(name));
            for name in removed.keys() {
                want(&self.journal, name, false)?;
            }
        }
        Ok(())
    }
}

fn recorded_destroyed_homes(
    store: &Store,
    names: &BTreeSet<&str>,
) -> Result<BTreeMap<String, String>> {
    let mut destroyed = BTreeMap::new();
    for pool in store.enrolled_pools()? {
        let Ok(Some(layout)) = super::absence::known_layout(&store.journal, &pool) else {
            continue;
        };
        let matching: Vec<_> = layout
            .homes()
            .map(|area| alias(&pool, area))
            .filter(|home| names.contains(home.as_str()))
            .collect();
        let removed = match removals(&store.journal, &pool) {
            Ok(removed) => removed,
            Err(e) => {
                tracing::warn!(%pool, %e, "could not read removed storage");
                continue;
            }
        };
        if matching.is_empty() && !removed.keys().any(|name| names.contains(name.as_str())) {
            continue;
        }
        let history = match store.history(&pool) {
            Ok(history) => history,
            Err(e) => {
                tracing::warn!(%pool, %e, "could not verify removed storage");
                continue;
            }
        };
        for (name, digest) in removed {
            if names.contains(name.as_str()) && history.discards.contains(&digest) {
                destroyed.insert(name, String::new());
            }
        }
        if history.destroyed {
            destroyed.extend(matching.into_iter().map(|home| (home, layout.name.clone())));
        }
    }
    Ok(destroyed)
}

#[test]
fn app_home_needs_a_matching_local_destruction_record() {
    let (_dir, mut store, pool, mut layout, disks, _) = super::tests::setup();
    let mut second = layout.areas[0].clone();
    second.fs_uuid = "20000000-0000-0000-0000-000000000002".into();
    for (i, device) in second.devices.values_mut().enumerate() {
        device.uuid = format!("40000000-0000-0000-0000-{i:012x}");
    }
    layout.areas.push(second);
    let revision = super::tests::create(&mut store, &pool, &layout, &disks).unwrap();
    let app = alias(&pool, &layout.areas[0].fs_uuid);
    let engine = alias(&pool, &layout.areas[1].fs_uuid);
    let root = format!("{POOL_ROOT}/{engine}/docker");
    let docker = crate::apps::docker_home(&root).unwrap();
    let unknown = alias(&pool, "another home");
    let names = BTreeSet::from([app.as_str(), docker, unknown.as_str()]);
    assert_ne!(app, docker);
    assert!(recorded_destroyed_homes(&store, &names).unwrap().is_empty());
    store
        .tombstone(&revision, &records::digest(b"destroy"))
        .unwrap();
    assert_eq!(
        recorded_destroyed_homes(&store, &names).unwrap(),
        BTreeMap::from([app, engine].map(|home| (home, layout.name.clone())))
    );
    assert_eq!(crate::apps::docker_home("/var/lib/docker"), None);
}

/// The name of the Smart Pool that has this home, also while its disks are away.
pub(crate) fn pool_of(name: &str) -> Result<Option<String>> {
    let Some(mount) = inventory::SMART.get() else {
        return Ok(None);
    };
    let store = Store::review(mount.clone())?;
    for pool in store.enrolled_pools()? {
        let layout = super::absence::known_layout(&store.journal, &pool);
        if let Ok(Some(layout)) = layout
            && layout.homes().any(|area| alias(&pool, area) == name)
        {
            return Ok(Some(layout.name.clone()));
        }
    }
    Ok(None)
}

/// An unclean process exit loses the in-memory gate. The service stop hook
/// drains only mounts with both the private Btrfs root and an exact alias.
pub fn cleanup() -> Result<()> {
    let mounts = fs::read_to_string("/proc/self/mountinfo").map_err(unavailable)?;
    let mut result = super::app_folders::cleanup();
    for path in mounts.lines().filter_map(workload_mount) {
        let alias = path
            .strip_prefix(&format!("{POOL_ROOT}/"))
            .ok_or_else(|| invalid("Invalid home"))?;
        let _guard = crate::apps::models::close(alias, alias);
        if let Err(e) = withdraw(path, false) {
            result = Err(e)
        }
    }
    result
}
pub(super) fn alias(pool: &str, area: &str) -> String {
    format!(
        "smart-{}",
        &records::digest(format!("{pool}/{area}").as_bytes())[..24]
    )
}

/// Prefer storage already in use. A cache on a parity area is not a mirror.
pub(super) fn restore_home(
    store: &Store,
    pool: &str,
    layout: &Layout,
    bytes: u64,
) -> Option<String> {
    let open = admitted();
    homes(store, pool, layout)
        .into_iter()
        .filter(|h| h.copies && pending(&h.name).is_none())
        .filter(|h| {
            matches!(
                headroom(
                    h,
                    layout,
                    writers::budget::Charge {
                        data: bytes,
                        ..RESERVE
                    },
                    0
                ),
                Ok(writers::Capacity::Ready | writers::Capacity::Grow(_))
            )
        })
        .min_by_key(|h| !open.contains_key(&h.name))
        .map(|h| h.name)
}

/// The initial free-space check runs before the normal growth monitor can
/// see the copy. Ask the same writers to make room for it.
pub(crate) fn make_room(name: &str, bytes: u64) -> Result<bool> {
    let home = active()
        .into_iter()
        .find(|h| h.name == name)
        .ok_or_else(|| invalid("missing app storage"))?;
    let mount = inventory::SMART
        .get()
        .ok_or_else(|| invalid("missing Smart Pool"))?;
    let mut store = Store::open_wait(mount.clone(), Duration::from_secs(20))?;
    let cohort =
        Cohort::lookup_home(&home.pool, &home.area).ok_or_else(|| invalid("missing writers"))?;
    let layout = cohort.validate(&store)?;
    let charge = writers::budget::Charge {
        data: bytes,
        ..RESERVE
    };
    match headroom(&home, &layout, charge, 0)? {
        writers::Capacity::Ready => Ok(true),
        writers::Capacity::Full => Ok(false),
        writers::Capacity::Grow(delta) => {
            cohort.extend(&mut store, &layout, delta, &BTreeMap::new())?;
            Ok(true)
        }
    }
}

pub(super) fn ready_beside(store: &Store, pool: &str, l: &Layout, source: &str) -> Result<bool> {
    let wanted = wanted(&store.journal)?;
    Ok(homes(store, pool, l).iter().all(|h| {
        !wanted.contains(&h.name)
            || l.home_uses(&h.area, |m| m == source)
            || Cohort::lookup_home(pool, &h.area).is_some_and(|c| c.hosts_workloads())
    }))
}

fn homes(store: &Store, pool: &str, l: &Layout) -> Vec<Home> {
    let mut result = Vec::new();
    for area in l
        .fast_mirrors
        .iter()
        .map(|m| &m.fs_uuid)
        .chain(l.areas.iter().map(|a| &a.fs_uuid))
    {
        if !writers::home_eligible(store, pool, l, area) {
            continue;
        }
        let kind = if l.fast_mirrors.iter().any(|m| m.fs_uuid == *area) {
            "Fast mirror"
        } else if writers::home_has_attached_cache(l, area) {
            "SSD cache"
        } else if l.areas.iter().any(|a| {
            // SMB admission also permits unprotected Fast stripes.
            a.fs_uuid == *area
                && matches!(a.preset, SmartPreset::Safe | SmartPreset::SuperSafe)
                && a.exclusive_folder.is_none()
        }) {
            "Mirror"
        } else {
            continue;
        };
        let Ok(root) = writers::home_mount_path(pool, l, area) else {
            continue;
        };
        result.push(Home {
            pool: pool.into(),
            area: area.clone(),
            name: alias(pool, area),
            label: format!("{} · {kind} · {}", l.name, &area[..8]),
            pool_name: l.name.clone(),
            protection: match l
                .areas
                .iter()
                .find(|a| a.fs_uuid == *area)
                .map(|a| &a.preset)
            {
                Some(SmartPreset::SuperSafe) => "superSafe",
                Some(SmartPreset::Safe) => "safe",
                Some(SmartPreset::Fast) => "fast",
                None => "fastMirror",
            },
            free: None,
            preferred: false,
            root,
            withdrawal: None,
            active: false,
            available: true,
            copies: kind == "Fast mirror"
                || l.areas.iter().any(|a| {
                    a.fs_uuid == *area
                        && matches!(a.preset, SmartPreset::Safe | SmartPreset::SuperSafe)
                }),
        });
    }
    result
}
pub(super) fn review_app_storage(store: &Store, pool: &str, l: &Layout) -> serde_json::Value {
    serde_json::json!(
        homes(store, pool, l)
            .into_iter()
            .filter_map(|home| {
                let active = Cohort::lookup_home(pool, &home.area)
                    .is_some_and(|cohort| cohort.hosts_workloads());
                let mut apps = BTreeSet::new();
                if mounted(&home.root, &home.area, 5).ok() == Some(true)
                    && let Ok(entries) = fs::read_dir(Path::new(&home.root).join(WORKLOADS))
                {
                    for entry in entries.flatten() {
                        let name = entry.file_name();
                        if let Some(app) = name.to_str().and_then(|name| name.strip_prefix("app-"))
                            && !app.is_empty()
                            && entry.file_type().is_ok_and(|kind| kind.is_dir())
                        {
                            apps.insert(app.to_owned());
                        }
                    }
                }
                (active || !apps.is_empty())
                    .then(|| serde_json::json!({"active": active, "apps": apps}))
            })
            .collect::<Vec<_>>()
    )
}

/// The VMs that deleting the pool takes with it, for its review.
pub(super) fn review_vms(
    store: &Store,
    state: &StateFiles,
    pool: &str,
    l: &Layout,
    plan: &mut serde_json::Value,
) -> Result<()> {
    let (mut vms, mut library, mut gone) = (BTreeSet::new(), false, Vec::new());
    for area in
        (l.fast_mirrors.iter().map(|m| &m.fs_uuid)).chain(l.areas.iter().map(|a| &a.fs_uuid))
    {
        gone.push(alias(pool, area));
        let root = writers::home_mount_path(pool, l, area)?;
        if !mounted(&root, area, 5)? {
            // A pool that can't be opened can still be deleted.
            plan["vmsUnreadable"] = true.into();
            continue;
        }
        let found = on_pool::in_folder(&Path::new(&root).join(WORKLOADS))?;
        vms.extend(found.vms);
        library |= found.library;
    }
    plan["vms"] = serde_json::json!(vms);
    if library {
        let (users, unknown) = on_pool::library_users(state, &gone, &waiting_in(store)?)?;
        plan["libraryVms"] = serde_json::json!(users);
        plan["libraryUnknown"] = unknown.into();
    }
    Ok(())
}
/// The VMs and apps that stop when a disk leaves, because it closes their home
/// or a folder they use for a moment.
pub(super) fn on_disk(
    state: &StateFiles,
    pool: &str,
    l: &Layout,
    disk: &str,
) -> (BTreeSet<String>, BTreeSet<String>) {
    let (mut vms, mut apps) = (BTreeSet::new(), BTreeSet::new());
    let installed = crate::apps::Apps::system(state.clone());
    let closed = |area: &str| l.local.damaged.contains(area);
    for area in l
        .homes()
        .filter(|area| !closed(area) && l.home_uses(area, |m| m == disk))
    {
        let folders: Vec<&str> = (l.folders.iter())
            .filter(|f| f.area == area && f.retained_until.is_none())
            .map(|f| f.id.as_str())
            .collect();
        apps.extend(installed.using_folders(&folders, None));
        if !Cohort::lookup_home(pool, area).is_some_and(|c| c.hosts_workloads()) {
            continue;
        }
        let own = alias(pool, area);
        let here = installed.installed().into_iter().map(|(app, _)| app);
        apps.extend(here.filter(|app| app.pool == own).map(|app| app.name));
        let root = writers::home_mount_path(pool, l, area).map(|r| Path::new(&r).join(WORKLOADS));
        let found = root.and_then(|root| on_pool::in_folder(&root));
        let found = found.map(|found| found.vms).unwrap_or_default();
        let runs = |vm: &String| crate::vms::guard::require_stopped(vm).is_err();
        vms.extend(found.into_iter().filter(runs));
    }
    (vms, apps)
}

/// Frees the names of the VMs of a pool that was deleted.
pub(super) fn forget_vms(state: &StateFiles, pool: &str, l: &Layout) {
    let mirrors = l.fast_mirrors.iter().map(|m| &m.fs_uuid);
    let areas = mirrors.chain(l.areas.iter().map(|a| &a.fs_uuid));
    let gone: BTreeSet<String> = areas.map(|area| alias(pool, area)).collect();
    on_pool::forget(state, |pool| gone.contains(pool));
}
fn directory(path: &str) -> Result<()> {
    if !Path::new(path).try_exists().map_err(unavailable)? {
        fs::create_dir(path).map_err(unavailable)?;
    }
    let m = fs::symlink_metadata(path).map_err(unavailable)?;
    require(
        m.is_dir() && m.uid() == 0 && m.mode() & 0o022 == 0,
        "unsafe workload root",
    )
}
impl Home {
    fn dest(&self) -> String {
        format!("{POOL_ROOT}/{}", self.name)
    }
    fn source(&self) -> String {
        format!("{}/{WORKLOADS}", self.root)
    }
    fn verified(&self) -> bool {
        let d = self.dest();
        mounted(&d, &self.area, 5).unwrap_or(false)
            && activation::option(&d, "rw").unwrap_or(false)
            && fs::symlink_metadata(&d).is_ok_and(|a| {
                fs::symlink_metadata(self.source()).is_ok_and(|b| {
                    a.is_dir() && b.is_dir() && a.dev() == b.dev() && a.ino() == b.ino()
                })
            })
    }
    fn publish(&self) -> Result<()> {
        require(
            mounted(&self.root, &self.area, 5)? && activation::option(&self.root, "rw")?,
            "home not writable",
        )?;
        let src = self.source();
        let dst = self.dest();
        directory(&src)?;
        let backups = format!("{src}/archives");
        if folders::identity(&backups)?.is_none() {
            command("btrfs", &["subvolume", "create", &backups])?;
            command("chmod", &["0700", &backups])?;
        }
        directory(POOL_ROOT)?;
        directory(&dst)?;
        if !mounted(&dst, &self.area, 5)? {
            require(
                fs::read_dir(&dst).map_err(unavailable)?.next().is_none(),
                "workload mount point occupied",
            )?;
            // Prevent Docker or a late task from falling through to the boot disk.
            command("chattr", &["+i", &dst])?;
            command("mount", &["-o", "bind,nodev,nosuid,exec", &src, &dst])?;
        }
        if !self.verified() {
            let _ = command("umount", &[&dst]);
            return Err(invalid("workload mount identity mismatch"));
        }
        Ok(())
    }
    fn managed(&self) -> ManagedPool {
        ManagedPool {
            name: self.name.clone(),
            kind: PoolKind::Btrfs,
            layout: if self.copies {
                PoolLayout::Mirror
            } else {
                PoolLayout::Single
            },
            disks: vec![],
            uuid: self.area.clone(),
            datasets: vec![format!("{}/archives", self.name)],
            array: None,
            encrypted: false,
            tpm_auto_unlock: false,
            pool_guid: String::new(),
            luks_members: vec![],
        }
    }
}
pub(crate) fn model_home(name: &str) -> Option<(String, bool)> {
    let homes = HOMES.lock().ok()?;
    let home = homes.get(name)?;
    (home.active && home.available).then(|| {
        (
            home.pool_name.clone(),
            home.protection.starts_with("fast") || home.label.contains(" · SSD cache · "),
        )
    })
}

fn active() -> Vec<Home> {
    HOMES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .values()
        .filter(|h| h.active)
        .cloned()
        .collect()
}

pub(crate) fn admitted() -> BTreeMap<String, String> {
    active()
        .into_iter()
        .filter(|h| h.verified())
        .map(|h| (h.name, h.pool))
        .collect()
}

const RESERVE: writers::budget::Charge = writers::budget::Charge {
    data: 64 << 20,
    metadata: 16 << 20,
    allocate: true,
    deletes: false,
};

fn validate(store: &Store, home: &Home, cohort: &Cohort) -> Result<()> {
    let layout = cohort.validate(store)?;
    require(
        headroom(home, &layout, RESERVE, 0)? == writers::Capacity::Ready,
        "insufficient workload headroom",
    )
}

/// The same for a home whose folders apps change. Tells whether they may go on.
pub(super) fn has_room(mount: super::IntentMount, pool: &str, area: &str) -> Result<bool> {
    const RESERVE: writers::budget::Charge = writers::budget::Charge {
        // More than one data chunk. A new one takes its whole size at once.
        data: 2 << 30,
        metadata: 64 << 20,
        allocate: true,
        deletes: false,
    };
    // Without writers the folder closes by itself.
    let Some(cohort) = Cohort::lookup_home(pool, area) else {
        return Ok(true);
    };
    if cohort.covers_apps() {
        return Ok(true);
    }
    let mut store = Store::open_wait(mount, Duration::from_secs(3))?;
    store.check_loss(pool)?;
    let layout = cohort.validate(&store)?;
    let assess = |charge, target| {
        writers::budget::assess(pool, &layout, area, charge, target, &BTreeMap::new())
    };
    // Apps write without asking, so stay well ahead of them.
    let target = 8 << 30;
    if assess(writers::recent::Recent::ahead(RESERVE), target)? == writers::Capacity::Ready {
        cohort.assessed_apps()?;
        return Ok(true);
    }
    match assess(RESERVE, target)? {
        writers::Capacity::Ready => Ok(true),
        writers::Capacity::Full => Ok(false),
        writers::Capacity::Grow(delta) => cohort
            .extend(&mut store, &layout, delta, &BTreeMap::new())
            .map(|_| true),
    }
}

fn headroom(
    home: &Home,
    layout: &Layout,
    charge: writers::budget::Charge,
    preferred: u64,
) -> Result<writers::Capacity> {
    writers::budget::assess(
        &home.pool,
        layout,
        &home.area,
        charge,
        preferred,
        &BTreeMap::new(),
    )
}

/// Extend the home ahead of its applications. They write without asking, so
/// keep the same distance from a full volume as SMB writers do.
fn keep_ahead(store: &mut Store, home: &Home, cohort: &Cohort) -> Result<()> {
    if cohort.validate(store).is_ok() && cohort.covers(RESERVE) {
        return Ok(());
    }
    if store.journal.still().is_err() {
        // Long writes are no fault of this home. The next round looks again.
        return Ok(());
    }
    let layout = cohort.validate(store)?;
    let target = writers::budget::Load::default().target()?;
    let ahead = writers::recent::Recent::ahead(RESERVE);
    if headroom(home, &layout, ahead, target)? == writers::Capacity::Ready {
        return cohort.assessed();
    }
    // Edits are paused, so no SMB write is in flight and nothing is held.
    if let Ok(writers::Capacity::Grow(delta)) = headroom(home, &layout, RESERVE, target)
        && let Err(e) = cohort.extend(store, &layout, delta, &BTreeMap::new())
    {
        tracing::warn!(name=%home.name, %e, "home not extended, trying again");
    }
    validate(store, home, cohort).or_else(|_| {
        // Btrfs reserves far more metadata than small writes need until they
        // are committed.
        std::fs::File::open(home.dest())
            .and_then(|dir| Ok(rustix::fs::syncfs(dir)?))
            .map_err(unavailable)?;
        validate(store, home, cohort)
    })
}

/// Docker and QEMU do not send SMB permits. Recheck their backing devices,
/// writer epoch and reserve independently of the member-loss watchdog.
pub fn watch(mount: super::IntentMount) {
    let retry: Vec<_> = HOMES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .values()
        .filter(|h| {
            h.withdrawal
                .as_ref()
                .is_some_and(|w| w.next <= Instant::now())
        })
        .cloned()
        .collect();
    for home in retry {
        // Never block the independent loss observer or queue behind a backup
        // while holding a gate or the storage transaction lock.
        if let Ok(_change) = crate::apps::backup::CHANGE.try_lock()
            && pending(&home.name).is_some()
        {
            match drain(&home, mount.clone()) {
                Ok(()) => super::readiness::refresh_soon(&mount),
                Err(e) => {
                    tracing::warn!(name=%home.name,%e,"Smart workload withdrawal pending");
                }
            }
        }
    }
    for home in active() {
        // Avoid racing a maintenance transaction. Its own admission gate handles
        // withdrawal, and the loss watcher runs independently of the Store lock.
        let Ok(mut store) = Store::until_change(mount.clone()) else {
            return;
        };
        let result = (|| {
            require(home.verified(), "workload mount changed")?;
            let cohort = Cohort::lookup_home(&home.pool, &home.area)
                .ok_or_else(|| invalid("writer missing"))?;
            keep_ahead(&mut store, &home, &cohort)
        })();
        // A disk that hasn't answered yet is no fault of this home.
        if let Err(e) = result
            && !super::parity::pending(&e)
        {
            tracing::error!(name=%home.name,%e,"Smart workload fenced");
            writers::cohort::fence_home(&home.pool, &home.area);
        }
    }
}

pub(crate) fn extend(pools: &mut Vec<ManagedPool>) {
    for h in active() {
        if !pools.iter().any(|p| p.name == h.name) && h.verified() {
            crate::apps::models::opened(&h.name);
            pools.push(h.managed())
        }
    }
}
pub(crate) fn pause(name: &str) -> Result<()> {
    let mount = inventory::SMART
        .get()
        .ok_or_else(|| invalid("Smart storage unavailable"))?;
    let home = HOMES
        .lock()
        .map_err(|_| invalid("workload registry unavailable"))?
        .get(name)
        .cloned()
        .ok_or_else(|| invalid("unknown home"))?;
    require(
        home.active || home.withdrawal.is_some(),
        "workload home already paused",
    )?;
    require(!super::replacing(&home.pool), super::POOL_BUSY)?;
    crate::cloud::cancel_home(name);
    crate::apps::backup::cancel_home(name);
    let _change = crate::apps::backup::CHANGE.blocking_lock();
    {
        let s = Store::open_wait(mount.clone(), Duration::from_secs(20))?;
        // An interrupted replacement goes on by itself and doesn't take CHANGE.
        let job = s.pending_job(&home.pool)?;
        require(
            !super::replacing(&home.pool) && !job.is_some_and(|job| job.native_replacement()),
            super::POOL_BUSY,
        )?;
        want(&s.journal, name, false)?;
    }
    if let Err(e) = drain(&home, mount.clone())
        && pending(name).is_none()
    {
        return Err(e);
    }
    super::readiness::refresh_soon(mount);
    Ok(())
}

fn drain(home: &Home, mount: super::IntentMount) -> Result<()> {
    let result = (|| {
        if let Some(c) = Cohort::lookup_home(&home.pool, &home.area)
            && (pending(&home.name).is_none() || !c.admitting())
        {
            require(c.close_admission()?, "writers still active")?;
            super::readiness::stop_area_folders(&home.pool, &home.area)?;
            let mut store = Store::open_wait(mount, Duration::from_secs(3))?;
            c.retire_home(&mut store)?;
        }
        require(!attached(&home.dest())?, "workload mount still present")?;
        Ok(())
    })();
    update(&home.name, |h| {
        if result.is_ok() {
            h.active = false;
            h.withdrawal = None;
        } else if let Some(w) = &mut h.withdrawal
            && w.next <= Instant::now()
        {
            w.retry("verifying");
        }
    });
    result
}
pub(crate) fn request(name: Option<&str>) -> Result<serde_json::Value> {
    let Some(mount) = inventory::SMART.get() else {
        return Ok(serde_json::json!([]));
    };
    // Someone waits for a named home. The plain list is only a refresh.
    let wait = Duration::from_secs(if name.is_some() { 20 } else { 3 });
    let mut store = Store::open_wait(mount.clone(), wait)?;
    let mut list = Vec::new();
    for pool in store.enrolled_pools()? {
        let Ok(layout) = store.verified_layout(&pool) else {
            continue;
        };
        // As during the replacement itself, leave these homes out of
        // both the list and requests by name, including automatic starts.
        let Ok(held) = super::topology::held_for_copy(&store, &pool, &layout) else {
            continue;
        };
        let mut choices = homes(&store, &pool, &layout);
        choices.retain(|h| !held.contains(&h.area));
        if choices.is_empty() {
            list.push(Home {
                pool: pool.clone(),
                area: String::new(),
                root: String::new(),
                name: pool.clone(),
                label: layout.name.clone(),
                pool_name: layout.name.clone(),
                protection: "",
                free: None,
                preferred: false,
                available: false,
                withdrawal: None,
                active: false,
                copies: false,
            });
        }
        for mut h in choices {
            h.withdrawal = pending(&h.name);
            if h.withdrawal.is_some() {
                h.available = false;
            }
            if name == Some(&h.name) {
                require(
                    h.withdrawal.is_none(),
                    "This folder is just being closed. Try again in a moment",
                )?;
                require(
                    !StateFiles::system()
                        .durable_checked()?
                        .pools
                        .iter()
                        .any(|p| p.name == h.name),
                    "pool name collision",
                )?;
                store.journal.admit()?;
                store.check_pool_admitted(&pool)?;
                store.check_home_loss(&pool, &layout, &h.area)?;
                let head = store
                    .history(&pool)?
                    .head
                    .ok_or_else(|| invalid("missing head"))?
                    .revision;
                let existing = Cohort::lookup_home(&pool, &h.area);
                let created = existing.is_none();
                let cohort = match existing {
                    Some(c) => c,
                    None => {
                        use writers::budget::Preparation;
                        require(!super::pool_held(&pool), "pool is busy")?;
                        writers::cohort::check_no_blocking_intent_jobs(&store, &pool, &h.area)?;
                        let Preparation::Ready(head) =
                            store.prepare_writers(&head, &h.area, RESERVE, 0, &BTreeMap::new())?
                        else {
                            return Err(invalid("insufficient workload headroom"));
                        };
                        store.begin_writers(&head, &h.area)?
                    }
                };
                let published = validate(&store, &h, &cohort).and_then(|_| {
                    cohort.attach_workloads(&h.name.clone(), || {
                        h.publish()?;
                        h.active = true;
                        HOMES
                            .lock()
                            .map_err(|_| invalid("workload registry unavailable"))?
                            .insert(h.name.clone(), h.clone());
                        Ok(())
                    })
                });
                if let Err(e) = published {
                    if created {
                        cohort.retire_home(&mut store)?;
                    }
                    return Err(e);
                }
                crate::apps::models::opened(&h.name);
                on_pool::adopt_library(&h.name);
                open_library(&h.dest());
                // The fence stops socket activation too. Only restore it after
                // publication, when consumers can validate the data root. The
                // store is held, and trouble with Docker leaves the home open.
                if crate::apps::Apps::docker_root()
                    .is_some_and(|p| p == format!("{}/docker", h.dest()))
                {
                    let (service, socket) = ("docker.service", "docker.socket");
                    let _ = command("systemctl", &["reset-failed", service, socket]);
                    let enabled = command("systemctl", &["is-enabled", service]).is_ok();
                    let unit = if enabled { service } else { socket };
                    if let Err(e) = command("systemctl", &["start", "--no-block", unit]) {
                        tracing::warn!(%e, "Docker did not start after its storage opened");
                    }
                }
                want(&store.journal, &h.name, true)?;
                ADMITTED
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(h.name.clone());
                return Ok(serde_json::json!(h));
            }
            h.active = HOMES
                .lock()
                .is_ok_and(|map| map.get(&h.name).is_some_and(|v| v.active))
                && h.verified();
            if h.active && h.available {
                h.free = rustix::fs::statvfs(h.root.as_str())
                    .ok()
                    .map(|s| s.f_bavail.saturating_mul(s.f_frsize));
            }
            list.push(h);
        }
    }
    require(name.is_none(), "Smart home unavailable or fenced")?;
    if let Ok(map) = HOMES.lock() {
        for h in map.values() {
            if !list.iter().any(|x| x.name == h.name) {
                let mut old = h.clone();
                old.active = false;
                old.available = false;
                list.push(old)
            }
        }
    }
    let mut best = BTreeMap::new();
    for h in list.iter_mut().filter(|h| h.active && h.available) {
        let candidate = best
            .entry((h.pool.clone(), h.protection))
            .or_insert((None, h.name.clone()));
        if h.free > candidate.0 {
            *candidate = (h.free, h.name.clone());
        }
    }
    for h in &mut list {
        h.preferred = best
            .get(&(h.pool.clone(), h.protection))
            .is_some_and(|(_, name)| *name == h.name);
    }
    Ok(serde_json::json!(list))
}

/// Called before retiring a writer epoch, including unplanned loss. Never
/// look up a cohort here as the registry and its gate may both be locked.
pub(super) fn fence(name: &str) -> bool {
    let mut home = None;
    update(name, |h| {
        h.active = false;
        h.withdrawal
            .get_or_insert_with(|| Withdrawal::new("closing"));
        home = Some(h.clone());
    });
    let Some(home) = home else {
        return true;
    };
    if home
        .withdrawal
        .as_ref()
        .is_some_and(|w| w.next > Instant::now())
    {
        return false;
    }
    let _models = crate::apps::models::close(name, name);
    let backup = crate::apps::backup::cancel_home(name) | crate::cloud::cancel_home(name);
    let result = withdraw(&home.dest(), backup);
    if let Err(e) = result {
        tracing::warn!(%name,%e,"Smart workload withdrawal pending");
        update(name, |h| {
            if let Some(w) = &mut h.withdrawal {
                w.retry(if backup { "backup" } else { "busy" })
            }
        });
        return false;
    }
    true
}
// A missed mount must not suppress the process sweep. Conversely, never
// remount or unmount a different filesystem that replaced the binding.
fn attachment(mounts: &str, dir: &str) -> Result<bool> {
    let mut hits = mounts
        .lines()
        .filter(|line| line.split_whitespace().nth(4) == Some(dir));
    let Some(line) = hits.next() else {
        return Ok(false);
    };
    require(
        hits.next().is_none() && workload_mount(line) == Some(dir),
        "workload mount changed",
    )?;
    Ok(true)
}
// Finds leaked Docker `overlay2` mounts strictly inside this workload home's Docker root so withdrawal can unmount them first.
fn docker_overlay_mounts(mounts: &str, dir: &str) -> Vec<String> {
    let Some(name) = dir
        .strip_prefix(POOL_ROOT)
        .and_then(|s| s.strip_prefix('/'))
    else {
        return Vec::new();
    };
    if !is_alias(name) {
        return Vec::new();
    }
    let docker_prefix = format!("{dir}/docker/");
    let mut found = Vec::new();
    for line in mounts.lines() {
        let Some((left, right)) = line.split_once(" - ") else {
            continue;
        };
        if !right.starts_with("overlay ") {
            continue;
        }
        let Some(mp) = left.split_whitespace().nth(4) else {
            continue;
        };
        if mp.contains('\\') {
            continue;
        }
        let Some(mut rel) = mp.strip_prefix(&docker_prefix) else {
            continue;
        };
        if let Some(after_engine) = rel.strip_prefix("engine-")
            && let Some((id, rest)) = after_engine.split_once('/')
            && id.len() == 48
            && id.bytes().all(|b| b.is_ascii_hexdigit())
        {
            rel = rest;
        }
        let Some(rest) = rel.strip_prefix("overlay2/") else {
            continue;
        };
        let Some(layer) = rest.strip_suffix("/merged") else {
            continue;
        };
        let hex = layer.strip_suffix("-init").unwrap_or(layer);
        if !hex.is_empty() && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            found.push(mp.to_owned());
        }
    }
    found.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
    found.dedup();
    found
}

fn attached(dir: &str) -> Result<bool> {
    attachment(
        &fs::read_to_string("/proc/self/mountinfo").map_err(unavailable)?,
        dir,
    )
}

fn detached(dir: &str, program: &str, args: &[&str]) -> Result<String> {
    super::linux::command_timeout_detached(
        &format!("{dir}-{program}-{}", super::nonce()?),
        program,
        args,
        Duration::from_secs(20),
    )
}

fn virsh(dir: &str, args: &[&str]) -> Result<String> {
    let all = [&["-c", "qemu:///system"][..], args].concat();
    detached(dir, "virsh", &all)
}

/// The VMs that run with a disk or an image in this home.
fn running_vms(dir: &str) -> Result<BTreeSet<String>> {
    let inside = |vm: &&str| {
        enzimos_server_vms::names::valid_vm_name(vm)
            && virsh(dir, &["domblklist", vm]).is_ok_and(|s| s.contains(&format!("{dir}/")))
    };
    let names = virsh(dir, &["list", "--name"])?;
    Ok(names.lines().filter(inside).map(str::to_owned).collect())
}

const LIBRARY_UNIT: &str = r"srv-vm\x2dlibrary.mount";

fn owns_library(dir: &str) -> bool {
    let source = format!("What={dir}/vm-library");
    fs::read_to_string(format!("/etc/systemd/system/{LIBRARY_UNIT}"))
        .is_ok_and(|unit| unit.lines().any(|line| line == source))
}

fn library_mounted() -> Result<bool> {
    Ok(fs::read_to_string("/proc/self/mountinfo")
        .map_err(unavailable)?
        .lines()
        .any(|line| line.split_whitespace().nth(4) == Some(LIBRARY_PATH)))
}

fn open_library(dir: &str) {
    if owns_library(dir)
        && matches!(library_mounted(), Ok(false))
        && let Err(e) = command("systemctl", &["start", "--no-block", LIBRARY_UNIT])
    {
        tracing::warn!(%e, "The VM image library did not open with its storage");
    }
}

fn release_library(dir: &str) -> Result<()> {
    if !owns_library(dir) || !library_mounted()? {
        return Ok(());
    }
    let source = fs::symlink_metadata(format!("{dir}/vm-library")).map_err(unavailable)?;
    let mounted = fs::symlink_metadata(LIBRARY_PATH).map_err(unavailable)?;
    require(
        source.is_dir() && source.dev() == mounted.dev() && source.ino() == mounted.ino(),
        "VM library mount changed",
    )?;
    // A guest on another pool can still hold an ISO on this one.
    let prefix = format!("{LIBRARY_PATH}/");
    for vm in virsh(dir, &["list", "--name"])
        .unwrap_or_default()
        .lines()
        .filter(|vm| enzimos_server_vms::names::valid_vm_name(vm))
    {
        for line in virsh(dir, &["domblklist", vm, "--details"])?.lines() {
            let mut fields = line.split_whitespace();
            if let (Some("file"), Some("cdrom"), Some(target), Some(path)) =
                (fields.next(), fields.next(), fields.next(), fields.next())
                && path.starts_with(&prefix)
            {
                virsh(
                    dir,
                    &["change-media", vm, target, "--eject", "--live", "--force"],
                )?;
            }
        }
    }
    detached(dir, "umount", &[LIBRARY_PATH])?;
    require(!library_mounted()?, "VM library still mounted")
}

fn withdraw(dir: &str, backup: bool) -> Result<()> {
    let custom = crate::apps::custom::storage_guard();
    let command = |program: &str, args: &[&str]| detached(dir, program, args);

    let docker_stopped = || -> Result<bool> {
        Ok(matches!(
            command(
                "systemctl",
                &[
                    "show",
                    "--property=ActiveState",
                    "--value",
                    "docker.service"
                ],
            )?
            .trim(),
            "inactive" | "failed"
        ))
    };
    for vm in running_vms(dir).unwrap_or_default() {
        virsh(dir, &["destroy", &vm])?;
    }
    if crate::apps::Apps::docker_root().is_some_and(|d| d == format!("{dir}/docker")) {
        // At shutdown systemd completes these jobs only after this service.
        command(
            "systemctl",
            &["stop", "--no-block", "docker.socket", "docker.service"],
        )?;
        let start = Instant::now();
        while !docker_stopped()? {
            require(
                start.elapsed() < Duration::from_secs(20),
                "Docker is still stopping",
            )?;
            std::thread::sleep(Duration::from_millis(100));
        }
        if let Ok(mounts) = fs::read_to_string("/proc/self/mountinfo") {
            for mp in docker_overlay_mounts(&mounts, dir) {
                tracing::warn!(dir, mount = %mp, "Unmounting leaked Docker overlay mount during workload withdrawal");
                if let Err(e) = command("umount", &[&mp]) {
                    tracing::warn!(dir, mount = %mp, %e, "Failed to unmount leaked Docker overlay mount");
                }
            }
        }
    } else if Path::new("/run/docker.sock").exists() {
        // Other changes wait meanwhile, also for a Docker that hangs.
        let docker = |args: &[&str]| -> Result<Option<String>> {
            if docker_stopped()? {
                return Ok(None);
            }
            let limit = ["--kill-after=1s", "15s", "docker"];
            match command("timeout", &[&limit, args].concat()) {
                Err(_) if docker_stopped()? => Ok(None),
                result => result.map(Some),
            }
        };
        let ids = docker(&["ps", "-q"])?.unwrap_or_default();
        for id in ids
            .lines()
            .filter(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_hexdigit()))
        {
            let Some(mounts) = docker(&["inspect", "--format", "{{json .Mounts}}", id])? else {
                break;
            };
            if mounts.contains(&format!("{dir}/")) && docker(&["stop", "-t", "2", id])?.is_none() {
                break;
            }
        }
    }
    require(!backup, "waiting for backup files to close")?;
    let _custom = custom?;
    // The library bind keeps the missing device open even after the home unmounts.
    release_library(dir)?;
    if !attached(dir)? {
        return Ok(());
    }

    if !activation::option(dir, "ro")? {
        command("mount", &["-o", "remount,bind,ro", dir])?;
    }
    command("umount", &[dir])?;
    require(!attached(dir)?, "workload mount still present")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn smb_editable_stripes_are_never_workload_mirrors() {
        let (_dir, store, pool, mut layout, _, _) = super::super::tests::setup();
        let choices = homes(&store, &pool, &layout);
        assert_eq!(choices.len(), 1);
        assert!(choices[0].label.contains(" · Mirror · "));
        assert_eq!(choices[0].managed().layout, PoolLayout::Mirror);
        layout.areas[0].preset = SmartPreset::Fast;
        assert!(writers::eligible(&layout, &layout.areas[0]));
        assert!(homes(&store, &pool, &layout).is_empty());
    }

    #[test]
    fn workload_identity_is_stable_and_bound_to_both_owners() {
        let name = alias("pool", "area");
        assert!(crate::storage::valid_name(&name));
        assert_eq!(name, alias("pool", "area"));
        assert_ne!(name, alias("other", "area"));
        assert_ne!(name, alias("pool", "other"));
        assert!(crate::storage::shares::valid_dataset(&format!(
            "{name}/archives"
        )));
    }
    #[test]
    fn cleanup_requires_both_private_root_and_exact_alias() {
        let dst = format!("{POOL_ROOT}/{}", alias("one", "home"));
        let row = format!("50 49 0:200 /.server-workloads {dst} rw - btrfs /dev/md127 rw");
        assert_eq!(workload_mount(&row), Some(dst.as_str()));
        assert!(attachment(&row, &dst).unwrap());
        assert!(!attachment("", &dst).unwrap());
        assert!(attachment(&format!("{row}\n{row}"), &dst).is_err());
        assert!(attachment(&row.replace("btrfs", "ext4"), &dst).is_err());
        for invalid in [
            row.replace("/.server-workloads", "/"),
            row.replace("btrfs", "ext4"),
            row.replace(&dst, &format!("{dst}/vms")),
            row.replace(&dst, "/srv/pools/smart-photos"),
            row.replace(&dst, "/srv/pools/data"),
        ] {
            assert_eq!(workload_mount(&invalid), None);
        }
    }
    #[test]
    fn docker_overlay_mounts_scopes_strictly_to_workload_docker_root() {
        let dst = format!("{POOL_ROOT}/{}", alias("one", "home"));
        let other = format!("{POOL_ROOT}/{}", alias("two", "other"));
        let engine = "a".repeat(48);
        let mounts = [
            format!("90 50 0:210 / {dst}/docker/overlay2/58f83153abcdef01/merged rw - overlay overlay rw"),
            format!("91 50 0:211 / {dst}/docker/overlay2/58f83153abcdef01-init/merged rw - overlay overlay rw"),
            format!("92 50 0:212 / {dst}/docker/engine-{engine}/overlay2/deadbeef01/merged rw - overlay overlay rw"),
            // Must be ignored: different workload home, classic pool, non-overlay fs, non-merged path, bad layer id, escaped space
            format!("93 50 0:213 / {other}/docker/overlay2/58f83153abcdef01/merged rw - overlay overlay rw"),
            "94 50 0:214 / /srv/pools/tank/docker/overlay2/58f83153abcdef01/merged rw - overlay overlay rw".to_owned(),
            format!("95 50 0:215 / {dst}/docker/overlay2/58f83153abcdef01/merged rw - btrfs /dev/md127 rw"),
            format!("96 50 0:216 / {dst}/docker/overlay2/58f83153abcdef01/diff rw - overlay overlay rw"),
            format!("97 50 0:217 / {dst}/docker/overlay2/../escaped/merged rw - overlay overlay rw"),
            format!("98 50 0:218 / {dst}/docker/overlay2/not-hex/merged rw - overlay overlay rw"),
            format!("99 50 0:219 / {dst}/docker/overlay2/58f83153\\040bad/merged rw - overlay overlay rw"),
        ]
        .join("\n");
        let found = docker_overlay_mounts(&mounts, &dst);
        assert_eq!(
            found,
            vec![
                format!("{dst}/docker/engine-{engine}/overlay2/deadbeef01/merged"),
                format!("{dst}/docker/overlay2/58f83153abcdef01-init/merged"),
                format!("{dst}/docker/overlay2/58f83153abcdef01/merged"),
            ]
        );
        assert!(docker_overlay_mounts(&mounts, "/srv/pools/tank").is_empty());
        assert!(docker_overlay_mounts(&mounts, "/srv/pools/smart-photos").is_empty());
    }

    #[test]
    fn projection_stays_private_and_never_admits_a_plain_directory() {
        let home = Home {
            copies: true,
            pool: "pool".into(),
            area: "area".into(),
            name: alias("pool", "area"),
            root: String::new(),
            label: "example".into(),
            pool_name: "example".into(),
            protection: "",
            free: None,
            preferred: false,
            withdrawal: None,
            active: true,
            available: true,
        };
        assert!(!home.verified());
        let pool = home.managed();
        assert_eq!(pool.kind, PoolKind::Btrfs);
        assert!(pool.disks.is_empty());
        assert_eq!(pool.datasets, [format!("{}/archives", home.name)]);
    }
}
