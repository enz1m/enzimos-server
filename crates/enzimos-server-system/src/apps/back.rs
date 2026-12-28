//! Sets a Store app up again on its data, both from a backup, in the version the Store has now.
use super::*;
use crate::storage::state::ManagedPool;
use enzimos_server_apps::overrides::{PortBind, PortMapping};

const GONE: &str = "This app isn't in the Store any more. Its data is back.";
const NO_STORE: &str = "The Store can't be reached. The app's data is back.";
const NEEDS_NEWER: &str = "This app needs a newer enzimOS Server. The app's data is back. Update the server, then try again.";
const STORE_BEHIND: &str = "The Store's list on this server is older than the backup. The app's data is back. Connect the server to the internet, then try again.";
pub(crate) const NO_FOLDER: &str = "A shared folder this app uses isn't there. The app's data is back. Bring the folder back first.";
const PRIVATE_FOLDER: &str = "The app's data is back. The restored folder isn't shared. On the Shares page, share it with someone who should have access, then come back and choose Try again.";
const CLOSED_FOLDER: &str = "The app's data is back, but its shared folder isn't open. Check the folder on the Pools page, then choose Try again.";
const NOT_STARTED: &str = "The app didn't start with its earlier data, so it was removed. The data stays as it was saved.";
const NOT_AGAIN: &str = "The app didn't start. It is still there, with everything it saved. To start over with its data from the backup, remove the app but keep its data, then try again.";
const NO_VPN: &str = "The VPN app it goes through isn't there. The app's data is back. Bring the VPN app back first.";
pub(crate) const NO_DOCKER: &str =
    "Apps can't start right now. The app's data is back, and this is tried again.";
const NOT_SET_UP: &str = "The app couldn't be set up again. Its data is back.";

pub(crate) fn saved(app: &Installed) -> Value {
    json!({"installed":app,"uid":ids(APPS_USER, false),"gid":ids(SHARE_GROUP, true)})
}

pub(crate) fn owners(saved: &Value) -> [(Option<u64>, Option<u32>); 2] {
    [
        (saved["uid"].as_u64(), ids(APPS_USER, false)),
        (saved["gid"].as_u64(), ids(SHARE_GROUP, true)),
    ]
}

/// Data of a removed app that is still on its pool.
pub(crate) struct Left {
    pub id: String,
    pub name: String,
    pub pool: String,
    pub dataset: String,
    pub path: String,
    /// Says that the app was removed, and what putting the data back needs.
    pub definition: Value,
}

/// The data keeps the ID its app had, so its backups go on. Only when an app
/// with that ID has other data is it listed as a folder.
pub(crate) fn left(apps: &Apps, pools: &[ManagedPool]) -> Vec<Left> {
    let own = custom::homes().ok();
    let mut found: Vec<Left> = Vec::new();
    for pool in pools {
        for dataset in custom::datasets(pool) {
            let id = dataset
                .strip_prefix(&pool.name)
                .and_then(|name| name.strip_prefix("/app-"));
            let Some(id) = id.filter(|id| crate::storage::valid_name(id) && *id != "backups")
            else {
                continue;
            };
            let path = format!("{POOL_ROOT}/{dataset}");
            let (kind, home, note) = if custom::is_id(id) {
                let Some((homes, notes)) = &own else {
                    continue;
                };
                let note = notes.get(&dataset).cloned();
                let note = note.map(|(name, kept)| (name, json!({"removed":true,"kept":kept})));
                ("custom", homes.get(id).cloned(), note)
            } else {
                let home = apps.known(id).then(|| match apps.read(id) {
                    Some((app, _)) => app.dataset,
                    None => dataset.clone(),
                });
                let record = apps.kept_record(&dataset, &path).ok();
                let record = record.and_then(|path| std::fs::read(path).ok());
                let app = record.and_then(|r| serde_json::from_slice::<Installed>(&r).ok());
                let note = app.filter(|app| app.dataset == dataset).map(|app| {
                    let mut definition = saved(&app);
                    definition["removed"] = json!(true);
                    (app.name, definition)
                });
                ("app", home, note)
            };
            if home.as_ref() == Some(&dataset) {
                continue;
            }
            let (name, definition) =
                note.unwrap_or_else(|| (id.to_owned(), json!({"removed":true})));
            let mut listed = format!("{kind}:{id}");
            if home.is_some() || found.iter().any(|left| left.id == listed) {
                listed = format!("folder:{dataset}");
            }
            found.push(Left {
                id: listed,
                name,
                pool: pool.name.clone(),
                dataset,
                path,
                definition,
            });
        }
    }
    found
}

/// Notes data that came back without its app, so that installing the app on it
/// later finds the passwords it was made with.
pub(crate) fn keep(
    apps: &Apps,
    id: &str,
    pool: &str,
    dataset: &str,
    saved: &Value,
) -> Result<(), Refusal> {
    if saved["installed"].is_null() {
        return Ok(());
    }
    let mut app = crate::config_backup::backed_app(saved)?;
    if app.id != id {
        return Err(Refusal("request-invalid", "another app's data".into()));
    }
    app.pool = pool.into();
    app.dataset = dataset.into();
    app.data_path = format!("{POOL_ROOT}/{dataset}");
    let path = apps.kept_record(&app.dataset, &app.data_path)?;
    private_dir(&apps.state.join("kept"))?;
    write_private(&path, &serde_json::to_vec(&app).expect("json"))
}

/// What the app may use beyond what the Store gives it by itself. The backup
/// says so, and a backup can be changed by others.
pub(crate) fn uses(saved: &Value) -> Vec<Value> {
    let Ok(app) = crate::config_backup::backed_app(saved) else {
        return Vec::new();
    };
    let more = app.effective_advanced();
    let folders = app.shares.values();
    let mut uses: Vec<_> = folders
        .map(|name| json!({"kind":"folder","name":name}))
        .collect();
    for m in &more.extra_mounts {
        let kind = match m.source_kind {
            MountSourceKind::Share => "folder",
            MountSourceKind::External => "external",
        };
        let name = m.subpath.iter().fold(m.source.clone(), |a, b| a + "/" + b);
        uses.push(json!({"kind":kind,"name":name,"write":!m.read_only}));
    }
    let open = |p: &&PortMapping| p.bind == PortBind::Lan;
    let ports = more.ports.iter().filter(open);
    uses.extend(ports.map(|p| json!({"kind":"port","name":p.host_port.to_string()})));
    let named = |kind: &str, name: String| json!({"kind":kind,"name":name});
    uses.extend(app.lan_address.map(|a| named("address", a)));
    if more.network_mode == Some(NetworkModeOverride::Host) {
        uses.push(json!({"kind":"network"}));
    }
    uses.extend(more.vpn_app.map(|a| named("vpn", a)));
    if more.web_loopback == Some(false) {
        let port = more.web_port.or(app.web_port);
        uses.push(named(
            "port",
            port.map_or_else(String::new, |p| p.to_string()),
        ));
    }
    for (name, wanted) in [
        ("GPU", app.gpu),
        ("Coral", app.coral),
        ("NVIDIA", more.nvidia_gpu),
    ] {
        if wanted {
            uses.push(named("device", name.into()));
        }
    }
    let devices = more.extra_devices.into_iter();
    uses.extend(devices.map(|d| named("device", d)));
    let rights = more.extra_capabilities.into_iter();
    uses.extend(rights.map(|c| named("right", c)));
    uses.extend(more.uid.map(|id| named("user", id.to_string())));
    uses.extend(more.gid.map(|id| named("group", id.to_string())));
    uses.extend(more.image.map(|i| named("image", i)));
    let command = more.command.into_iter().flatten().chain(more.extra_args);
    let command = command.collect::<Vec<_>>().join(" ");
    if !command.is_empty() {
        uses.push(named("command", command));
    }
    // A value can be a password.
    let variables = more.env.into_keys().collect::<Vec<_>>().join(", ");
    if !variables.is_empty() {
        uses.push(named("variables", variables));
    }
    uses
}

/// Starts an app that an interrupted `bring` set up, unless its owner stopped
/// it. It may have run for a long time since, so it keeps the data it has now
/// even if it doesn't start. Returns false if it was never set up.
pub(crate) fn goes_on(apps: &Apps, id: &str) -> std::result::Result<bool, &'static str> {
    let Some((installed, app)) = apps.read(id) else {
        return Ok(false);
    };
    if apps.stopped(id) {
        return Ok(true);
    }
    let _installing = InstallGuard::new(id);
    if docker_storage(apps, &installed.pool).is_err() || runtime::ensure_docker().is_err() {
        return Err(NO_DOCKER);
    }
    let services: Vec<String> = app.services.keys().cloned().collect();
    let patience = Duration::from_secs(app.health.timeout_seconds.into());
    let file = apps.compose_file(id);
    let runs = backup::settle(apps, &format!("app:{id}")).is_ok()
        && apps.start(id)
        && runtime::wait_healthy(id, &file, &services, patience).is_ok();
    runs.then_some(true).ok_or(NOT_AGAIN)
}

/// Removes what an interrupted `bring` started, so that the data can go back to how it was.
pub(crate) fn clear(apps: &Apps, id: &str) {
    runtime::cleanup_project(id, &apps.compose_file(id));
    let _ = std::fs::remove_dir_all(apps.dir(id));
}

/// Whether this server can set the app up. A new server may still hold a list
/// from before the app, or before its latest version.
fn offered(apps: &Apps, id: &str) -> std::result::Result<(), &'static str> {
    if apps.entry(id).is_ok() {
        return Ok(());
    }
    let checked = block(apps.client().check());
    if let Err(e) = &checked {
        tracing::warn!(error = %e.1, "the online app catalogue was not updated");
    }
    apps.entry(id).map(drop).map_err(|e| match e.0 {
        "app-needs-newer-server" => NEEDS_NEWER,
        "not-found" if checked.is_ok() => GONE,
        _ => NO_STORE,
    })
}

pub(crate) fn bring(
    apps: &Apps,
    id: &str,
    pool: &str,
    saved: &Value,
    resolve: impl Fn(&mut String) -> std::result::Result<bool, &'static str>,
) -> std::result::Result<(), &'static str> {
    let _installing = InstallGuard::new(id);
    offered(apps, id)?;
    let mut app = crate::config_backup::backed_app(saved).map_err(|_| NOT_SET_UP)?;
    if app.id != id {
        return Err(NOT_SET_UP);
    }
    if let Some(vpn) = app.effective_advanced().vpn_app
        && !available_vpn_apps(apps).contains(&vpn)
    {
        return Err(NO_VPN);
    }
    for choice in app.shares.values_mut() {
        if !resolve(choice)? {
            return Err(PRIVATE_FOLDER);
        }
    }
    for mount in &mut app.advanced.extra_mounts {
        if mount.source_kind == MountSourceKind::Share {
            resolve(&mut mount.source)?;
            if app_folders::chosen(&mount.source).is_some() {
                return Err(
                    "An extra folder this app uses is now on a Smart Pool. Choose an ordinary pool for that folder.",
                );
            }
        }
    }
    app.pool = pool.into();
    reinstall(apps, &app).map(drop).map_err(|e| {
        tracing::error!(%id, %e, "setting an app up again");
        match e.0 {
            "app-unhealthy" => NOT_STARTED,
            "not-found" => NO_FOLDER,
            app_folders::CLOSED => CLOSED_FOLDER,
            app_folders::NOBODY => "The app needs to save files in a shared folder. Let someone edit that folder and try again.",
            app_folders::FULL => "The shared folder is almost full. Free up some space and try again.",
            "app-needs-newer-server" => NEEDS_NEWER,
            "app-catalogue-older" => STORE_BEHIND,
            "catalogue-unavailable" => NO_STORE,
            _ => NOT_SET_UP,
        }
    })
}

#[test]
fn every_choice_of_a_store_app_is_told_but_no_value_of_a_variable() {
    let saved = json!({"installed":{
        "id":"gotify","name":"Gotify","version":"1","sha256":"0".repeat(64),"pool":"tank","dataset":"tank/app-gotify",
        "dataPath":"/srv/pools/tank/app-gotify","storage":{},"shares":{},"gpu":true,"coral":true,"webPort":8080,"secrets":{},
        "advanced":{"webLoopback":false,"env":{"TOKEN":"hidden","ZONE":"x"}}}});
    let told = json!(uses(&saved)).to_string();
    for part in ["8080", "GPU", "Coral", "TOKEN, ZONE"] {
        assert!(told.contains(part), "{part} in {told}");
    }
    assert!(!told.contains("hidden"));
}

#[test]
fn data_without_its_app_is_listed_beside_the_data_in_use() {
    let dir = tempfile::tempdir().unwrap();
    let apps = Apps {
        state: dir.path().to_owned(),
        storage: StateFiles::new(dir.path().join("durable"), dir.path().join("runtime")),
    };
    let pool = |name: &str, homes: &[&str]| -> ManagedPool {
        let datasets: Vec<_> = homes.iter().map(|home| format!("{name}/{home}")).collect();
        serde_json::from_value(
            json!({"name":name,"kind":"zfs","layout":"single","disks":[],
            "datasets":datasets}),
        )
        .unwrap()
    };
    std::fs::create_dir_all(apps.dir("gotify")).unwrap();
    let pools = [
        pool("tank", &["photos", "app-gotify", "app-ntfy", "app-backups"]),
        pool("other", &["app-ntfy"]),
    ];
    let listed = || -> Vec<_> { left(&apps, &pools).into_iter().map(|l| l.id).collect() };
    assert_eq!(listed(), ["app:ntfy", "folder:other/app-ntfy"]);
}
