//! The global Store has one dispatcher. Let a policy request reserve its
//! next idle interval before competing for Store. Never wait with Store,
//! the queue, the admission gate or the loss interlock held.
use super::super::{Result, require, unavailable};
use std::collections::VecDeque;
use std::panic::Location;
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};

#[derive(Default)]
struct State {
    dispatch: bool,
    policy: bool,
    /// Anyone but the dispatcher who has Store, or waits for it.
    holding: bool,
    waiting: VecDeque<u64>,
    last: u64,
    /// A write waits, and how many others went ahead of it.
    writer: bool,
    passed: u32,
}

/// A long copy leaves Store to others between two writes, but frequent
/// readers cannot hold up a write for longer than this many turns.
const AHEAD: u32 = 2;

#[derive(Default)]
struct Priority {
    state: Mutex<State>,
    changed: Condvar,
}

static PRIORITY: std::sync::LazyLock<Priority> = std::sync::LazyLock::new(Default::default);

/// Whose turn it is, by the line that asked for it, and since when.
struct Held {
    task: &'static Location<'static>,
    since: Instant,
}

impl Held {
    #[track_caller]
    fn new() -> Self {
        Self {
            task: Location::caller(),
            since: Instant::now(),
        }
    }

    fn report(&self) {
        let held = self.since.elapsed();
        if held > Duration::from_secs(5) {
            tracing::warn!(
                task = %self.task,
                seconds = held.as_secs(),
                "Smart storage was kept from others"
            );
        }
    }
}

pub(in super::super) struct Lease<'a> {
    priority: &'a Priority,
    policy: bool,
    held: Held,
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
            self.held.report();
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
            held: Held::new(),
        })
    }

    #[track_caller]
    fn dispatch(&self, budget: Duration) -> Result<Lease<'_>> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| unavailable("policy gate unavailable"))?;
        state.writer = true;
        state.passed = 0;
        let (mut state, late) = self
            .changed
            .wait_timeout_while(state, budget, |s| {
                s.policy || s.dispatch || s.holding || (!s.waiting.is_empty() && s.passed < AHEAD)
            })
            .map_err(|_| unavailable("policy gate unavailable"))?;
        state.writer = false;
        if late.timed_out() {
            self.changed.notify_all();
            return Err(unavailable(super::super::BUSY));
        }
        state.dispatch = true;
        Ok(Lease {
            priority: self,
            policy: false,
            held: Held::new(),
        })
    }

    #[track_caller]
    fn turn(&self, budget: Duration, first: bool) -> Result<Turn<'_>> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| unavailable("policy gate unavailable"))?;
        state.last += 1;
        let ticket = state.last;
        if first {
            state.waiting.push_front(ticket);
        } else {
            state.waiting.push_back(ticket);
        }
        let (mut state, late) = self
            .changed
            .wait_timeout_while(state, budget, |s| {
                s.dispatch
                    || s.holding
                    || s.waiting.front() != Some(&ticket)
                    || (s.writer && !s.policy && s.passed >= AHEAD)
            })
            .map_err(|_| unavailable("policy gate unavailable"))?;
        state.waiting.retain(|t| *t != ticket);
        if late.timed_out() {
            self.changed.notify_all();
            return Err(unavailable(super::super::BUSY));
        }
        state.holding = true;
        if state.writer {
            state.passed += 1;
        }
        Ok(Turn {
            priority: self,
            held: Held::new(),
        })
    }
}

/// Everyone but the dispatcher takes one before Store and keeps it as long.
pub(in super::super) struct Turn<'a> {
    priority: &'a Priority,
    held: Held,
}

impl Drop for Turn<'_> {
    fn drop(&mut self) {
        self.held.report();
        self.priority
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .holding = false;
        self.priority.changed.notify_all();
    }
}

#[track_caller]
pub(in super::super) fn turn(budget: Duration, first: bool) -> Result<Turn<'static>> {
    PRIORITY.turn(budget, first)
}

pub(in super::super) fn policy(kind: &str) -> Result<Option<Lease<'static>>> {
    matches!(
        kind,
        "smart-folder-share" | "smart-folder-delete" | "smart-cache-replace"
    )
    .then(|| PRIORITY.policy(Duration::from_secs(10)))
    .transpose()
}

#[track_caller]
pub(super) fn dispatch() -> Result<Lease<'static>> {
    PRIORITY.dispatch(Duration::from_secs(15))
}

#[test]
fn a_timed_out_change_does_not_strand_the_dispatcher() {
    let gate = Priority::default();
    let turn = gate.dispatch(Duration::from_secs(5)).unwrap();
    assert!(gate.policy(Duration::ZERO).is_err());
    drop(turn);
    let change = gate.policy(Duration::ZERO).unwrap();
    assert!(gate.policy(Duration::ZERO).is_err());
    drop(change);
    drop(gate.dispatch(Duration::from_secs(5)).unwrap());
}

#[test]
fn a_waiting_write_goes_ahead_of_constant_readers() {
    let gate = Priority::default();
    let first = gate.turn(Duration::ZERO, false).unwrap();
    std::thread::scope(|s| {
        let write = s.spawn(|| gate.dispatch(Duration::from_secs(5)).unwrap());
        while !gate.state.lock().unwrap().writer {
            std::thread::yield_now();
        }
        drop(first);
        for _ in 0..AHEAD {
            // The write may already have found a gap and been served.
            let Ok(turn) = gate.turn(Duration::ZERO, false) else {
                break;
            };
            drop(turn);
        }
        assert!(gate.turn(Duration::ZERO, false).is_err());
        drop(write.join().unwrap());
        assert!(gate.turn(Duration::ZERO, false).is_ok());
    });
}
