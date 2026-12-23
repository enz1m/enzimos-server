//! Docker treats a storage withdrawal as an explicit stop. Start the apps again
//! once their storage is back, unless their owner stopped them.
use super::{Apps, docker_storage, runtime};
use crate::operation::Refusal;
use crate::storage::{mounted_exactly, smart_pools::workloads};
use std::{
    collections::BTreeMap,
    sync::Mutex,
    time::{Duration, Instant},
};

/// Homes with apps that still have to start, the attempts made and the next one.
static DUE: Mutex<BTreeMap<String, (u32, Instant)>> = Mutex::new(BTreeMap::new());
const TRIES: u32 = 12;
const LONGEST_WAIT: Duration = Duration::from_secs(120);

impl Apps {
    pub fn resume_smart(&self) -> Result<(), Refusal> {
        workloads::readmit()?;
        // An operation or a backup may be working on the same containers.
        let Ok(_turn) = super::backup::CHANGE.try_lock() else {
            return Ok(());
        };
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

    pub fn start_checked(&self, id: &str) -> bool {
        self.read(id).is_some_and(|(app, _)| {
            mounted_exactly(&self.storage, &app.dataset, &app.data_path)
                && Self::docker_root().is_some()
                && docker_storage(self, &app.pool).is_ok()
                && runtime::ensure_docker().is_ok()
                && super::backup::settle(self, &format!("app:{id}")).is_ok()
                && self.start(id)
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

    pub(super) fn stopped(&self, id: &str) -> bool {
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
            "{}/../../catalogue/{id}/app.toml",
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
