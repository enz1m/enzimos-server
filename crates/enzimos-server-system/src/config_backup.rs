//! The root service's part of a configuration backup: storage settings, the UPS, the time zone,
//! installed apps' choices and the numeric ids that files on the pools are owned by. The API
//! encrypts it with the owner's passphrase together with its own part.

use std::collections::{BTreeMap, BTreeSet};

use enzimos_server_protocol::{PoolKind, ShareGroup};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::apps::{Apps, Installed};
use crate::operation::Refusal;
use crate::provider::{ProgressFn, Provider, RunFuture};
use crate::storage::access::check_entries;
use crate::storage::mirror;
use crate::storage::pool_crypto::{self, LuksDevice};
use crate::storage::set_aside::{self, SetAside};
use crate::storage::state::{
    Durable, LuksMember, ManagedPool, PowerSettings, ShareConfig, StateFiles,
};
use crate::storage::{
    CACHE_FILE, POOL_ROOT, export_pool, groups, run, shares, try_run, valid_name,
};
use crate::ups;
use crate::ups::write_private;
use std::path::Path;

pub const VERSION: u64 = 2;
/// The first released one. Every version from it on must stay readable for
/// good: a backup can be the only copy of the settings.
const OLDEST: u64 = 2;
/// The system accounts whose ids files on the pools carry.
const SYSTEM_IDS: &[(&str, bool)] = &[
    (shares::GROUP, true),
    (shares::GUEST, false),
    ("enzimos-apps", false),
];
const USER_IDS: std::ops::RangeInclusive<u64> = 20000..=29999;
const JOURNAL: &str = "/var/lib/enzimos-server-system/restore.json";

#[cfg(test)]
thread_local! {
    static TEST_JOURNAL: std::cell::RefCell<Option<std::path::PathBuf>> = const { std::cell::RefCell::new(None) };
}

fn journal_path() -> std::path::PathBuf {
    #[cfg(test)]
    if let Some(dir) = TEST_JOURNAL.with(|d| d.borrow().clone()) {
        return dir.join("restore.json");
    }
    std::path::PathBuf::from(JOURNAL)
}

fn apps_path() -> std::path::PathBuf {
    let mut p = journal_path().into_os_string();
    p.push(".apps");
    p.into()
}
/// The setup code the API shows on the local console until setup is done. The setup grant is
/// root's: the code lives here, and the console gets only a copy to show. Once `setup-closed`
/// exists the grant is gone for good, whatever anything writes into the console folder.
const GRANT_DIR: &str = "/var/lib/enzimos-server-system";
const SETUP_CODE: &str = "setup-code";
const SETUP_CLOSED: &str = "setup-closed";
const SETUP_DISPLAY: &str = "/run/enzimos-server-console/setup-token";

fn bad(what: impl Into<String>) -> Refusal {
    Refusal("backup-invalid", what.into())
}

pub(crate) fn accounts(passwd: &str) -> Vec<(String, u32)> {
    passwd
        .lines()
        .filter_map(|l| {
            let f: Vec<&str> = l.split(':').collect();
            (f.len() >= 7 && f[4] == shares::COMMENT)
                .then(|| Some((f[0].to_owned(), f[2].parse().ok()?)))
                .flatten()
        })
        .collect()
}

fn getent(db: &str, key: &str) -> Option<(String, u32, String)> {
    let line = try_run("getent", &[db, key])?;
    let f: Vec<&str> = line.trim().split(':').collect();
    Some((
        f.first()?.to_string(),
        f.get(2)?.parse().ok()?,
        f.get(4).unwrap_or(&"").to_string(),
    ))
}

fn id_of(name: &str, group: bool) -> Option<u32> {
    getent(if group { "group" } else { "passwd" }, name).map(|(_, id, _)| id)
}

/// The root service's part of a new backup. It holds secrets (the network UPS's password, app
/// secrets), so it only ever leaves through the API, which encrypts it.
pub fn export(state: &StateFiles, apps: &Apps, ups: &ups::Store) -> Result<Value, Refusal> {
    let mut durable = state.durable_checked()?;
    durable.smart_tests.clear();
    let passwd = std::fs::read_to_string("/etc/passwd")
        .map_err(|_| Refusal("state-unreadable", "Cannot read server accounts".into()))?;
    let users: Vec<Value> = accounts(&passwd)
        .into_iter()
        .map(|(name, uid)| json!({ "name": name, "uid": uid }))
        .collect();
    let ids: BTreeMap<&str, u32> = SYSTEM_IDS
        .iter()
        .filter_map(|(name, group)| Some((*name, id_of(name, *group)?)))
        .collect();
    let guids: BTreeMap<String, String> = durable
        .pools
        .iter()
        .filter(|p| p.kind == PoolKind::Zfs)
        .filter_map(|p| {
            let guid = try_run("zpool", &["get", "-H", "-o", "value", "guid", &p.name])?;
            Some((p.name.clone(), guid.trim().to_owned()))
        })
        .collect();
    let apps: Vec<Value> = apps
        .installation_records()?
        .into_iter()
        .map(|installed| json!({ "id": installed.id, "name": installed.name, "installed": installed }))
        .collect();
    let ups = ups
        .read_checked()
        .map_err(|_| Refusal("state-unreadable", "Cannot read UPS settings".into()))?;
    Ok(json!({
        "version": VERSION,
        "storage": durable,
        "smartPools": crate::storage::smart_pools::backup::settings()?,
        "guids": guids,
        "ups": ups,
        "timeZone": crate::timezone::name(),
        "users": users,
        "ids": ids,
        "apps": apps,
    }))
}

#[test]
fn export_never_silently_omits_pools_or_installations() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let storage = StateFiles::new(root.join("storage"), root.join("runtime"));
    let apps = Apps {
        state: root.into(),
        storage: storage.clone(),
    };
    let ups = ups::Store::at(&root.join("ups"));
    let backup = || export(&storage, &apps, &ups);
    assert_eq!(backup().unwrap()["apps"], json!([]));
    let app = root.join("installed/notes");
    std::fs::create_dir_all(&app).unwrap();
    std::fs::write(app.join("install.json"), b"{").unwrap();
    assert_eq!(backup().unwrap_err().0, "state-unreadable");
    let record = json!({"id":"notes","name":"Notes","version":"1","sha256":"","pool":"tank",
        "dataset":"tank/app-notes","dataPath":"","storage":{},"shares":{},"gpu":false,"secrets":{}});
    std::fs::write(app.join("install.json"), record.to_string()).unwrap();
    assert_eq!(backup().unwrap()["apps"][0]["id"], "notes");
    std::fs::write(root.join("storage"), b"{").unwrap();
    assert_eq!(backup().unwrap_err().0, "state-unreadable");
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PoolState {
    Found,
    /// Its disks are connected, but it was last used by another system (the
    /// old system disk): importing it needs the owner's approval.
    OtherSystem,
    Imported,
    /// It comes back closed, until the owner enters its key.
    Locked,
    /// Encrypted disks are connected that may be its own. Only its key can tell.
    NeedsKey,
    Missing,
    Conflict,
    Array,
}

/// What the connected disks hold.
#[derive(Debug, Default)]
pub struct Connected {
    /// The open ZFS pools: name and GUID.
    pub imported: Vec<(String, String)>,
    pub scanned: Vec<crate::storage::import::ScannedPool>,
    pub luks: Vec<LuksDevice>,
}

impl Connected {
    fn look(saved: &Durable) -> Self {
        let imported = try_run("zpool", &["list", "-H", "-o", "name,guid"])
            .unwrap_or_default()
            .lines()
            .filter_map(|l| {
                l.split_once('\t')
                    .map(|(n, g)| (n.to_owned(), g.trim().to_owned()))
            })
            .collect();
        let scanned = try_run("zpool", &["import", "-d", "/dev/disk/by-id"])
            .map(|o| crate::storage::import::parse_zpool_scan(&o))
            .unwrap_or_default();
        let wanted = |p: &ManagedPool| p.kind == PoolKind::Btrfs && p.encrypted;
        Self {
            imported,
            scanned,
            luks: if saved.pools.iter().any(wanted) {
                pool_crypto::luks_devices()
            } else {
                Vec::new()
            },
        }
    }

    fn with_luks(&self, uuid: &str) -> Vec<&LuksDevice> {
        self.luks.iter().filter(|l| l.uuid == uuid).collect()
    }

    /// Gives a saved pool's members the names their disks have now.
    fn rename_members(&self, pool: &mut ManagedPool) {
        for member in &mut pool.luks_members {
            if let [now] = self.with_luks(&member.luks_uuid)[..] {
                crate::storage::replace::replace_member_id(&mut pool.disks, &member.id, &now.disk);
                member.id.clone_from(&now.disk);
                member.by_id.clone_from(&now.path);
            }
        }
    }
}

fn locked_state(pool: &ManagedPool, connected: &Connected, saved: &[ManagedPool]) -> PoolState {
    let copies = |m: &LuksMember| connected.with_luks(&m.luks_uuid).len();
    let known = |l: &LuksDevice| {
        let mut members = saved.iter().flat_map(|p| &p.luks_members);
        members.any(|m| m.luks_uuid == l.uuid)
    };
    if pool.luks_members.iter().any(|m| copies(m) > 1) {
        PoolState::NeedsKey
    } else if pool.luks_members.iter().any(|m| copies(m) == 1) {
        PoolState::Locked
    } else if connected.luks.iter().any(|l| !known(l)) {
        PoolState::NeedsKey
    } else {
        PoolState::Missing
    }
}

pub fn pool_state(
    pool: &ManagedPool,
    guid: Option<&str>,
    connected: &Connected,
    saved: &[ManagedPool],
) -> PoolState {
    let Connected {
        imported, scanned, ..
    } = connected;
    match pool.kind {
        PoolKind::Array => PoolState::Array,
        PoolKind::Btrfs if pool.encrypted => locked_state(pool, connected, saved),
        PoolKind::Btrfs => {
            let found = !pool.uuid.is_empty()
                && pool.uuid.len() <= 64
                && pool.uuid.chars().all(|c| c.is_ascii_hexdigit() || c == '-')
                && try_run("blkid", &["-U", &pool.uuid]).is_some_and(|dev| {
                    try_run("blkid", &["-o", "value", "-s", "TYPE", dev.trim()])
                        .is_some_and(|t| t.trim() == "btrfs")
                });
            if found {
                PoolState::Found
            } else {
                PoolState::Missing
            }
        }
        PoolKind::Zfs => {
            let Some(guid) = guid else {
                return PoolState::Missing;
            };
            if let Some((_, g)) = imported.iter().find(|(n, _)| *n == pool.name) {
                return if g == guid {
                    PoolState::Imported
                } else {
                    PoolState::Conflict
                };
            }
            match scanned.iter().find(|s| s.guid == guid) {
                Some(s) if s.status.contains("another system") => PoolState::OtherSystem,
                Some(_) if pool.encrypted => PoolState::Locked,
                Some(_) => PoolState::Found,
                None if scanned.iter().any(|s| s.name == pool.name) => PoolState::Conflict,
                None => PoolState::Missing,
            }
        }
    }
}

fn pool_of(dataset: &str) -> &str {
    dataset.split('/').next().unwrap_or_default()
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Plan {
    pub time_zone: Option<String>,
    pub users: Vec<(String, u32)>,
    pub ids: BTreeMap<String, u32>,
    /// Pools to bring back, with their GUID (ZFS) and whether importing
    /// needs force (last used by another system, approved by the owner).
    pub pools: Vec<(ManagedPool, String, bool)>,
    pub durable: Durable,
    pub ups: ups::Settings,
    pub apps: Vec<Installed>,
    pub apps_waiting: Vec<String>,
    pub left_out: Vec<(String, PoolState)>,
    /// Pools that come back, but whose disks only their key can tell for certain.
    pub needs_key: Vec<String>,
}

/// The ZFS pools' GUIDs. One that was closed during the backup has only its own record.
fn saved_guids(bundle: &Value, saved: &Durable) -> BTreeMap<String, String> {
    let mut guids: BTreeMap<String, String> =
        serde_json::from_value(bundle["guids"].clone()).unwrap_or_default();
    for pool in saved.pools.iter().filter(|p| !p.pool_guid.is_empty()) {
        guids
            .entry(pool.name.clone())
            .or_insert_with(|| pool.pool_guid.clone());
    }
    guids
}

fn check_share(
    s: &ShareConfig,
    users: &[String],
    known: &[ShareGroup],
) -> Result<ShareConfig, Refusal> {
    if !crate::storage::shares::valid_share_name(&s.name) {
        return Err(bad(format!("share {:?} has no valid name", s.name)));
    }
    if crate::apps::boundary::reserved(&s.source)
        || !shares::valid_dataset(&s.source)
        || s.source
            .split('/')
            .any(|c| c.is_empty() || c == "." || c == "..")
    {
        return Err(bad(format!("share {}: not a dataset", s.name)));
    }
    let path = format!("{POOL_ROOT}/{}", s.source);
    if s.path != path {
        return Err(bad(format!(
            "share {}: its folder is not its dataset",
            s.name
        )));
    }
    let access = shares::parse_access(&json!({ "access": s.access }))?;
    if let Some(stranger) = access.iter().find(|a| !users.contains(&a.user)) {
        return Err(bad(format!(
            "share {}: {} is not an account in the backup",
            s.name, stranger.user
        )));
    }
    let groups = shares::parse_groups(&json!({ "groups": s.groups }), &[], known)?;
    let nfs = shares::parse_nfs(&json!({ "nfs": s.nfs }))?;
    check_entries(s.guest, &access, &groups, nfs.as_ref(), Some(s))?;
    Ok(ShareConfig {
        name: s.name.clone(),
        path,
        source: s.source.clone(),
        read_only: s.read_only,
        access,
        groups,
        nfs,
        time_machine: shares::parse_time_machine(&json!({ "timeMachine": s.time_machine }))?,
        previous_versions: s.previous_versions,
        recycle_days: s.recycle_days,
        guest: shares::parse_guest(&json!({ "guest": s.guest }))?,
        folder: s.folder,
    })
}

fn check_groups(saved: &[ShareGroup], users: &[String]) -> Result<Vec<ShareGroup>, Refusal> {
    for (i, group) in saved.iter().enumerate() {
        if !groups::valid_group_id(&group.id)
            || saved[..i].iter().any(|g| g.id == group.id)
            || group.members.iter().any(|m| !users.contains(m))
        {
            return Err(bad(format!("group {:?} is not valid", group.name)));
        }
        groups::check(group, saved)?;
    }
    Ok(saved.to_vec())
}

/// Checks the whole bundle against this system without changing anything.
/// `approve` names pools last used by another system that may be imported.
pub fn preflight(apps: &Apps, bundle: &Value, approve: &[String]) -> Result<Plan, Refusal> {
    match bundle["version"].as_u64() {
        Some(OLDEST..=VERSION) => {}
        Some(n) if n > VERSION => {
            return Err(Refusal(
                "backup-newer",
                enzimos_server_vms::backup::NEWER.into(),
            ));
        }
        _ => return Err(bad("this backup has an unknown format")),
    }
    let saved: Durable = serde_json::from_value(bundle["storage"].clone())
        .map_err(|e| bad(format!("storage settings: {e}")))?;
    let guids = saved_guids(bundle, &saved);

    let mut problems = Vec::new();
    let mut users: Vec<(String, u32)> = Vec::new();
    for u in bundle["users"].as_array().into_iter().flatten() {
        let name = u["name"].as_str().unwrap_or_default();
        let uid = u["uid"].as_u64().unwrap_or(0);
        if !shares::valid_user(name) || !USER_IDS.contains(&uid) {
            return Err(bad(format!(
                "account {name:?} has an id outside the server's range"
            )));
        }
        if users.iter().any(|(n, i)| n == name || u64::from(*i) == uid) {
            return Err(bad(format!("account {name} is listed twice")));
        }
        let uid = uid as u32;
        if let Some((_, id, comment)) = getent("passwd", name)
            && (id != uid || comment != shares::COMMENT)
        {
            problems.push(format!("{name} is already an account here with another id"));
        }
        if let Some((other, ..)) = getent("passwd", &uid.to_string())
            && other != name
        {
            problems.push(format!("{name}'s id {uid} belongs to {other} here"));
        }
        users.push((name.to_owned(), uid));
    }
    let mut ids = BTreeMap::new();
    for (name, group) in SYSTEM_IDS {
        let Some(old) = bundle["ids"][*name].as_u64() else {
            continue;
        };
        if !(100..=60000).contains(&old) {
            return Err(bad(format!("{name} has an id outside the system range")));
        }
        let old = old as u32;
        if id_of(name, *group) != Some(old) {
            let db = if *group { "group" } else { "passwd" };
            if let Some((other, ..)) = getent(db, &old.to_string()) {
                problems.push(format!("{name}'s id {old} belongs to {other} here"));
            }
        }
        ids.insert((*name).to_owned(), old);
    }
    if !problems.is_empty() {
        return Err(Refusal("ownership-conflict", problems.join("; ")));
    }
    let names: Vec<String> = users
        .iter()
        .map(|(n, _)| n.clone())
        .chain([shares::GUEST.to_owned()])
        .collect();

    let connected = Connected::look(&saved);
    let mut plan = Plan::default();
    for pool in &saved.pools {
        if !valid_name(&pool.name) {
            return Err(bad(format!("pool {:?} has no valid name", pool.name)));
        }
        if pool
            .datasets
            .iter()
            .any(|d| !shares::valid_dataset(d) || pool_of(d) != pool.name)
        {
            return Err(bad(format!(
                "pool {} lists a dataset that isn't on it",
                pool.name
            )));
        }
        let guid = guids.get(&pool.name).map(String::as_str);
        if guid.is_some_and(|g| g.is_empty() || !g.chars().all(|c| c.is_ascii_digit())) {
            return Err(bad(format!("pool {} has no valid GUID", pool.name)));
        }
        let found = pool_state(pool, guid, &connected, &saved.pools);
        match found {
            PoolState::Found | PoolState::Imported | PoolState::Locked | PoolState::NeedsKey => {
                if found == PoolState::NeedsKey {
                    plan.needs_key.push(pool.name.clone());
                }
                let mut pool = pool.clone();
                connected.rename_members(&mut pool);
                plan.pools
                    .push((pool, guid.unwrap_or_default().to_owned(), false));
            }
            PoolState::OtherSystem if approve.contains(&pool.name) => {
                plan.pools
                    .push((pool.clone(), guid.unwrap_or_default().to_owned(), true));
            }
            PoolState::Conflict => {
                return Err(Refusal(
                    "pool-conflict",
                    format!(
                        "a different pool called {} is here; disconnect it first",
                        pool.name
                    ),
                ));
            }
            other => plan.left_out.push((pool.name.clone(), other)),
        }
    }
    let restored: Vec<&str> = plan.pools.iter().map(|(p, ..)| p.name.as_str()).collect();
    let on = |dataset: &str| restored.contains(&pool_of(dataset));

    let mut durable = Durable {
        pools: plan.pools.iter().map(|(p, ..)| p.clone()).collect(),
        groups: check_groups(&saved.groups, &names)?,
        retired_uid: saved.retired_uid,
        foreign: saved
            .foreign
            .iter()
            .filter(|p| restored.contains(&p.as_str()))
            .cloned()
            .collect(),
        ..Durable::default()
    };
    for share in &saved.shares {
        let checked = check_share(share, &names, &durable.groups)?;
        if on(&checked.source) {
            shares::check_free(&StateFiles::system(), &checked.name)?;
            durable.shares.push(checked);
        }
    }
    for (dataset, policy) in &saved.snapshot_policies {
        if !shares::valid_dataset(dataset) {
            return Err(bad(format!("snapshot schedule for {dataset:?}")));
        }
        if on(dataset) {
            durable.snapshot_policies.insert(dataset.clone(), *policy);
        }
    }
    for (key, policy) in &saved.smart_snapshot_policies {
        crate::storage::smart_pools::schedule::check(policy).map_err(|e| bad(e.1))?;
        durable.smart_snapshot_policies.insert(key.clone(), *policy);
        durable.restored_snapshot_policies.insert(key.clone());
    }
    for (key, record) in &saved.checks {
        let (pool, kind) = key.split_once('/').unwrap_or_default();
        if !valid_name(pool) || !["scrub", "sync", "scrub-parity", "balance"].contains(&kind) {
            continue;
        }
        if restored.contains(&pool) {
            durable.checks.insert(key.clone(), record.clone());
        }
    }
    if let Some(dataset) = &saved.backups {
        if !shares::valid_dataset(dataset) {
            return Err(bad("the device backups' dataset"));
        }
        durable.backups = on(dataset).then(|| dataset.clone());
    }
    durable.smart =
        crate::storage::smart::parse_settings(&serde_json::to_value(&saved.smart).expect("json"))?;
    durable.power =
        crate::power_settings::parse(&serde_json::to_value(&saved.power).expect("json"))?;
    let _: &PowerSettings = &durable.power;
    plan.durable = durable;

    let saved_ups: ups::Settings =
        serde_json::from_value(bundle["ups"].clone()).unwrap_or_default();
    let mut params = serde_json::to_value(&saved_ups).expect("json");
    params["password"] = Value::String(saved_ups.password.clone());
    plan.ups = ups::parse(&params, &ups::Settings::default())?;

    if let Some(zone) = bundle["timeZone"].as_str() {
        plan.time_zone = (crate::timezone::plausible(zone)
            && crate::timezone::available().iter().any(|z| z == zone))
        .then(|| zone.to_owned());
    }

    for entry in bundle["apps"].as_array().into_iter().flatten() {
        let installed = backed_app(entry)?;
        if !valid_name(&installed.id) || apps.entry(&installed.id).is_err() {
            plan.apps_waiting.push(installed.name.clone());
            continue;
        }
        let shares_ok = installed
            .shares
            .values()
            .all(|s| plan.durable.shares.iter().any(|d| &d.name == s));
        if restored.contains(&installed.pool.as_str()) && shares_ok {
            plan.apps.push(installed);
        } else {
            plan.apps_waiting.push(installed.name.clone());
        }
    }
    plan.users = users;
    plan.ids = ids;
    Ok(plan)
}

/// A backed-up app's choices, and nothing else: the pool, the shares it uses, GPU, web port and
/// secrets. Its folders, dataset, template and Compose file come from this server and the
/// catalogue when it is installed again, never from the backup.
pub fn backed_app(entry: &Value) -> Result<Installed, Refusal> {
    let installed: Installed = serde_json::from_value(entry["installed"].clone())
        .map_err(|e| bad(format!("an app: {e}")))?;
    Ok(Installed {
        backup_id: None,
        storage: BTreeMap::new(),
        dataset: String::new(),
        data_path: String::new(),
        sha256: String::new(),
        ..installed
    })
}

pub fn summary(plan: &Plan) -> Value {
    json!({
        "pools": plan.pools.iter().map(|(p, ..)| &p.name).collect::<Vec<_>>(),
        "leftOut": plan.left_out.iter().map(|(n, s)| json!({ "name": n, "state": s })).collect::<Vec<_>>(),
        "shares": plan.durable.shares.iter().map(|s| &s.name).collect::<Vec<_>>(),
        "apps": plan.apps.iter().map(|a| &a.name).collect::<Vec<_>>(),
        "appsWaiting": plan.apps_waiting,
    })
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Journal {
    /// The SHA-256 of the backup's root part.
    pub id: String,
    /// `storage` once pools and settings are in, `finished` once shares and apps are started.
    pub phase: String,
    pub report: Value,
    /// Per app: `queued`, `running` or `failed: …`.
    pub apps: BTreeMap<String, String>,
    /// Restored pools that still wait for their key.
    pub locked: BTreeSet<String>,
}

/// The restore journal. One that exists but can't be read stands for an
/// unfinished restore (`unreadable`), never for none.
fn journal() -> Option<Journal> {
    match std::fs::read(journal_path()) {
        Ok(bytes) => Some(serde_json::from_slice(&bytes).unwrap_or_else(|_| Journal {
            id: String::new(),
            phase: "unreadable".into(),
            report: Value::Null,
            apps: BTreeMap::new(),
            locked: BTreeSet::new(),
        })),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(_) => Some(Journal {
            id: String::new(),
            phase: "unreadable".into(),
            report: Value::Null,
            apps: BTreeMap::new(),
            locked: BTreeSet::new(),
        }),
    }
}

/// Writes the journal so a power cut leaves the old one or the new one.
fn save_journal(j: &Journal) -> Result<(), Refusal> {
    use std::io::Write;
    let path = journal_path();
    let tmp = path.with_extension("new");
    let fail = |e: std::io::Error| Refusal("state-write-failed", format!("restore journal: {e}"));
    let mut file = std::fs::File::create(&tmp).map_err(fail)?;
    file.write_all(&serde_json::to_vec_pretty(j).expect("json"))
        .and_then(|()| file.sync_all())
        .map_err(fail)?;
    std::fs::rename(&tmp, &path).map_err(fail)?;
    if let Some(dir) = path.parent() {
        std::fs::File::open(dir)
            .and_then(|d| d.sync_all())
            .map_err(fail)?;
    }
    Ok(())
}

/// Whether a first setup may go ahead: not while a restore is unfinished,
/// which would leave its pools and logins without their accounts. The
/// restore goes on with the same backup, or is discarded on purpose.
fn setup_allowed(journal: Option<&Journal>) -> Result<(), Refusal> {
    match journal {
        Some(j) if j.phase != "finished" => Err(Refusal(
            "restore-interrupted",
            "a settings restore didn't finish: restore the same backup again, or discard it to set up afresh".into(),
        )),
        _ => Ok(()),
    }
}

/// Who may change the server's setup now, at root, whatever the API remembers: a restore running
/// (from before its first check to its end, so a restarted API can't start a setup beside it), or
/// a first setup about to commit its administrator (for [`SETUP_HOLD_SECONDS`], or until setup
/// closes).
#[derive(Debug, Default)]
struct Gate {
    restoring: bool,
    setup_until: i64,
}

static GATE: std::sync::Mutex<Gate> = std::sync::Mutex::new(Gate {
    restoring: false,
    setup_until: 0,
});

/// How long a first setup holds off a restore after asking to begin.
const SETUP_HOLD_SECONDS: i64 = 120;

impl Gate {
    fn start_restore(&mut self, now: i64) -> Result<(), Refusal> {
        if self.restoring {
            return Err(Refusal(
                "restore-running",
                "a settings backup is being restored".into(),
            ));
        }
        if self.setup_until > now {
            return Err(Refusal(
                "setup-running",
                "the server is being set up".into(),
            ));
        }
        self.restoring = true;
        Ok(())
    }

    fn start_setup(&mut self, journal: Option<&Journal>, now: i64) -> Result<(), Refusal> {
        if self.restoring {
            return Err(Refusal(
                "restore-running",
                "a settings backup is being restored".into(),
            ));
        }
        setup_allowed(journal)?;
        self.setup_until = now + SETUP_HOLD_SECONDS;
        Ok(())
    }

    fn may_discard(&self) -> Result<(), Refusal> {
        if self.restoring {
            return Err(Refusal(
                "restore-running",
                "a settings backup is being restored".into(),
            ));
        }
        Ok(())
    }
}

fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

struct Restoring;

impl Restoring {
    fn enter() -> Result<Self, Refusal> {
        GATE.lock().expect("gate").start_restore(unix_now())?;
        Ok(Self)
    }
}

impl Drop for Restoring {
    fn drop(&mut self) {
        GATE.lock().expect("gate").restoring = false;
    }
}

/// Asked by the API right before it commits the first administrator.
pub fn begin_setup() -> Result<(), Refusal> {
    GATE.lock()
        .expect("gate")
        .start_setup(journal().as_ref(), unix_now())
}

/// `{code}`: discards a restore that didn't finish, with the console's
/// setup code. Its pools stay; its shares are turned off first, so nothing
/// is shared before an administrator exists to choose what is.
pub fn abandon_restore(state: &StateFiles, code: &str) -> Result<(), Refusal> {
    check_setup_code(code)?;
    let gate = GATE.lock().expect("gate");
    gate.may_discard()?;
    discard_unfinished(state)?;
    shares::apply_removal(state)
}

fn discard_unfinished(state: &StateFiles) -> Result<(), Refusal> {
    match journal() {
        Some(j) if j.phase != "finished" => {}
        _ => return Err(Refusal("not-found", "no restore is waiting".into())),
    }
    state.update_durable(|s| {
        s.shares.clear();
        s.groups.clear();
        Ok(())
    })?;
    for path in [journal_path(), apps_path()] {
        match std::fs::remove_file(&path) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(Refusal("state-write-failed", e.to_string())),
        }
    }
    Ok(())
}

/// The setup code proves the request comes from someone setting up this
/// server at its console, not from anything that merely runs as the API.
pub fn check_setup_code(code: &str) -> Result<(), Refusal> {
    check_setup_code_in(Path::new(GRANT_DIR), code)
}

fn check_setup_code_in(dir: &Path, code: &str) -> Result<(), Refusal> {
    let closed = || Refusal("already-set-up", "this server is already set up".into());
    if dir.join(SETUP_CLOSED).exists() {
        return Err(closed());
    }
    let expected = std::fs::read_to_string(dir.join(SETUP_CODE)).map_err(|_| closed())?;
    let (a, b) = (expected.trim().as_bytes(), code.trim().as_bytes());
    if a.is_empty()
        || a.len() != b.len()
        || a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) != 0
    {
        return Err(Refusal("forbidden", "wrong setup code".into()));
    }
    Ok(())
}

/// At start: while setup is open, a code (12 digits in groups of four) for
/// the console to show; once closed, nothing.
pub fn open_setup_grant() {
    if let Err(e) = open_setup_grant_in(Path::new(GRANT_DIR), Path::new(SETUP_DISPLAY)) {
        tracing::warn!(error = %e.1, "setup code not prepared");
    }
}

fn open_setup_grant_in(dir: &Path, display: &Path) -> Result<(), Refusal> {
    if dir.join(SETUP_CLOSED).exists() {
        let _ = std::fs::remove_file(dir.join(SETUP_CODE));
        let _ = std::fs::remove_file(display);
        return Ok(());
    }
    let code = match std::fs::read_to_string(dir.join(SETUP_CODE)) {
        Ok(code) if !code.trim().is_empty() => code.trim().to_owned(),
        _ => {
            let mut bytes = [0u8; 8];
            std::fs::File::open("/dev/urandom")
                .and_then(|mut f| std::io::Read::read_exact(&mut f, &mut bytes))
                .map_err(|e| Refusal("internal", e.to_string()))?;
            let digits = format!("{:012}", u64::from_le_bytes(bytes) % 1_000_000_000_000);
            let code = format!("{}-{}-{}", &digits[..4], &digits[4..8], &digits[8..]);
            write_private(&dir.join(SETUP_CODE), format!("{code}\n").as_bytes(), 0o600)?;
            code
        }
    };
    // The console's copy: readable by the console and the API, which shows
    // and checks it for ordinary setup. Root never reads it back. The folder
    // is the API's, so the file is made new and never through a link.
    write_display(display, &code)
}

fn write_display(display: &Path, code: &str) -> Result<(), Refusal> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let fail =
        |e: std::io::Error| Refusal("state-write-failed", format!("{}: {e}", display.display()));
    match std::fs::remove_file(display) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(fail(e)),
    }
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o640)
        .custom_flags(libc::O_NOFOLLOW)
        .open(display)
        .map_err(fail)?;
    file.write_all(format!("{code}\n").as_bytes())
        .map_err(fail)?;
    let owner = nix::unistd::User::from_name("enzimos-server")
        .ok()
        .flatten()
        .map(|u| u.uid);
    let group = nix::unistd::Group::from_name("enzimos-console")
        .ok()
        .flatten()
        .map(|g| g.gid);
    if owner.is_some() || group.is_some() {
        nix::unistd::fchown(&file, owner, group).map_err(|e| fail(e.into()))?;
    }
    Ok(())
}

/// Ends setup for good: after the first administrator exists or a backup
/// is restored. Only ever narrows what anyone may do, so any caller may.
pub fn close_setup() -> Result<(), Refusal> {
    close_setup_in(Path::new(GRANT_DIR), Path::new(SETUP_DISPLAY))?;
    GATE.lock().expect("gate").setup_until = 0;
    Ok(())
}

fn close_setup_in(dir: &Path, display: &Path) -> Result<(), Refusal> {
    write_private(&dir.join(SETUP_CLOSED), b"", 0o600)?;
    let _ = std::fs::remove_file(dir.join(SETUP_CODE));
    let _ = std::fs::remove_file(display);
    Ok(())
}

pub fn bundle_id(bundle: &Value) -> String {
    Sha256::digest(bundle.to_string().as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Imports a ZFS pool by GUID without mounting, checks where its datasets
/// would mount, then mounts those that belong in its folder. Returns the others.
fn import_zfs(
    pool: &ManagedPool,
    guid: &str,
    force: bool,
    backups: Option<&str>,
) -> Result<Vec<SetAside>, Refusal> {
    let imported = try_run("zpool", &["get", "-H", "-o", "value", "guid", &pool.name]);
    match imported {
        Some(g) if g.trim() == guid => {}
        Some(_) => {
            return Err(Refusal(
                "pool-conflict",
                format!("a different pool called {} is here", pool.name),
            ));
        }
        None => {
            // The next start opens it only once every dataset outside its folder stays closed.
            let mut args = vec![
                "import",
                "-d",
                "/dev/disk/by-id",
                "-N",
                "-o",
                "cachefile=none",
            ];
            if force {
                args.push("-f");
            }
            args.extend([guid, pool.name.as_str()]);
            run("import-failed", "zpool", &args)?;
        }
    }
    let outside = set_aside::mount_others(&pool.name, backups, false).and_then(|outside| {
        run("import-failed", "zpool", &["set", CACHE_FILE, &pool.name])?;
        Ok(outside)
    });
    if outside.is_err() {
        let _ = export_pool("internal", &pool.name);
    }
    outside
}

/// Validate the whole bundle before applying it. Journal storage before restored accounts
/// allow [`finish`] to publish shares and restart apps.
pub fn restore(
    state: &StateFiles,
    apps: &Apps,
    ups_store: &ups::Store,
    bundle: &Value,
    code: &str,
    approve: &[String],
) -> Result<Value, Refusal> {
    let _running = Restoring::enter()?;
    check_setup_code(code)?;
    let api = bundle["apiSha256"].as_str().unwrap_or_default();
    if api.len() != 64 || !api.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(bad("the backup's account part isn't bound to it"));
    }
    let id = bundle_id(bundle);
    if let Some(report) = resume_point(journal().as_ref(), &id, {
        let now = state.durable();
        now.pools.is_empty() && now.shares.is_empty()
    })? {
        return Ok(report);
    }
    let plan = preflight(apps, bundle, approve)?;
    // Recorded before anything changes, so a cut leaves a restore to resume
    // rather than a half-set-up server that refuses it.
    if journal().is_none() {
        save_journal(&Journal {
            id: id.clone(),
            phase: "started".into(),
            report: Value::Null,
            apps: BTreeMap::new(),
            locked: BTreeSet::new(),
        })?;
    }
    let mut notes = Vec::new();
    for (name, group) in SYSTEM_IDS {
        if let Some(old) = plan.ids.get(*name)
            && id_of(name, *group) != Some(*old)
        {
            let (tool, flag) = if *group {
                ("groupmod", "-g")
            } else {
                ("usermod", "-u")
            };
            run("ownership-conflict", tool, &[flag, &old.to_string(), name])?;
        }
    }
    for (name, uid) in &plan.users {
        if id_of(name, false).is_none() {
            shares::add_user(name, Some(*uid), shares::FIRST_UID)?;
        }
    }
    if let Some(zone) = &plan.time_zone {
        let _ = crate::timezone::set(zone);
    }
    let mut restored = Vec::new();
    let mut failed = Vec::new();
    let mut closed = Vec::new();
    let mut locked = BTreeSet::new();
    let mut outside = Vec::new();
    let mut durable = plan.durable.clone();
    for (pool, guid, force) in &plan.pools {
        let done = match pool.kind {
            PoolKind::Zfs => import_zfs(pool, guid, *force, plan.durable.backups.as_deref())
                .map(|found| outside.extend(found)),
            PoolKind::Btrfs => {
                let opened = mirror::mount_restored(state, &mut pool.clone(), &mut durable);
                if matches!(opened, Ok(true)) {
                    notes.push(format!(
                        "pool {}: a disk was replaced since the backup; it uses the disks with its newest data",
                        pool.name
                    ));
                }
                if opened.is_err() {
                    closed.push(pool.name.clone());
                }
                opened.map(|_| ())
            }
            PoolKind::Array => continue,
        };
        match done {
            Ok(()) if pool.encrypted && !pool_crypto::is_unlocked(pool) => {
                closed.push(pool.name.clone());
                locked.insert(pool.name.clone());
            }
            Ok(()) => restored.push(pool.name.clone()),
            Err(e) if e.0 == mirror::LOCKED => {
                locked.insert(pool.name.clone());
            }
            Err(e) => failed.push(json!({ "name": pool.name, "why": e.1 })),
        }
    }
    let kept = [restored.as_slice(), closed.as_slice()].concat();
    let on = |d: &str| kept.iter().any(|p| p == pool_of(d));
    durable.pools.retain(|p| kept.contains(&p.name));
    durable.shares.retain(|s| on(&s.source));
    // A share goes on the network only from its own dataset, mounted where
    // it belongs: not from a locked dataset's empty folder or a stand-in.
    let pools = durable.pools.clone();
    let foreign = durable.foreign.clone();
    durable.shares.retain(|s| {
        if closed.iter().any(|p| p == pool_of(&s.source)) {
            return true;
        }
        let place = format!("{POOL_ROOT}/{}", s.source);
        let here = crate::storage::mounted_exactly_in(&pools, &s.source, &place)
            || s.folder && foreign.contains(pool_of(&s.source)) && shares::is_open_folder(&place);
        if !here {
            notes.push(format!(
                "share {} wasn't restored: {} isn't mounted (locked or missing)",
                s.name, s.source
            ));
        }
        here
    });
    let held = crate::storage::smart_pools::names::hold()?;
    durable
        .shares
        .retain(|s| match shares::check_free(state, &s.name) {
            Ok(()) => true,
            Err(e) => {
                notes.push(format!("share {} wasn't restored: {}", s.name, e.1));
                false
            }
        });
    durable.snapshot_policies.retain(|d, _| on(d));
    durable.checks.retain(|k, _| on(k));
    durable.backups = durable.backups.filter(|d| on(d));
    // Stage the selected apps before their settings can refer to them.
    let staged: Vec<&Installed> = plan
        .apps
        .iter()
        .filter(|a| kept.contains(&a.pool))
        .collect();
    write_private(
        &apps_path(),
        &serde_json::to_vec(&staged).expect("json"),
        0o600,
    )?;
    state.update_durable(|s| {
        let retired = s.retired_uid.max(durable.retired_uid);
        *s = durable.clone();
        s.retired_uid = retired;
        Ok(())
    })?;
    drop(held);
    if let Err(e) = crate::power_settings::apply_button(&durable.power.button) {
        notes.push(format!("power button: {}", e.1));
    }
    crate::power_settings::apply_spin_down(state, true);
    let mut ups_settings = plan.ups.clone();
    ups_settings.monitor_password = String::new();
    ups_settings.share_password = String::new();
    if let Err(e) = ups::restore(ups_store, ups_settings) {
        notes.push(format!("UPS: {}", e.1));
    }
    let apps_now: Vec<&Installed> = plan
        .apps
        .iter()
        .filter(|a| kept.contains(&a.pool))
        .collect();
    let mut waiting = plan.apps_waiting.clone();
    waiting.extend(
        plan.apps
            .iter()
            .filter(|a| !kept.contains(&a.pool))
            .map(|a| a.name.clone()),
    );
    let report = json!({
        "pools": restored,
        "locked": locked.iter().map(|name| {
            let state = if plan.needs_key.contains(name) { PoolState::NeedsKey } else { PoolState::Locked };
            json!({ "name": name, "state": state })
        }).collect::<Vec<_>>(),
        "missing": plan.left_out.iter().map(|(n, s)| json!({ "name": n, "why": s })).chain(failed).collect::<Vec<_>>(),
        "shares": durable.shares.len(),
        "apps": apps_now.iter().map(|a| &a.name).collect::<Vec<_>>(),
        "appsWaiting": waiting,
        "ups": plan.ups.mode,
        "notes": notes,
        "outside": outside,
    });
    save_journal(&Journal {
        id,
        phase: "storage".into(),
        report: report.clone(),
        apps: apps_now
            .iter()
            .map(|a| {
                let waits = locked.contains(&a.pool).then(|| failed_locked(&a.pool));
                (a.id.clone(), waits.unwrap_or_else(|| "queued".to_owned()))
            })
            .collect(),
        locked,
    })?;
    Ok(report)
}

/// The second phase, once the API holds the accounts and their share
/// passwords: shares go on the network, device backups are checked, and the
/// apps install again in the background, each recorded as it goes.
pub fn finish(state: &StateFiles, apps: &Apps, id: &str) -> Result<Value, Refusal> {
    let mut j = journal().ok_or_else(|| Refusal("not-found", "no restore is waiting".into()))?;
    if j.id != id {
        return Err(Refusal(
            "restore-running",
            "another restore was started on this server".into(),
        ));
    }
    if j.phase == "started" {
        return Err(Refusal(
            "restore-running",
            "the restore's storage phase hasn't finished; restore the backup again".into(),
        ));
    }
    if j.phase == "finished" {
        reinstall_in_background(apps)?;
        return Ok(json!({ "apps": j.apps }));
    }
    shares::apply(state)?;
    let mut notes: Vec<String> = Vec::new();
    if let Some(dataset) = state.durable().backups
        && !j.locked.contains(pool_of(&dataset))
        && let Err(e) = crate::storage::backups::restore_mount(state, &dataset)
    {
        notes.push(format!("device backups: {}", e.1));
        let _ = state.update_durable(|s| {
            s.backups = None;
            Ok(())
        });
    }
    j.phase = "finished".into();
    save_journal(&j)?;
    close_setup()?;
    reinstall_in_background(apps)?;
    Ok(json!({ "apps": j.apps, "notes": notes }))
}

fn failed_locked(pool: &str) -> String {
    format!("failed: pool-locked: {pool} is locked")
}

/// Goes on with what a restored pool held back until its key came: the VM library, the device
/// backups and its apps.
pub fn pool_unlocked(state: &StateFiles, apps: &Apps, pool: &str) {
    let Some(mut j) = journal().filter(|j| j.phase == "finished" && j.locked.contains(pool)) else {
        return;
    };
    crate::vms::on_pool::adopt_library(pool);
    if let Some(dataset) = state.durable().backups
        && pool_of(&dataset) == pool
        && let Err(e) = crate::storage::backups::restore_mount(state, &dataset)
    {
        tracing::error!(pool, error = %e.1, "the device backups of a restored pool stay off");
    }
    j.locked.remove(pool);
    let waits = failed_locked(pool);
    for status in j.apps.values_mut().filter(|s| **s == waits) {
        *status = "queued".into();
    }
    if let Err(e) = save_journal(&j).and_then(|()| reinstall_in_background(apps)) {
        tracing::error!(pool, error = %e.1, "restored apps not resumed");
    }
}

/// Where a restore of the backup `id` starts: `Some(report)` when its storage phase is already
/// done, `None` to run it (again: every step can repeat). Refused for another backup, or a fresh
/// restore onto a server that already has storage.
fn resume_point(
    journal: Option<&Journal>,
    id: &str,
    empty: bool,
) -> Result<Option<Value>, Refusal> {
    match journal {
        Some(j) if j.id != id => Err(Refusal(
            "restore-running",
            "another restore was started on this server".into(),
        )),
        Some(j) if j.phase != "started" => Ok(Some(j.report.clone())),
        Some(_) => Ok(None),
        None if !empty => Err(Refusal(
            "restore-storage-exists",
            "this server already has pools or shares".into(),
        )),
        None => Ok(None),
    }
}

/// At start, from the restore journal: whether shares go on the network,
/// and whether apps a finished restore still has waiting go on.
fn start_plan(journal: Option<&Journal>) -> (bool, bool) {
    match journal {
        Some(j) if j.phase != "finished" => (false, false),
        Some(_) => (true, true),
        None => (true, false),
    }
}

/// At start: the setup grant, and shares go on the network only once no
/// restore is half done; apps a finished restore still has waiting go on.
pub fn on_start(state: &StateFiles, apps: &Apps) {
    open_setup_grant();
    let journal = journal();
    let (publish, resume) = start_plan(journal.as_ref());
    if !publish {
        tracing::warn!("a settings restore didn't finish; shares stay off until it does");
        return;
    }
    if resume && let Err(e) = reinstall_in_background(apps) {
        tracing::error!(error = %e.1, "restored apps not resumed");
    }
    if let Err(e) = shares::apply(state) {
        tracing::error!(error = %e.1, "cannot apply the share configuration");
    }
}

/// How a restored app's failure is recorded: `failed: CODE: message`, the
/// code for a short reason, the message for the details.
fn failed(e: &Refusal) -> String {
    format!("failed: {}: {}", e.0, e.1)
}

/// `app-restore-retry`: `{id}`. Installs a restored app whose install failed
/// again, with the data its folder kept, and records the outcome.
pub struct RestoreRetry(pub Apps);

impl Provider for RestoreRetry {
    fn name(&self) -> &'static str {
        "app-restore-retry"
    }

    fn plan(&self, params: &Value) -> Result<Value, Refusal> {
        let id = crate::storage::param_str(params, "id")?;
        let (backed, status) = retry_target(id)?;
        if !status.starts_with("failed") {
            return Err(Refusal(
                "request-invalid",
                format!("{} isn't waiting for another try", backed.name),
            ));
        }
        Ok(json!({
            "id": id,
            "name": backed.name,
            "dataset": backed.dataset,
            "keepsData": true,
            "stepIds": ["app-dataset", "app-pull", "app-start", "app-health"],
        }))
    }

    fn run(&self, plan: Value, progress: ProgressFn) -> RunFuture {
        let apps = self.0.clone();
        Box::pin(async move {
            tokio::task::spawn_blocking(move || {
                use std::sync::atomic::Ordering;
                let id = crate::storage::param_str(&plan, "id")?.to_owned();
                let (backed, _) = retry_target(&id)?;
                if REINSTALLING.swap(true, Ordering::SeqCst) {
                    return Err(Refusal(
                        "restore-running",
                        "the restored apps are still being installed".into(),
                    ));
                }
                let record = |outcome: String| {
                    if let Some(mut j) = journal() {
                        j.apps.insert(id.clone(), outcome);
                        let _ = save_journal(&j);
                    }
                };
                record("queued".into());
                progress("app-pull");
                let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    crate::apps::reinstall(&apps, &backed)
                }));
                REINSTALLING.store(false, Ordering::SeqCst);
                match outcome {
                    Ok(Ok(v)) => {
                        record("running".into());
                        Ok(v)
                    }
                    Ok(Err(e)) => {
                        record(failed(&e));
                        Err(e)
                    }
                    Err(_) => {
                        let e = Refusal("internal", "the install stopped unexpectedly".into());
                        record(failed(&e));
                        Err(e)
                    }
                }
            })
            .await
            .map_err(|e| Refusal("internal", e.to_string()))?
        })
    }
}

fn retry_target(id: &str) -> Result<(Installed, String), Refusal> {
    let status = journal()
        .and_then(|j| j.apps.get(id).cloned())
        .ok_or_else(|| Refusal("not-found", format!("{id} wasn't restored from a backup")))?;
    let backed: Vec<Installed> = std::fs::read(apps_path())
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default();
    let app = backed
        .into_iter()
        .find(|a| a.id == id)
        .ok_or_else(|| Refusal("not-found", format!("{id} wasn't restored from a backup")))?;
    Ok((app, status))
}

static REINSTALLING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Installs the backed-up apps the journal still has waiting, one after
/// another, on the runtime's blocking pool: installing pulls images through
/// the runtime. Each outcome goes to the journal, a panic included.
fn reinstall_in_background(apps: &Apps) -> Result<(), Refusal> {
    use std::sync::atomic::Ordering;
    let runtime = tokio::runtime::Handle::try_current()
        .map_err(|e| Refusal("internal", format!("no runtime for the app installs: {e}")))?;
    if REINSTALLING.swap(true, Ordering::SeqCst) {
        return Ok(());
    }
    let backed: Vec<Installed> = std::fs::read(apps_path())
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default();
    let apps = apps.clone();
    runtime.spawn_blocking(move || {
        crate::apps::guard_host_ports(&apps);
        for app in backed {
            let waiting =
                journal().is_some_and(|j| j.apps.get(&app.id).is_none_or(|s| s == "queued"));
            if !waiting {
                continue;
            }
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                crate::apps::reinstall(&apps, &app)
            }));
            let outcome = match outcome {
                Ok(Ok(_)) => "running".to_owned(),
                Ok(Err(e)) => failed(&e),
                Err(_) => "failed: internal: the install stopped unexpectedly".to_owned(),
            };
            tracing::info!(app = %app.id, %outcome, "restored app");
            if let Some(mut j) = journal() {
                j.apps.insert(app.id.clone(), outcome);
                let _ = save_journal(&j);
            }
        }
        REINSTALLING.store(false, Ordering::SeqCst);
    });
    Ok(())
}

/// `restore-status`: each restored app's progress.
pub struct StatusQuery;

impl crate::query::Query for StatusQuery {
    fn name(&self) -> &'static str {
        "restore-status"
    }

    fn run(&self, _params: &Value) -> Result<Value, Refusal> {
        Ok(journal().map_or(Value::Null, |j| json!({ "phase": j.phase, "apps": j.apps })))
    }
}

/// `restore-check`: `{bundle, code}`. What a backup would restore here, and
/// each pool's state, changing nothing.
pub struct CheckQuery(pub Apps);

impl crate::query::Query for CheckQuery {
    fn name(&self) -> &'static str {
        "restore-check"
    }

    fn run(&self, params: &Value) -> Result<Value, Refusal> {
        check_setup_code(params["code"].as_str().unwrap_or_default())?;
        let bundle = &params["bundle"];
        let plan = preflight(&self.0, bundle, &[])?;
        let saved: Durable = serde_json::from_value(bundle["storage"].clone()).unwrap_or_default();
        let guids = saved_guids(bundle, &saved);
        let connected = Connected::look(&saved);
        let states: serde_json::Map<String, Value> = saved
            .pools
            .iter()
            .map(|p| {
                let s = pool_state(
                    p,
                    guids.get(&p.name).map(String::as_str),
                    &connected,
                    &saved.pools,
                );
                (p.name.clone(), serde_json::to_value(s).expect("json"))
            })
            .collect();
        let mut out = summary(&plan);
        out["poolStates"] = Value::Object(states);
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cut_off_restore_resumes_and_publishes_nothing_early() {
        let j = |id: &str, phase: &str| Journal {
            id: id.into(),
            phase: phase.into(),
            report: json!({"pools": ["tank"]}),
            ..Journal::default()
        };
        // Cut off after the journal but before the storage was written, or after: the same backup
        // runs its storage phase again, even though the server now has pools.
        assert_eq!(
            resume_point(Some(&j("a", "started")), "a", false).unwrap(),
            None
        );
        assert_eq!(
            resume_point(Some(&j("a", "storage")), "a", false).unwrap(),
            Some(json!({"pools": ["tank"]}))
        );
        assert_eq!(
            resume_point(Some(&j("a", "started")), "b", true)
                .unwrap_err()
                .0,
            "restore-running"
        );
        assert_eq!(
            resume_point(None, "a", false).unwrap_err().0,
            "restore-storage-exists"
        );
        assert_eq!(resume_point(None, "a", true).unwrap(), None);
        // A restart keeps shares off the network until the restore is done,
        // then resumes its apps.
        assert_eq!(start_plan(Some(&j("a", "started"))), (false, false));
        assert_eq!(start_plan(Some(&j("a", "storage"))), (false, false));
        assert_eq!(start_plan(Some(&j("a", "finished"))), (true, true));
        assert_eq!(start_plan(None), (true, false));
    }

    #[test]
    fn root_serializes_setup_and_restore_until_timeout() {
        let dir = tempfile::tempdir().unwrap();
        TEST_JOURNAL.with(|d| *d.borrow_mut() = Some(dir.path().to_owned()));
        assert!(setup_allowed(journal().as_ref()).is_ok());
        for phase in ["started", "storage"] {
            save_journal(&Journal {
                id: "r1".into(),
                phase: phase.into(),
                report: Value::Null,
                ..Journal::default()
            })
            .unwrap();
            assert_eq!(
                setup_allowed(journal().as_ref()).unwrap_err().0,
                "restore-interrupted"
            );
            assert_eq!(
                resume_point(journal().as_ref(), "r1", false).map(|r| r.is_some()),
                Ok(phase == "storage")
            );
        }
        std::fs::write(journal_path(), b"{not json").unwrap();
        assert_eq!(journal().unwrap().phase, "unreadable");
        assert!(setup_allowed(journal().as_ref()).is_err());
        save_journal(&Journal {
            id: "r1".into(),
            phase: "finished".into(),
            report: Value::Null,
            apps: BTreeMap::new(),
            locked: BTreeSet::new(),
        })
        .unwrap();
        assert!(setup_allowed(journal().as_ref()).is_ok());
        TEST_JOURNAL.with(|d| *d.borrow_mut() = None);
        {
            let mut gate = Gate::default();
            gate.start_restore(100).unwrap();
            assert_eq!(
                gate.start_setup(None, 101).unwrap_err().0,
                "restore-running"
            );
            assert_eq!(gate.may_discard().unwrap_err().0, "restore-running");
            assert!(gate.start_restore(101).is_err());
            gate.restoring = false;
            gate.start_setup(None, 200).unwrap();
            assert_eq!(gate.start_restore(201).unwrap_err().0, "setup-running");
            assert!(gate.start_restore(200 + SETUP_HOLD_SECONDS).is_ok());
        }
    }

    #[test]
    fn a_discarded_restore_shares_nothing() {
        let dir = tempfile::tempdir().unwrap();
        TEST_JOURNAL.with(|d| *d.borrow_mut() = Some(dir.path().to_owned()));
        let state = StateFiles::new(dir.path().join("storage.json"), dir.path().join("run.json"));
        state
            .update_durable(|s| {
                s.shares.push(ShareConfig {
                    name: "public".into(),
                    path: "/srv/pools/tank/public".into(),
                    source: "tank/public".into(),
                    read_only: false,
                    access: vec![],
                    groups: vec![],
                    nfs: None,
                    time_machine: None,
                    previous_versions: None,
                    recycle_days: 0,
                    guest: Some(enzimos_server_protocol::ShareLevel::Write),
                    folder: false,
                });
                s.groups.push(enzimos_server_protocol::ShareGroup {
                    id: "g1".into(),
                    name: "Family".into(),
                    members: vec!["anna".into()],
                });
                Ok(())
            })
            .unwrap();
        save_journal(&Journal {
            id: "r1".into(),
            phase: "storage".into(),
            report: Value::Null,
            apps: BTreeMap::new(),
            locked: BTreeSet::new(),
        })
        .unwrap();
        discard_unfinished(&state).unwrap();
        assert!(state.durable().shares.is_empty() && state.durable().groups.is_empty());
        assert!(journal().is_none());
        assert_eq!(discard_unfinished(&state).unwrap_err().0, "not-found");
        TEST_JOURNAL.with(|d| *d.borrow_mut() = None);
    }

    #[test]
    fn setup_grant_persists_without_following_console_links() {
        let dir = tempfile::tempdir().unwrap();
        let console = tempfile::tempdir().unwrap();
        let display = console.path().join("setup-token");
        open_setup_grant_in(dir.path(), &display).unwrap();
        let code = std::fs::read_to_string(dir.path().join(SETUP_CODE)).unwrap();
        assert_eq!(std::fs::read_to_string(&display).unwrap(), code);
        assert!(check_setup_code_in(dir.path(), &code).is_ok());
        assert_eq!(
            check_setup_code_in(dir.path(), "0000-0000-0000")
                .unwrap_err()
                .0,
            "forbidden"
        );
        open_setup_grant_in(dir.path(), &display).unwrap();
        assert_eq!(
            std::fs::read_to_string(dir.path().join(SETUP_CODE)).unwrap(),
            code
        );
        // After setup, whatever the API writes into the console folder is
        // not a grant: not the old code, not a new one.
        close_setup_in(dir.path(), &display).unwrap();
        std::fs::write(&display, &code).unwrap();
        assert_eq!(
            check_setup_code_in(dir.path(), &code).unwrap_err().0,
            "already-set-up"
        );
        // Not even a code file left behind (by an older version, or a
        // restore of the root folder) reopens it.
        std::fs::write(dir.path().join(SETUP_CODE), &code).unwrap();
        assert_eq!(
            check_setup_code_in(dir.path(), &code).unwrap_err().0,
            "already-set-up"
        );
        std::fs::remove_file(dir.path().join(SETUP_CODE)).unwrap();
        std::fs::write(dir.path().join("planted"), "1111-2222-3333").unwrap();
        assert!(check_setup_code_in(dir.path(), "1111-2222-3333").is_err());
        open_setup_grant_in(dir.path(), &display).unwrap();
        assert!(!dir.path().join(SETUP_CODE).exists());
        assert!(check_setup_code_in(dir.path(), &code).is_err());
        {
            let dir = tempfile::tempdir().unwrap();
            let console = tempfile::tempdir().unwrap();
            let outside = tempfile::tempdir().unwrap();
            let target = outside.path().join("sentinel");
            std::fs::write(&target, "untouched").unwrap();
            let display = console.path().join("setup-token");
            std::os::unix::fs::symlink(&target, &display).unwrap();
            open_setup_grant_in(dir.path(), &display).unwrap();
            assert_eq!(std::fs::read_to_string(&target).unwrap(), "untouched");
            assert!(
                !std::fs::symlink_metadata(&display)
                    .unwrap()
                    .file_type()
                    .is_symlink()
            );
        }
    }

    use crate::storage::import::ScannedPool;
    use enzimos_server_protocol::PoolLayout;

    fn pool(name: &str) -> ManagedPool {
        ManagedPool {
            name: name.into(),
            kind: PoolKind::Zfs,
            layout: PoolLayout::Mirror,
            disks: vec![],
            uuid: String::new(),
            datasets: vec![],
            array: None,
            encrypted: false,
            tpm_auto_unlock: false,
            pool_guid: String::new(),
            luks_members: Vec::new(),
        }
    }

    #[test]
    fn pools_are_matched_by_guid_not_name() {
        let scan = |name: &str, guid: &str, status: &str| ScannedPool {
            name: name.into(),
            guid: guid.into(),
            state: "ONLINE".into(),
            status: status.into(),
            ..ScannedPool::default()
        };
        let state =
            |p: &ManagedPool, guid, imported: &[(String, String)], scanned: &[ScannedPool]| {
                let connected = Connected {
                    imported: imported.to_vec(),
                    scanned: scanned.to_vec(),
                    luks: Vec::new(),
                };
                pool_state(p, guid, &connected, &[])
            };
        let tank = pool("tank");
        assert_eq!(
            state(&tank, Some("1"), &[], &[scan("tank", "1", "")]),
            PoolState::Found
        );
        assert_eq!(
            state(
                &tank,
                Some("1"),
                &[],
                &[scan(
                    "tank",
                    "1",
                    "The pool was last accessed by another system."
                )]
            ),
            PoolState::OtherSystem
        );
        assert_eq!(
            state(&tank, Some("1"), &[], &[scan("tank", "2", "")]),
            PoolState::Conflict
        );
        assert_eq!(
            state(&tank, Some("1"), &[("tank".into(), "2".into())], &[]),
            PoolState::Conflict
        );
        assert_eq!(
            state(&tank, Some("1"), &[("tank".into(), "1".into())], &[]),
            PoolState::Imported
        );
        assert_eq!(state(&tank, Some("1"), &[], &[]), PoolState::Missing);
        assert_eq!(
            state(&tank, None, &[], &[scan("tank", "1", "")]),
            PoolState::Missing
        );
        let safe = ManagedPool {
            kind: PoolKind::Btrfs,
            encrypted: true,
            disks: vec!["old-a".into(), "b".into()],
            luks_members: ["a", "b"]
                .map(|d| LuksMember {
                    id: if d == "a" { "old-a".into() } else { d.into() },
                    luks_uuid: format!("uuid-{d}"),
                    ..LuksMember::default()
                })
                .into(),
            ..pool("safe")
        };
        let found = |luks: &[(&str, &str)]| {
            let connected = Connected {
                luks: luks
                    .iter()
                    .map(|(disk, uuid)| LuksDevice {
                        disk: (*disk).into(),
                        path: format!("/dev/disk/by-id/{disk}"),
                        uuid: (*uuid).into(),
                    })
                    .collect(),
                ..Connected::default()
            };
            let mut now = safe.clone();
            connected.rename_members(&mut now);
            let state = pool_state(&safe, None, &connected, std::slice::from_ref(&safe));
            (state, now.disks.join(" "))
        };
        let same = "old-a b".to_owned();
        assert_eq!(
            found(&[("a", "uuid-a")]),
            (PoolState::Locked, "a b".to_owned())
        );
        let copied = [("a", "uuid-a"), ("c", "uuid-a")];
        assert_eq!(found(&copied), (PoolState::NeedsKey, same.clone()));
        let replaced = [("c", "uuid-c")];
        assert_eq!(found(&replaced), (PoolState::NeedsKey, same.clone()));
        assert_eq!(found(&[]), (PoolState::Missing, same));
    }
}
