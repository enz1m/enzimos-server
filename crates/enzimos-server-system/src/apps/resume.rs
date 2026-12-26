//! Docker treats a storage withdrawal as an explicit stop. Start the apps again
//! once their storage is back, unless their owner stopped them.
use super::{Apps, Installed, docker_storage, runtime, smart_folders};
use crate::operation::Refusal;
use crate::storage::{
    mounted_exactly, mounts,
    smart_pools::{app_folders, workloads},
    state::StateFiles,
};
use enzimos_server_apps::overrides::MountSourceKind;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
    sync::Mutex,
    time::{Duration, Instant},
};

/// Homes with apps that still have to start, the attempts made and the next one.
static DUE: Mutex<BTreeMap<String, (u32, Instant)>> = Mutex::new(BTreeMap::new());
/// The same for apps that lost a Smart Pool folder, with the reason they wait.
static WAITING: Mutex<BTreeMap<String, Wait>> = Mutex::new(BTreeMap::new());

struct Wait {
    reason: Option<&'static str>,
    tries: u32,
    next: Instant,
}

const TRIES: u32 = 12;
const LONGEST_WAIT: Duration = Duration::from_secs(120);

/// Apps with a network folder or an external disk of their own. One that has
/// been started, or was running, has used up its tries.
static MOUNTS: Mutex<BTreeMap<String, Wait>> = Mutex::new(BTreeMap::new());

/// The network folders and external disks of an app that aren't connected.
fn away(state: &StateFiles, app: &Installed) -> Option<Vec<String>> {
    let names: Vec<String> = app
        .effective_advanced()
        .extra_mounts
        .into_iter()
        .filter(|m| m.source_kind == MountSourceKind::External)
        .map(|m| m.source)
        .collect();
    if names.is_empty() {
        return None;
    }
    let connected = mounts::mounted_names(state);
    Some(
        names
            .into_iter()
            .filter(|n| !connected.contains(n))
            .collect(),
    )
}

pub(super) fn mount_away(id: &str) -> Option<String> {
    let mounts = MOUNTS.lock().unwrap_or_else(|e| e.into_inner());
    mounts.get(id)?.reason.map(str::to_owned)
}

/// Why a stopped app has not started again.
pub(super) fn waiting(id: &str) -> Option<String> {
    if let Some(reason) = mount_away(id) {
        return Some(reason);
    }
    let waiting = WAITING.lock().unwrap_or_else(|e| e.into_inner());
    waiting.get(id)?.reason.map(str::to_owned)
}

fn wait(id: &str, change: impl FnOnce(&mut Wait)) {
    let mut waiting = WAITING.lock().unwrap_or_else(|e| e.into_inner());
    change(waiting.entry(id.to_owned()).or_insert_with(|| Wait {
        reason: None,
        tries: 0,
        next: Instant::now(),
    }));
}

/// Before the containers of an app start.
pub(super) fn open_folders(state: &Path, id: &str) -> Result<(), Refusal> {
    let apps = Apps {
        state: state.to_owned(),
        storage: StateFiles::system(),
    };
    let Some((installed, app)) = apps.read(id) else {
        return Ok(());
    };
    let away = away(&apps.storage, &installed).unwrap_or_default();
    if let Some(name) = away.first() {
        return Err(Refusal(
            "app-storage",
            format!("“{name}” isn't connected. Connect it under Mounts first"),
        ));
    }
    let wants = smart_folders(&app, &installed);
    app_folders::release(id, &wants)?;
    app_folders::prepare(id, &wants)
}

impl Apps {
    /// Start the apps whose Smart Pool folders are back, and stop those whose
    /// folder has no room left, before people can't save there either.
    fn resume_folders(&self, full: &BTreeSet<String>) -> Result<(), Refusal> {
        let installed = self.installed();
        app_folders::forget(&installed.iter().map(|(a, _)| a.id.as_str()).collect())?;
        for (app, template) in &installed {
            let id = app.id.as_str();
            let wants = smart_folders(template, app);
            if wants.is_empty() || self.stopped(id) {
                app_folders::release(id, &[])?;
                WAITING.lock().unwrap_or_else(|e| e.into_inner()).remove(id);
                continue;
            }
            if full.contains(id) {
                tracing::warn!(id, "app stopped, its folder is almost full");
                app_folders::release(id, &[])?;
            }
            let held = app_folders::holds(id, &wants);
            let now = Instant::now();
            {
                let mut waiting = WAITING.lock().unwrap_or_else(|e| e.into_inner());
                match waiting.get_mut(id) {
                    None if held => continue,
                    Some(w) if held && w.tries >= TRIES => continue,
                    Some(w) if w.tries >= TRIES => w.tries = 0,
                    Some(w) if w.next > now => continue,
                    _ => {}
                }
            }
            let closed = wants
                .iter()
                .find_map(|w| app_folders::check(&w.folder, w.edit).err());
            if let Some(e) = closed {
                wait(id, |w| {
                    w.reason = Some(e.0);
                    w.next = now + Duration::from_secs(5);
                });
            } else if self.start_checked(id) {
                WAITING.lock().unwrap_or_else(|e| e.into_inner()).remove(id);
            } else {
                tracing::warn!(id, "app not started again");
                let held = app_folders::holds(id, &wants);
                wait(id, |w| {
                    w.reason = None;
                    w.next = now + (Duration::from_secs(5) * (1 << w.tries)).min(LONGEST_WAIT);
                    // Its own storage may still be on the way.
                    w.tries += u32::from(held || w.tries < 3);
                });
            }
        }
        Ok(())
    }

    /// Starts the apps whose network folders and external disks are connected
    /// again. For a caller that holds [`super::backup::CHANGE`].
    pub(crate) fn resume_mounts(&self) {
        let all = || MOUNTS.lock().unwrap_or_else(|e| e.into_inner());
        let installed = self.installed();
        all().retain(|id, _| installed.iter().any(|(app, _)| app.id == *id));
        for (app, template) in &installed {
            let id = app.id.as_str();
            let away = away(&self.storage, app).filter(|_| !self.stopped(id));
            let Some(away) = away else {
                all().remove(id);
                continue;
            };
            let now = Instant::now();
            {
                let mut all = all();
                let wait = all.entry(id.to_owned()).or_insert_with(|| Wait {
                    reason: None,
                    tries: 0,
                    next: now,
                });
                if !away.is_empty() {
                    *wait = Wait {
                        reason: Some("mount-away"),
                        tries: 0,
                        next: now,
                    };
                    continue;
                }
                wait.reason = None;
                if wait.tries >= TRIES || wait.next > now {
                    continue;
                }
            }
            let file = self.compose_file(id);
            let services: Vec<String> = template.services.keys().cloned().collect();
            let up = if mounts::missed_by(&runtime::project(id)) {
                runtime::compose(id, &file, &["restart"]).is_ok()
            } else {
                runtime::status(id, &file, &services) == runtime::Status::Running
                    || self.start_checked(id)
            };
            if !up {
                tracing::warn!(id, "app not started again");
            }
            if let Some(wait) = all().get_mut(id) {
                wait.next = now + (Duration::from_secs(5) * (1 << wait.tries)).min(LONGEST_WAIT);
                wait.tries = if up { TRIES } else { wait.tries + 1 };
            }
        }
    }

    pub fn resume_smart(&self) -> Result<(), Refusal> {
        let full = app_folders::watch();
        workloads::readmit()?;
        // An operation or a backup may be working on the same containers.
        let Ok(_turn) = super::backup::CHANGE.try_lock() else {
            return Ok(());
        };
        self.resume_folders(&full)?;
        let ready = workloads::admitted();
        let now = Instant::now();
        let homes = {
            let mut due = DUE.lock().unwrap_or_else(|e| e.into_inner());
            due.extend(
                workloads::take_admitted()
                    .into_iter()
                    .map(|h| (h, (0, now))),
            );
            due.retain(|home, (tries, _)| *tries < TRIES && ready.contains_key(home));
            due.iter_mut()
                .filter(|(_, (_, next))| *next <= now)
                .map(|(home, (tries, next))| {
                    *next = now + (Duration::from_secs(5) * (1 << *tries)).min(LONGEST_WAIT);
                    *tries += 1;
                    home.clone()
                })
                .collect::<Vec<_>>()
        };
        for home in homes {
            // An app can also use folders in a home that returns a little later.
            let mut complete = true;
            for (app, _) in self.installed() {
                if app.pool == home && !self.stopped(&app.id) && !self.start_checked(&app.id) {
                    tracing::warn!(id = %app.id, "app not started again");
                    complete = false;
                }
            }
            if complete {
                DUE.lock().unwrap_or_else(|e| e.into_inner()).remove(&home);
            }
        }
        Ok(())
    }

    /// The pools an app needs: its own, those of its folders and Docker's.
    pub(crate) fn pools_of(&self, app: &super::Installed) -> BTreeSet<String> {
        let docker = Self::docker_root();
        app.storage
            .values()
            .chain(&docker)
            .filter_map(|path| crate::resume::pool_of(path).map(str::to_owned))
            .chain([app.pool.clone()])
            .collect()
    }

    pub fn start_checked(&self, id: &str) -> bool {
        self.ready_to_start(id)
            && runtime::compose(id, &self.compose_file(id), &["up", "--detach"]).is_ok()
    }

    pub(super) fn ready_to_start(&self, id: &str) -> bool {
        self.read(id).is_some_and(|(app, _)| {
            mounted_exactly(&self.storage, &app.dataset, &app.data_path)
                && Self::docker_root().is_some()
                && docker_storage(self, &app.pool).is_ok()
                && runtime::ensure_docker().is_ok()
                && super::backup::settle(self, &format!("app:{id}")).is_ok()
                && self.storage.require_open(&app.dataset).is_ok()
        })
    }

    /// The names of the apps that return by themselves after a restart.
    pub fn kept_running(&self) -> Vec<String> {
        let mut names: Vec<String> = self
            .installed()
            .into_iter()
            .filter(|(app, _)| !self.stopped(&app.id))
            .map(|(app, _)| app.name)
            .chain(super::custom::kept_running().unwrap_or_default())
            .collect();
        names.sort();
        names
    }

    pub(crate) fn stopped(&self, id: &str) -> bool {
        self.compose_file(id)
            .with_file_name(runtime::STOPPED)
            .exists()
    }
}

#[test]
fn a_restart_review_leaves_out_apps_their_owner_stopped() {
    let dir = tempfile::tempdir().unwrap();
    let apps = Apps {
        state: dir.path().into(),
        storage: crate::storage::state::StateFiles::new(
            dir.path().join("durable.json"),
            dir.path().join("runtime.json"),
        ),
    };
    for id in ["gotify", "it-tools"] {
        std::fs::create_dir_all(apps.dir(id)).unwrap();
        let install = serde_json::json!({
            "id": id, "name": id, "version": "1", "sha256": "", "pool": "tank",
            "dataset": "", "dataPath": "", "storage": {}, "shares": {}, "gpu": false, "secrets": {},
        });
        std::fs::write(apps.dir(id).join("install.json"), install.to_string()).unwrap();
        let template = format!(
            "{}/../enzimos-server-apps/tests/apps/{id}.toml",
            env!("CARGO_MANIFEST_DIR")
        );
        std::fs::copy(template, apps.dir(id).join("app.toml")).unwrap();
    }
    std::fs::write(
        apps.compose_file("gotify").with_file_name(runtime::STOPPED),
        "",
    )
    .unwrap();
    assert_eq!(apps.kept_running(), ["it-tools"]);
}
