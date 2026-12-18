//! The global Store has one dispatcher. Let a policy request reserve its
//! next idle interval before competing for Store. Never wait with Store,
//! the queue, the admission gate or the loss interlock held.
use super::super::{Result, require, unavailable};
use std::sync::{Condvar, Mutex};
use std::time::Duration;

#[derive(Default)]
struct State {
    dispatch: bool,
    policy: bool,
}

#[derive(Default)]
struct Priority {
    state: Mutex<State>,
    changed: Condvar,
}

static PRIORITY: std::sync::LazyLock<Priority> = std::sync::LazyLock::new(Default::default);

pub(in super::super) struct Lease<'a> {
    priority: &'a Priority,
    policy: bool,
}

impl Drop for Lease<'_> {
    fn drop(&mut self) {
        let mut state = self
            .priority
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if self.policy {
            state.policy = false;
        } else {
            state.dispatch = false;
        }
        self.priority.changed.notify_all();
    }
}

impl Priority {
    fn policy(&self, budget: Duration) -> Result<Lease<'_>> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| unavailable("policy gate unavailable"))?;
        require(!state.policy, "share policy change in progress")?;
        state.policy = true;
        let (mut state, _) = self
            .changed
            .wait_timeout_while(state, budget, |s| s.dispatch)
            .map_err(|_| unavailable("policy gate unavailable"))?;
        if state.dispatch {
            state.policy = false;
            self.changed.notify_all();
            return Err(unavailable("writer still executing"));
        }
        Ok(Lease {
            priority: self,
            policy: true,
        })
    }

    fn dispatch(&self) -> Result<Lease<'_>> {
        let state = self
            .state
            .lock()
            .map_err(|_| unavailable("policy gate unavailable"))?;
        let mut state = self
            .changed
            .wait_while(state, |s| s.policy || s.dispatch)
            .map_err(|_| unavailable("policy gate unavailable"))?;
        state.dispatch = true;
        Ok(Lease {
            priority: self,
            policy: false,
        })
    }
}

pub(in super::super) fn policy(kind: &str) -> Result<Option<Lease<'static>>> {
    (kind == "smart-folder-share" && super::super::readiness::qualification_guest())
        .then(|| PRIORITY.policy(Duration::from_secs(10)))
        .transpose()
}

pub(super) fn dispatch() -> Result<Lease<'static>> {
    PRIORITY.dispatch()
}

#[test]
fn a_timed_out_change_does_not_strand_the_dispatcher() {
    let gate = Priority::default();
    let turn = gate.dispatch().unwrap();
    assert!(gate.policy(Duration::ZERO).is_err());
    drop(turn);
    let change = gate.policy(Duration::ZERO).unwrap();
    assert!(gate.policy(Duration::ZERO).is_err());
    drop(change);
    drop(gate.dispatch().unwrap());
}
