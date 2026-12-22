//! Docker treats withdrawal as an explicit stop. Remember running catalogue
//! apps only across a clean boot, never as permission to bypass admission.
use super::{Apps, docker_storage, runtime, write_private};
use crate::storage::{
    mounted_exactly,
    smart_pools::{IntentMount, workloads, writers::cohort},
};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, fs};

#[derive(Serialize, Deserialize)]
struct Resume {
    boot: String,
    homes: BTreeMap<String, String>,
    apps: BTreeMap<String, String>,
}

impl Resume {
    fn retain_clean(&mut self, clean: &[String]) {
        self.homes.retain(|_, pool| clean.contains(pool));
        self.apps.retain(|_, home| self.homes.contains_key(home));
    }

    fn take(path: &std::path::Path, boot: &str) -> Option<Self> {
        let bytes = fs::read(path).ok()?;
        fs::remove_file(path).ok()?;
        let saved: Self = serde_json::from_slice(&bytes).ok()?;
        (saved.boot != boot && !boot.trim().is_empty()).then_some(saved)
    }
}

impl Apps {
    pub fn shutdown_smart(&self, mount: IntentMount) {
        let homes = workloads::admitted();
        let mut saved = Resume {
            boot: fs::read_to_string("/proc/sys/kernel/random/boot_id").unwrap_or_default(),
            apps: self
                .installed()
                .into_iter()
                .filter_map(|(app, template)| {
                    if !homes.contains_key(&app.pool) {
                        return None;
                    }
                    let services = template.services.keys().cloned().collect::<Vec<_>>();
                    (runtime::status(&app.id, &self.compose_file(&app.id), &services)
                        != runtime::Status::Stopped)
                        .then_some((app.id, app.pool))
                })
                .collect(),
            homes,
        };
        saved.retain_clean(&cohort::shutdown(mount));
        // Updates stop containers earlier and keep their own list. They
        // still need the same homes admitted before finishing the update.
        if !saved.homes.is_empty()
            && !saved.boot.trim().is_empty()
            && let Ok(bytes) = serde_json::to_vec(&saved)
            && let Err(e) = write_private(&self.state.join("smart-resume.json"), &bytes)
        {
            tracing::warn!(?e, "could not record Smart workload resume");
        }
    }

    pub fn resume_smart(&self) {
        let boot = fs::read_to_string("/proc/sys/kernel/random/boot_id").unwrap_or_default();
        let Some(saved) = Resume::take(&self.state.join("smart-resume.json"), &boot) else {
            return;
        };
        for name in saved.homes.keys() {
            if let Err(e) = workloads::request(Some(name)) {
                tracing::warn!(%name,%e,"Smart workload home remains paused");
            }
        }
        for (id, pool) in saved.apps {
            if self.read(&id).is_some_and(|(app, _)| app.pool == pool) && !self.start_checked(&id) {
                tracing::warn!(%id,"Smart app could not resume");
            }
        }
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
}

#[test]
fn resume_only_once_after_clean_boot_and_never_for_fenced_homes() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("resume");
    let mut saved = Resume {
        boot: "before".into(),
        homes: BTreeMap::from([
            ("fast".into(), "summit".into()),
            ("other".into(), "busy".into()),
        ]),
        apps: BTreeMap::from([
            ("gotify".into(), "fast".into()),
            ("blocked".into(), "other".into()),
        ]),
    };
    saved.retain_clean(&["summit".into()]);
    let bytes = serde_json::to_vec(&saved).unwrap();
    fs::write(&path, &bytes).unwrap();
    assert!(Resume::take(&path, "before").is_none());
    fs::write(&path, &bytes).unwrap();
    let restored = Resume::take(&path, "after").unwrap();
    assert_eq!(
        restored.apps,
        BTreeMap::from([("gotify".into(), "fast".into())])
    );
    assert_eq!(restored.homes.len(), 1);
    assert!(Resume::take(&path, "after").is_none());
}
