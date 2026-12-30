//! One scheduler per pool. Only the broker owns this state. Credentials and
//! sizes come from the authenticated Samba request, never from a client path.
use std::collections::{BTreeMap, VecDeque};

const MIB: usize = 1 << 20;
pub const MAX_PAYLOAD: usize = 8 * MIB;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Refused {
    Busy,
    Closed,
    Invalid,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Ticket {
    serial: u64,
    share: u128,
    session: u64,
    bytes: usize,
}

#[derive(Default)]
struct Share {
    bytes: usize,
    count: usize,
    sessions: VecDeque<u64>,
    queues: BTreeMap<u64, VecDeque<Ticket>>,
}

#[derive(Default)]
pub struct Gate {
    pub(super) workload: Option<String>,
    /// The server fills a folder itself, without a permit for each write. Set
    /// to ask it to stop.
    pub(super) filling: Option<super::super::audit::Flag>,
    pub(super) restore_cancel: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    serial: u64,
    epoch: Option<String>,
    pub(super) permits: Option<std::sync::Arc<super::permits::Permits>>,
    verified_folders: std::collections::BTreeSet<String>,
    active: Option<Ticket>,
    shares: BTreeMap<u128, Share>,
    order: VecDeque<u128>,
    count: usize,
    bytes: usize,
}

impl Gate {
    pub(super) fn open_for_workloads(&self) -> bool {
        self.epoch.is_some()
    }
    /// Only call after a fresh decision has been read from every member.
    pub fn open(&mut self, epoch: &str) -> Result<(), Refused> {
        if self.epoch.is_some()
            || self.workload.is_some()
            || self.filling.is_some()
            || self.count != 0
            || !crate::operation::valid_id(epoch)
        {
            return Err(Refused::Invalid);
        }
        self.epoch = Some(epoch.to_owned());
        Ok(())
    }

    pub(super) fn verified(&mut self, epoch: &str, folder: &str) -> Result<(), Refused> {
        if self.epoch.as_deref() != Some(epoch) {
            return Err(Refused::Closed);
        }
        self.verified_folders.insert(folder.to_owned());
        Ok(())
    }

    pub(super) fn unverify(&mut self, folder: &str) {
        self.verified_folders.remove(folder);
        if let Some(permits) = &self.permits {
            permits.withdraw_folder(folder);
        }
    }

    pub(super) fn no_edits(&self) -> bool {
        self.active.is_none()
            && self.order.is_empty()
            && self.workload.is_none()
            && self.filling.is_none()
    }

    pub(super) fn idle(&self) -> bool {
        !self.has_editors() && self.workload.is_none() && self.filling.is_none()
    }

    pub(super) fn has_editors(&self) -> bool {
        !self.verified_folders.is_empty()
    }

    pub(super) fn permits_folder(&self, folder: &str) -> bool {
        self.epoch.is_some() && self.verified_folders.contains(folder)
    }

    /// The accounting includes the active request until the post-sync probe.
    pub fn enqueue(&mut self, share: u128, session: u64, bytes: usize) -> Result<Ticket, Refused> {
        if self.epoch.is_none() {
            return Err(Refused::Closed);
        }
        if session == 0 || bytes > MAX_PAYLOAD {
            return Err(Refused::Invalid);
        }
        if self.count >= 64 || self.bytes + bytes > 64 * MIB {
            return Err(Refused::Busy);
        }
        let next = self.serial.checked_add(1).ok_or(Refused::Closed)?;
        let s = self.shares.entry(share).or_default();
        if s.count >= 32 || s.bytes + bytes > 32 * MIB {
            return Err(Refused::Busy);
        }
        if s.sessions.is_empty() {
            self.order.push_back(share);
        }
        let q = s.queues.entry(session).or_default();
        if q.is_empty() {
            s.sessions.push_back(session);
        }
        self.serial = next;
        let t = Ticket {
            serial: next,
            share,
            session,
            bytes,
        };
        q.push_back(t);
        s.count += 1;
        s.bytes += bytes;
        self.count += 1;
        self.bytes += bytes;
        Ok(t)
    }

    /// Returns only a turn to revalidate credentials, device identity and
    /// headroom. There is no I/O under the scheduler lock.
    pub fn dispatch(&mut self) -> Option<Ticket> {
        if self.active.is_some() || self.epoch.is_none() {
            return None;
        }
        let share = self.order.pop_front()?;
        let s = self.shares.get_mut(&share)?;
        let session = s.sessions.pop_front()?;
        let q = s.queues.get_mut(&session)?;
        let t = q.pop_front()?;
        if q.is_empty() {
            s.queues.remove(&session);
        } else {
            s.sessions.push_back(session);
        }
        if !s.sessions.is_empty() {
            self.order.push_back(share);
        }
        self.active = Some(t);
        Some(t)
    }

    pub(super) fn live(&self, ticket: Ticket, epoch: &str) -> bool {
        self.active == Some(ticket) && self.epoch.as_deref() == Some(epoch)
    }

    /// Invalidate success before attempting incident persistence. The
    /// executing request stays charged until completion or proven teardown.
    pub fn fence(&mut self) {
        self.epoch = None;
        if let Some(permits) = &self.permits {
            permits.withdraw();
        }
        if let Some(cancelled) = self.restore_cancel.take() {
            cancelled.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        if let Some(filling) = &self.filling {
            filling.stop();
        }
        if let Some(name) = &self.workload
            && super::super::workloads::fence(name)
        {
            self.workload = None;
        }
        self.verified_folders.clear();
        self.order.clear();
        self.shares.clear();
        self.count = 0;
        self.bytes = 0;
        if let Some(t) = self.active {
            self.count = 1;
            self.bytes = t.bytes;
            self.shares.insert(
                t.share,
                Share {
                    count: 1,
                    bytes: t.bytes,
                    ..Default::default()
                },
            );
        }
    }

    // With dispatcher priority held, no new permit can be issued. Drop
    // queued requests only. Never invalidate a permit already in flight.
    pub(super) fn close_for_maintenance(&mut self) -> bool {
        if self.active.is_some() {
            return false;
        }
        self.fence();
        self.drained()
    }

    pub fn drained(&self) -> bool {
        self.count == 0
            && (self.epoch.is_some() || (self.workload.is_none() && self.filling.is_none()))
    }

    /// Called only after the outcome, sync and fresh budget are known.
    /// The closure must only perform a nonblocking VFS callback release.
    pub fn finish(
        &mut self,
        t: Ticket,
        epoch: &str,
        handoff: impl FnOnce(),
    ) -> Result<(), Refused> {
        if self.active != Some(t) {
            return Err(Refused::Invalid);
        }
        let s = self.shares.get_mut(&t.share).ok_or(Refused::Invalid)?;
        s.count -= 1;
        s.bytes -= t.bytes;
        if s.count == 0 {
            self.shares.remove(&t.share);
        }
        self.count -= 1;
        self.bytes -= t.bytes;
        self.active = None;
        self.restore_cancel = None;
        if self.epoch.as_deref() != Some(epoch) {
            self.fence();
            return Err(Refused::Closed);
        }
        handoff();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const E: &str = "0123456789abcdef0123456789abcdef";
    #[test]
    fn maintenance_refuses_active_permits_and_invalidates_only_unstarted_work() {
        let mut g = Gate::default();
        g.open(E).unwrap();
        g.enqueue(1, 1, 4096).unwrap();
        let active = g.dispatch().unwrap();
        g.enqueue(1, 2, 4096).unwrap();
        assert!(!g.close_for_maintenance());
        assert!(g.live(active, E));
        g.finish(active, E, || {}).unwrap();
        assert!(g.close_for_maintenance());
        assert!(g.dispatch().is_none() && g.drained());
        assert_eq!(g.enqueue(1, 3, 4096), Err(Refused::Closed));
    }
    #[test]
    fn charge_includes_executing_request_and_zero_byte_namespace_work() {
        let mut g = Gate::default();
        assert_eq!(g.enqueue(1, 1, 1), Err(Refused::Closed));
        g.open(E).unwrap();
        assert_eq!(g.enqueue(1, 1, MAX_PAYLOAD + 1), Err(Refused::Invalid));
        for share in [1, 2] {
            for _ in 0..4 {
                g.enqueue(share, 1, MAX_PAYLOAD).unwrap();
            }
            assert_eq!(g.enqueue(share, 1, 1), Err(Refused::Busy));
        }
        let a = g.dispatch().unwrap();
        assert!(g.dispatch().is_none());
        assert_eq!(g.enqueue(3, 1, 1), Err(Refused::Busy));
        for share in [1, 2] {
            for _ in 4..32 {
                g.enqueue(share, 1, 0).unwrap();
            }
            assert_eq!(g.enqueue(share, 1, 0), Err(Refused::Busy));
        }
        assert_eq!(g.enqueue(3, 1, 0), Err(Refused::Busy));
        g.finish(a, E, || {}).unwrap();
        assert!(g.enqueue(3, 1, MAX_PAYLOAD).is_ok());
    }
    #[test]
    fn observed_loss_suppresses_success_even_without_a_durable_incident() {
        let mut g = Gate::default();
        g.open(E).unwrap();
        let a = g.enqueue(1, 1, 4).unwrap();
        g.enqueue(2, 2, 5).unwrap();
        assert_eq!(g.dispatch(), Some(a));
        g.fence();
        assert!(!g.drained());
        assert!(g.open(E).is_err());
        assert_eq!(g.finish(a, E, || panic!()), Err(Refused::Closed));
        assert!(g.drained());
        assert!(g.dispatch().is_none());
        g.open("aaaa456789abcdef0123456789abcdef").unwrap();
        assert_eq!(g.finish(a, E, || panic!()), Err(Refused::Invalid));
    }
}

#[test]
fn permissions_are_positive_per_folder_and_expire_with_the_epoch() {
    let mut gate = Gate::default();
    let epoch = "a".repeat(32);
    gate.open(&epoch).unwrap();
    assert!(!gate.permits_folder("docs"));
    gate.verified(&epoch, "docs").unwrap();
    assert!(gate.permits_folder("docs"));
    assert!(!gate.permits_folder("photos"));
    gate.fence();
    assert!(!gate.permits_folder("docs"));
    gate.open(&"b".repeat(32)).unwrap();
    assert!(gate.verified(&epoch, "docs").is_err());
    assert!(!gate.permits_folder("docs"));
}

#[test]
fn workload_access_expires_on_loss_and_clean_retirement() {
    for loss in [true, false] {
        let mut gate = Gate::default();
        assert!(!gate.open_for_workloads());
        gate.open("0123456789abcdef0123456789abcdef").unwrap();
        gate.workload = Some("test-home".into());
        if loss {
            gate.fence()
        } else {
            assert!(gate.close_for_maintenance())
        }
        assert!(!gate.open_for_workloads());
        assert!(gate.workload.is_none());
    }
}

#[test]
fn loss_cancels_the_copy_but_keeps_its_turn_charged_until_completion() {
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };
    let mut gate = Gate::default();
    let epoch = "a".repeat(32);
    gate.open(&epoch).unwrap();
    gate.enqueue(1, 1, MAX_PAYLOAD).unwrap();
    let turn = gate.dispatch().unwrap();
    let cancel = Arc::new(AtomicBool::new(false));
    gate.restore_cancel = Some(cancel.clone());
    gate.fence();
    assert!(cancel.load(Ordering::Relaxed));
    assert!(!gate.drained());
    assert!(
        gate.finish(turn, &epoch, || panic!("released a fenced write"))
            .is_err()
    );
    assert!(gate.drained());
}
