//! Starts the apps and VMs of a pool that opened after the server did.

use std::collections::BTreeSet;
use std::sync::Mutex;

use enzimos_server_protocol::{NotStarted, VmState};

use crate::apps::Apps;
use crate::storage::{POOL_ROOT, mounted_at, now, state::StateFiles};
use crate::vms::Vms;

#[derive(Default)]
struct Seen {
    closed: BTreeSet<String>,
    /// Opened since, with apps and VMs still to start.
    opened: BTreeSet<String>,
}

static SEEN: Mutex<Seen> = Mutex::new(Seen {
    closed: BTreeSet::new(),
    opened: BTreeSet::new(),
});

impl Seen {
    /// Whether a pool opened since the last look.
    fn look(&mut self, closed: BTreeSet<String>) -> bool {
        let opened: Vec<String> = self.closed.difference(&closed).cloned().collect();
        let any = !opened.is_empty();
        self.opened.extend(opened);
        self.opened.retain(|pool| !closed.contains(pool));
        self.closed = closed;
        any
    }

    fn stable(&self, uses: &BTreeSet<String>, closed: &BTreeSet<String>) -> bool {
        uses.is_disjoint(&self.opened) && uses.is_disjoint(&self.closed) && uses.is_disjoint(closed)
    }
}

/// Notes which of the VMs that start with the server are off, once they had
/// their turn. Those stay off when their pool closes and opens again.
fn note_off(vms: &Vms) {
    let configs: Vec<_> = vms
        .configs()
        .into_iter()
        .map(|(config, _)| config)
        .filter(|config| config.autostart.enabled)
        .collect();
    if configs.is_empty() {
        return;
    }
    let Some(states) = vms.try_states() else {
        return;
    };
    // Asked after the states: a pool is closed before its VMs are stopped.
    let closed = closed(&vms.storage);
    for config in configs {
        if states.get(&config.name) == Some(&VmState::Stopped)
            && SEEN
                .lock()
                .expect("seen pools")
                .stable(&vms.pools_of(&config), &closed)
        {
            crate::vms::jobs::observe_stop(vms, &config, false);
        }
    }
}

/// The pools that can't be used now.
pub fn closed(state: &StateFiles) -> BTreeSet<String> {
    state
        .durable()
        .pools
        .into_iter()
        .map(|p| p.name)
        .filter(|name| {
            state.require_unlocked(name).is_err() || !mounted_at(&format!("{POOL_ROOT}/{name}"))
        })
        .collect()
}

/// Notes which pools are closed: once before any is opened, then after each
/// check, so that one with a wrong disk never counts as open.
pub fn look(state: &StateFiles) {
    let closed = closed(state);
    if SEEN.lock().expect("seen pools").look(closed) {
        crate::files::retry_staged_restores();
    }
}

/// The pool a folder or dataset path is on.
pub(crate) fn pool_of(path: &str) -> Option<&str> {
    path.strip_prefix(POOL_ROOT)?
        .strip_prefix('/')?
        .split('/')
        .next()
        .filter(|name| !name.is_empty())
}

/// Something using these pools starts when one of them opened and all are open.
fn due(uses: &BTreeSet<String>, opened: &BTreeSet<String>, closed: &BTreeSet<String>) -> bool {
    !uses.is_disjoint(opened) && uses.is_disjoint(closed)
}

/// Starts what waited for a pool, once each. Custom apps are started by their own supervisor.
pub fn start(apps: &Apps, vms: &Vms) {
    note_off(vms);
    apps.resume_mounts();
    if crate::apps::backup::CHANGE.try_lock().is_err() {
        return;
    }
    let (opened, away) = {
        let mut seen = SEEN.lock().expect("seen pools");
        let opened = std::mem::take(&mut seen.opened);
        (opened, seen.closed.clone())
    };
    if !opened.is_empty() {
        for (app, _) in apps.installed() {
            if due(&apps.pools_of(&app), &opened, &away) {
                crate::apps::resume::start_soon(app.id);
            }
        }
    }
    apps.start_due();
    if opened.is_empty() {
        return;
    }
    for (config, _) in vms.configs() {
        if config.autostart.enabled && due(&vms.pools_of(&config), &opened, &away) {
            crate::vms::jobs::observe_stop(vms, &config, true);
        }
    }
}

/// Saves the names for the dashboard, which tells the administrators.
pub(crate) fn report(state: &StateFiles, names: Vec<String>) {
    if names.is_empty() {
        return;
    }
    tracing::warn!(?names, "not started after their pool opened");
    let saved = state.update_runtime(|r| {
        r.not_started = Some(NotStarted { at: now(), names });
        Ok(())
    });
    if let Err(e) = saved {
        tracing::warn!(%e, "the apps that did not start");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(names: &str) -> BTreeSet<String> {
        names.split_whitespace().map(str::to_owned).collect()
    }

    #[test]
    fn what_uses_two_pools_waits_for_both() {
        let mut seen = Seen::default();
        seen.look(set("a b"));
        assert!(seen.opened.is_empty());
        seen.look(set("b"));
        assert!(due(&set("a"), &seen.opened, &seen.closed));
        assert!(!due(&set("a b"), &seen.opened, &seen.closed));
        assert!(!due(&set("c"), &seen.opened, &seen.closed));
        seen.opened.clear();
        seen.look(set(""));
        assert!(due(&set("a b"), &seen.opened, &seen.closed));
        seen.opened.clear();
        assert!(seen.stable(&set("a"), &set("")));
        assert!(!seen.stable(&set("a"), &set("a")));
        seen.look(set("a"));
        assert!(!seen.stable(&set("a"), &set("")));
        seen.look(set(""));
        assert!(!seen.stable(&set("a"), &set("")));
        seen.look(set("b"));
        assert!(!due(&set("b"), &seen.opened, &seen.closed));
    }
}
