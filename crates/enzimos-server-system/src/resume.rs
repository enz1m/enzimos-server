//! Starts the apps and VMs of a pool that opened after the server did.

use std::collections::BTreeSet;
use std::sync::Mutex;

use enzimos_server_protocol::NotStarted;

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
    fn look(&mut self, closed: BTreeSet<String>) {
        let opened: Vec<String> = self.closed.difference(&closed).cloned().collect();
        self.opened.extend(opened);
        self.opened.retain(|pool| !closed.contains(pool));
        self.closed = closed;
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
    SEEN.lock().expect("seen pools").look(closed);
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

/// Starts what waited for a pool, once each. Custom apps are started by
/// their own supervisor.
pub fn start(apps: &Apps, vms: &Vms) {
    let Ok(turn) = crate::apps::backup::CHANGE.try_lock() else {
        return;
    };
    let (opened, away) = {
        let mut seen = SEEN.lock().expect("seen pools");
        (std::mem::take(&mut seen.opened), seen.closed.clone())
    };
    if opened.is_empty() {
        return;
    }
    let mut failed: Vec<String> = apps
        .installed()
        .into_iter()
        .filter(|(app, _)| !apps.stopped(&app.id) && due(&apps.pools_of(app), &opened, &away))
        .filter(|(app, _)| !apps.start_checked(&app.id))
        .map(|(app, _)| app.name)
        .collect();
    drop(turn);
    let configs = vms
        .configs()
        .into_iter()
        .map(|(config, _)| config)
        .filter(|config| due(&vms.pools_of(config), &opened, &away))
        .collect();
    failed.extend(crate::vms::jobs::start_in_order(vms, configs));
    report(&apps.storage, failed);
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
        // What was always open isn't touched.
        assert!(!due(&set("c"), &seen.opened, &seen.closed));
        seen.opened.clear();
        seen.look(set(""));
        assert!(due(&set("a b"), &seen.opened, &seen.closed));
        // Closed again before anything started.
        seen.look(set("b"));
        assert!(!due(&set("b"), &seen.opened, &seen.closed));
    }
}
