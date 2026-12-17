//! The root service's part of a configuration backup: storage settings,
//! the UPS, the time zone, installed apps' choices and the numeric ids that
//! files on the pools are owned by. The API encrypts it with the owner's
//! passphrase together with its own part.
//!
//! A restore runs once, on a server that has no pools or shares yet (a new
//! system disk): it imports the pools that are connected, brings back their
//! shares and schedules, and starts the apps again. Arrays adopted from
//! Unraid are adopted again by hand; the report says which.

use std::collections::BTreeMap;
use std::path::Path;

use enzimos_server_protocol::PoolKind;
use serde_json::{Value, json};

use crate::apps::Apps;
use crate::operation::Refusal;
use crate::storage::state::{Durable, StateFiles};
use crate::storage::{POOL_ROOT, run, shares, try_run};
use crate::ups;

pub const VERSION: u64 = 1;
/// The system accounts whose ids files on the pools carry.
const SYSTEM_IDS: &[(&str, bool)] = &[
    (shares::GROUP, true),
    (shares::GUEST, false),
    ("enzimos-apps", false),
];
const APP_FILES: &[&str] = &["app.toml", "install.json", "compose.json"];

fn bad(what: impl Into<String>) -> Refusal {
    Refusal("backup-invalid", what.into())
}

/// `(name, uid)` of every server account, from `/etc/passwd`.
fn accounts(passwd: &str) -> Vec<(String, u32)> {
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

fn id_of(name: &str, group: bool) -> Option<u32> {
    let db = if group { "group" } else { "passwd" };
    try_run("getent", &[db, name])?
        .split(':')
        .nth(2)?
        .trim()
        .parse()
        .ok()
}

/// The root service's part of a new backup. It holds secrets (the network
/// UPS's password, app secrets), so it only ever leaves through the API,
/// which encrypts it.
pub fn export(state: &StateFiles, apps: &Apps, ups: &ups::Store) -> Value {
    let mut durable = state.durable();
    durable.smart_tests.clear();
    let passwd = std::fs::read_to_string("/etc/passwd").unwrap_or_default();
    let users: Vec<Value> = accounts(&passwd)
        .into_iter()
        .map(|(name, uid)| json!({ "name": name, "uid": uid }))
        .collect();
    let ids: BTreeMap<&str, u32> = SYSTEM_IDS
        .iter()
        .filter_map(|(name, group)| Some((*name, id_of(name, *group)?)))
        .collect();
    let apps: Vec<Value> = apps
        .installed()
        .into_iter()
        .map(|(installed, _)| {
            let dir = apps.state.join("installed").join(&installed.id);
            let files: BTreeMap<&str, String> = APP_FILES
                .iter()
                .filter_map(|f| Some((*f, std::fs::read_to_string(dir.join(f)).ok()?)))
                .collect();
            json!({ "id": installed.id, "name": installed.name, "files": files })
        })
        .collect();
    json!({
        "version": VERSION,
        "storage": durable,
        "ups": ups.read(),
        "timeZone": crate::timezone::name(),
        "users": users,
        "ids": ids,
        "apps": apps,
    })
}

/// Whether a pool from a backup can come back here: `found` (its disks are
/// connected), `missing`, or `array` (adopted again by hand).
pub fn pool_state(pool: &crate::storage::state::ManagedPool, scanned: &[String]) -> &'static str {
    match pool.kind {
        PoolKind::Zfs if scanned.contains(&pool.name) => "found",
        PoolKind::Zfs => {
            if try_run("zpool", &["list", "-H", "-o", "name", &pool.name]).is_some() {
                "found"
            } else {
                "missing"
            }
        }
        PoolKind::Btrfs
            if !pool.uuid.is_empty()
                && Path::new(&format!("/dev/disk/by-uuid/{}", pool.uuid)).exists() =>
        {
            "found"
        }
        PoolKind::Btrfs => "missing",
        PoolKind::Array => "array",
    }
}

/// `restore-pools`: `{pools}` from a backup; which of them can come back.
pub struct PoolsQuery;

impl crate::query::Query for PoolsQuery {
    fn name(&self) -> &'static str {
        "restore-pools"
    }

    fn run(&self, params: &Value) -> Result<Value, Refusal> {
        let pools: Vec<crate::storage::state::ManagedPool> =
            serde_json::from_value(params["pools"].clone()).map_err(|e| bad(e.to_string()))?;
        let scanned: Vec<String> = try_run("zpool", &["import", "-d", "/dev/disk/by-id"])
            .map(|o| {
                crate::storage::import::parse_zpool_scan(&o)
                    .into_iter()
                    .map(|p| p.name)
                    .collect()
            })
            .unwrap_or_default();
        Ok(Value::Object(
            pools
                .iter()
                .map(|p| {
                    (
                        p.name.clone(),
                        Value::String(pool_state(p, &scanned).into()),
                    )
                })
                .collect(),
        ))
    }
}

/// Which pool a dataset (`pool/name`) or path under the pools belongs to.
fn pool_of(dataset: &str) -> &str {
    dataset
        .strip_prefix(POOL_ROOT)
        .unwrap_or(dataset)
        .trim_start_matches('/')
        .split('/')
        .next()
        .unwrap_or_default()
}

/// Keeps only what lives on the restored pools.
pub fn keep_restored(mut durable: Durable, restored: &[String]) -> Durable {
    let on = |dataset: &str| restored.iter().any(|p| p == pool_of(dataset));
    durable.pools.retain(|p| restored.contains(&p.name));
    durable.shares.retain(|s| on(&s.source) || on(&s.path));
    durable.snapshot_policies.retain(|d, _| on(d));
    durable.checks.retain(|k, _| on(k));
    if durable.backups.as_deref().is_some_and(|d| !on(d)) {
        durable.backups = None;
    }
    durable.smart_tests.clear();
    durable
}

/// Gives the share group and system accounts the ids files on the pools
/// carry, and makes each server account with its old uid, so ownership on
/// the pools still means the same people.
fn restore_ids(bundle: &Value) -> Vec<String> {
    let mut notes = Vec::new();
    for (name, group) in SYSTEM_IDS {
        let Some(old) = bundle["ids"][*name].as_u64() else {
            continue;
        };
        if id_of(name, *group) == Some(old as u32) {
            continue;
        }
        let (tool, flag) = if *group {
            ("groupmod", "-g")
        } else {
            ("usermod", "-u")
        };
        if try_run(tool, &[flag, &old.to_string(), name]).is_none() {
            notes.push(format!(
                "{name} keeps a new id; files on the pools may need new owners"
            ));
        }
    }
    for user in bundle["users"].as_array().into_iter().flatten() {
        let (Some(name), Some(uid)) = (user["name"].as_str(), user["uid"].as_u64()) else {
            continue;
        };
        if !shares::valid_user(name) || id_of(name, false).is_some() {
            continue;
        }
        if let Err(e) = shares::add_user(name, Some(uid as u32)) {
            notes.push(format!("{name}: {}", e.1));
        }
    }
    notes
}

/// Imports a pool from the backup if its disks are connected.
fn bring_back(pool: &crate::storage::state::ManagedPool) -> Result<(), String> {
    match pool.kind {
        PoolKind::Zfs => {
            let imported = try_run("zpool", &["list", "-H", "-o", "name", &pool.name]).is_some();
            if !imported {
                // `-f`: the pool was last used by this server's old system.
                run(
                    "import-failed",
                    "zpool",
                    &["import", "-d", "/dev/disk/by-id", "-f", &pool.name],
                )
                .map_err(|e| e.1)?;
            }
            Ok(())
        }
        PoolKind::Btrfs => {
            if pool.uuid.is_empty()
                || !Path::new(&format!("/dev/disk/by-uuid/{}", pool.uuid)).exists()
            {
                return Err("its disks are not connected".into());
            }
            crate::storage::pools::mount_btrfs(&pool.name, &pool.uuid).map_err(|e| e.1)
        }
        PoolKind::Array => Err("adopt the array again from Storage".into()),
    }
}

/// Restores the root service's part of a backup on a server without pools
/// or shares. Returns what was restored and what wasn't.
pub fn restore(
    state: &StateFiles,
    apps: &Apps,
    ups_store: &ups::Store,
    bundle: &Value,
) -> Result<Value, Refusal> {
    if bundle["version"].as_u64() != Some(VERSION) {
        return Err(bad("this backup is from a newer version of enzimOS Server"));
    }
    let now = state.durable();
    if !now.pools.is_empty() || !now.shares.is_empty() {
        return Err(Refusal(
            "already-set-up",
            "this server already has pools or shares".into(),
        ));
    }
    let saved: Durable = serde_json::from_value(bundle["storage"].clone())
        .map_err(|e| bad(format!("storage settings: {e}")))?;
    let mut notes = restore_ids(bundle);
    if let Some(zone) = bundle["timeZone"].as_str()
        && let Err(e) = crate::timezone::set(zone)
    {
        notes.push(format!("time zone: {}", e.1));
    }
    let mut restored = Vec::new();
    let mut missing = Vec::new();
    for pool in &saved.pools {
        match bring_back(pool) {
            Ok(()) => restored.push(pool.name.clone()),
            Err(why) => missing.push(json!({ "name": pool.name, "kind": pool.kind, "why": why })),
        }
    }
    let durable = keep_restored(saved, &restored);
    let power = durable.power.clone();
    let backups = durable.backups.clone();
    let share_count = durable.shares.len();
    state.update_durable(|s| {
        *s = durable.clone();
        Ok(())
    })?;
    if let Some(dataset) = backups
        && let Err(e) = crate::storage::backups::restore_mount(state, &dataset)
    {
        notes.push(format!("device backups: {}", e.1));
    }
    if let Err(e) = shares::apply(state) {
        notes.push(format!("shares: {}", e.1));
    }
    if let Err(e) = crate::power_settings::apply_button(&power.button) {
        notes.push(format!("power button: {}", e.1));
    }
    crate::power_settings::apply_spin_down(state, true);
    let ups_settings: ups::Settings =
        serde_json::from_value(bundle["ups"].clone()).unwrap_or_default();
    let ups_mode = ups_settings.mode.clone();
    if let Err(e) = ups::restore(ups_store, ups_settings) {
        notes.push(format!("UPS: {}", e.1));
    }
    let mut started = Vec::new();
    for app in bundle["apps"].as_array().into_iter().flatten() {
        let Some(id) = app["id"]
            .as_str()
            .filter(|id| crate::storage::valid_name(id))
        else {
            continue;
        };
        let files: BTreeMap<String, String> =
            serde_json::from_value(app["files"].clone()).unwrap_or_default();
        if APP_FILES.iter().any(|f| !files.contains_key(*f)) {
            notes.push(format!("{id}: incomplete in the backup"));
            continue;
        }
        if let Err(e) = apps.restore_files(id, &files) {
            notes.push(format!("{id}: {}", e.1));
            continue;
        }
        started.push(app["name"].clone());
    }
    // Images download again, which takes a while: the apps start in the
    // background and show up as they come.
    let apps = apps.clone();
    std::thread::spawn(move || {
        crate::apps::guard_host_ports(&apps);
        for (installed, _) in apps.installed() {
            if !apps.start(&installed.id) {
                tracing::warn!(app = %installed.id, "a restored app did not start");
            }
        }
    });
    Ok(json!({
        "pools": restored,
        "missing": missing,
        "shares": share_count,
        "apps": started,
        "ups": ups_mode,
        "notes": notes,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::state::{ManagedPool, ShareConfig};
    use enzimos_server_protocol::PoolLayout;

    #[test]
    fn server_accounts_come_from_passwd() {
        let passwd = "root:x:0:0::/root:/bin/bash\nanna:x:20001:950:enzimOS Server account:/nonexistent:/usr/bin/nologin\nben:x:1000:1000:Ben:/home/ben:/bin/bash\n";
        assert_eq!(accounts(passwd), [("anna".to_owned(), 20001)]);
    }

    #[test]
    fn only_what_lives_on_restored_pools_stays() {
        let pool = |name: &str| ManagedPool {
            name: name.into(),
            kind: PoolKind::Zfs,
            layout: PoolLayout::Mirror,
            disks: vec![],
            uuid: String::new(),
            datasets: vec![],
            array: None,
        };
        let share = |name: &str, source: &str| ShareConfig {
            name: name.into(),
            path: format!("{POOL_ROOT}/{source}"),
            source: source.into(),
            read_only: false,
            access: vec![],
            nfs: None,
            time_machine: None,
            guest: None,
        };
        let mut durable = Durable {
            pools: vec![pool("tank"), pool("cold")],
            shares: vec![share("media", "tank/media"), share("old", "cold/old")],
            backups: Some("cold/backups".into()),
            ..Durable::default()
        };
        durable.smart_tests.insert("wwn-1/short".into(), 5);
        let kept = keep_restored(durable, &["tank".into()]);
        assert_eq!(kept.pools.len(), 1);
        assert_eq!(
            kept.shares
                .iter()
                .map(|s| s.name.as_str())
                .collect::<Vec<_>>(),
            ["media"]
        );
        assert_eq!(kept.backups, None);
        assert!(kept.smart_tests.is_empty());
        assert_eq!(pool_of("tank/media"), "tank");
        assert_eq!(pool_of("/srv/pools/tank/media"), "tank");
    }
}
