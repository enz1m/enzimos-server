//! An incomplete or quarantined transfer is never in the published index.
//! All changes, including cancellation, reopen the ledger under the lock.
use crate::automation::{
    authority::{DIR, Guard},
    scripts::id,
};
use serde::{Deserialize, Serialize};
use std::{fs, io, path::Path};
const FILE: &str = "replication.json";
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Binding {
    pub peer: String,
    pub device: String,
    pub certificate: String,
    pub local_ca: String,
    pub remote_ca: String,
    pub client_certificate: String,
    pub generation: String,
    pub dataset: String,
    pub dataset_guid: u64,
    pub pool_guid: u64,
    pub parent_guid: u64,
    pub raw: bool,
    pub target: String,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Transfer {
    pub id: String,
    pub generation: String,
    pub base: Option<u64>,
    pub end: u64,
    pub created: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recovery_envelope: Option<String>,
}
#[derive(Clone, Serialize, Deserialize)]
pub struct Candidate {
    pub received_at: i64,
    pub transfer: Transfer,
    pub resume: Option<String>,
    pub validated: bool,
    pub challenge: Option<String>,
}
#[derive(Clone, Serialize, Deserialize)]
pub struct Receiver {
    pub binding: Binding,
    pub enabled: bool,
    pub candidate: Option<Candidate>,
    pub discard: Option<Transfer>,
    pub pruning: Option<Transfer>,
    pub history: Vec<Transfer>,
}
#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Ledger {
    #[serde(default)]
    pub jobs: std::collections::BTreeMap<String, super::control::Job>,
    #[serde(default)]
    pub targets: std::collections::BTreeMap<String, super::native::Destination>,
    #[serde(default)]
    pub fenced: std::collections::BTreeSet<String>,
    pub receivers: std::collections::BTreeMap<String, Receiver>,
}
fn refused() -> io::Error {
    io::Error::other("Replication authorization changed or history diverged")
}
pub fn transaction<T>(change: impl FnOnce(&mut Ledger) -> io::Result<T>) -> io::Result<T> {
    let guard = Guard::open()?;
    let mut ledger = match fs::read(Path::new(DIR).join(FILE)) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map_err(|_| io::Error::other("Replication state unavailable"))?,
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ledger::default(),
        Err(e) => return Err(e),
    };
    let before = serde_json::to_vec(&ledger)?;
    let result = change(&mut ledger)?;
    if serde_json::to_vec(&ledger)? != before {
        guard.write(FILE, &ledger)?;
    }
    Ok(result)
}
fn challenges() -> &'static std::sync::Mutex<std::collections::BTreeMap<String, std::time::Instant>>
{
    static ACTIVE: std::sync::Mutex<std::collections::BTreeMap<String, std::time::Instant>> =
        std::sync::Mutex::new(std::collections::BTreeMap::new());
    &ACTIVE
}
impl Receiver {
    pub fn authorize(&self, live: &Binding) -> io::Result<()> {
        if self.enabled && &self.binding == live && self.discard.is_none() {
            Ok(())
        } else {
            Err(refused())
        }
    }
    pub fn begin(&mut self, live: &Binding, transfer: Transfer) -> io::Result<()> {
        self.authorize(live)?;
        if self.candidate.is_some()
            || transfer.generation != live.generation
            || transfer.end == 0
            || transfer.base != self.history.last().map(|t| t.end)
            || self
                .history
                .iter()
                .any(|t| t.id == transfer.id || t.end == transfer.end)
        {
            return Err(refused());
        }
        self.candidate = Some(Candidate {
            received_at: crate::storage::now(),
            transfer,
            resume: None,
            validated: false,
            challenge: None,
        });
        Ok(())
    }
    pub fn validated(&mut self, live: &Binding, transfer: &Transfer) -> io::Result<String> {
        self.authorize(live)?;
        let c = self
            .candidate
            .as_mut()
            .filter(|c| &c.transfer == transfer)
            .ok_or_else(refused)?;
        let challenge = id()?;
        let mut pending = challenges().lock().map_err(|_| refused())?;
        pending.retain(|_, when| when.elapsed().as_secs() < 15);
        pending.insert(challenge.clone(), std::time::Instant::now());
        c.validated = true;
        c.resume = None;
        c.challenge = Some(challenge.clone());
        Ok(challenge)
    }
    /// Called only under the journal transaction lock, with a freshly
    /// checked pairing and the live transport's one-time challenge.
    pub fn publish(
        &mut self,
        live: &Binding,
        transfer: &Transfer,
        challenge: &str,
    ) -> io::Result<()> {
        self.authorize(live)?;
        if !self.candidate.as_ref().is_some_and(|c| {
            c.validated
                && c.resume.is_none()
                && &c.transfer == transfer
                && c.challenge.as_deref() == Some(challenge)
        }) {
            return Err(refused());
        }
        if !challenges()
            .lock()
            .map_err(|_| refused())?
            .remove(challenge)
            .is_some_and(|t| t.elapsed().as_secs() < 15)
        {
            return Err(refused());
        }
        self.history.push(transfer.clone());
        self.candidate = None;
        Ok(())
    }
    /// Abort an expired incomplete transfer without disabling the receiver grant.
    /// `discard` blocks new `begin` calls until native cleanup finishes.
    pub fn expire_candidate(&mut self) {
        if let Some(c) = self.candidate.take() {
            self.discard = Some(c.transfer);
        }
    }
    /// Fence before aborting the native receive. Retain the identity for
    /// idempotent cleanup, never an old resume token or challenge.
    pub fn revoke(&mut self) -> io::Result<()> {
        self.enabled = false;
        self.binding.generation = id()?;
        if let Some(c) = self.candidate.take() {
            self.discard = Some(c.transfer);
        }
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex, mpsc::channel};
    fn fixture() -> (Receiver, Binding, Transfer) {
        let b = Binding {
            peer: "other".into(),
            device: id().unwrap(),
            certificate: id().unwrap(),
            local_ca: id().unwrap(),
            remote_ca: id().unwrap(),
            client_certificate: id().unwrap(),
            generation: id().unwrap(),
            pool_guid: 9,
            dataset: "tank/docs".into(),
            dataset_guid: 23,
            parent_guid: 8,
            raw: true,
            target: id().unwrap(),
        };
        let base = Transfer {
            id: id().unwrap(),
            generation: b.generation.clone(),
            base: None,
            end: 1,
            created: 123,
            recovery_envelope: None,
        };
        let t = Transfer {
            id: id().unwrap(),
            generation: b.generation.clone(),
            base: Some(1),
            end: 2,
            created: 127,
            recovery_envelope: None,
        };
        (
            Receiver {
                binding: b.clone(),
                enabled: true,
                candidate: None,
                discard: None,
                pruning: None,
                history: vec![base],
            },
            b,
            t,
        )
    }
    #[test]
    fn revoke_between_receive_and_commit_wins_even_after_restart() {
        let (mut r, b, t) = fixture();
        r.begin(&b, t.clone()).unwrap();
        let receiver = Arc::new(Mutex::new(r));
        let (done, completed) = channel();
        let (resume, wait) = channel();
        std::thread::scope(|scope| {
            let task = receiver.clone();
            let live = b.clone();
            let tx = t.clone();
            scope.spawn(move || {
                let challenge = task.lock().unwrap().validated(&live, &tx).unwrap();
                done.send(()).unwrap();
                wait.recv().unwrap();
                assert!(
                    task.lock()
                        .unwrap()
                        .publish(&live, &tx, &challenge)
                        .is_err()
                );
            });
            completed.recv().unwrap();
            let mut r = receiver.lock().unwrap();
            r.revoke().unwrap();
            *r = serde_json::from_slice(&serde_json::to_vec(&*r).unwrap()).unwrap();
            drop(r);
            resume.send(()).unwrap();
        });
        let r = receiver.lock().unwrap();
        assert_eq!(r.history.len(), 1);
        assert!(r.candidate.is_none());
        assert_eq!(r.discard.as_ref(), Some(&t));
        assert!(r.authorize(&b).is_err());
    }
    #[test]
    fn only_a_validated_candidate_with_the_live_pin_can_publish() {
        let (mut r, b, t) = fixture();
        r.begin(&b, t.clone()).unwrap();
        assert!(r.publish(&b, &t, "").is_err());
        let first = r.validated(&b, &t).unwrap();
        let current = r.validated(&b, &t).unwrap();
        let mut changed = b.clone();
        changed.device = id().unwrap();
        assert!(r.publish(&changed, &t, &current).is_err());
        assert!(r.publish(&b, &t, &first).is_err());
        r.publish(&b, &t, &current).unwrap();
        assert!(r.publish(&b, &t, &current).is_err());
        r.revoke().unwrap();
        assert_eq!(r.history.last(), Some(&t));
        assert!(r.discard.is_none());
    }
    #[test]
    fn revocation_erases_partial_token() {
        let (mut r, b, t) = fixture();
        r.begin(&b, t).unwrap();
        r.candidate.as_mut().unwrap().resume = Some("private-token".into());
        r.revoke().unwrap();
        assert!(!serde_json::to_string(&r).unwrap().contains("private-token"));
    }
    #[test]
    fn expiring_candidate_discards_partial_without_revoking_grant() {
        let (mut r, b, t) = fixture();
        let generation = r.binding.generation.clone();
        r.begin(&b, t.clone()).unwrap();
        r.candidate.as_mut().unwrap().resume = Some("private-token".into());
        r.expire_candidate();
        assert!(r.enabled);
        assert_eq!(r.binding.generation, generation);
        assert!(r.candidate.is_none());
        assert_eq!(r.discard.as_ref(), Some(&t));
        assert!(!serde_json::to_string(&r).unwrap().contains("private-token"));
        assert!(r.authorize(&b).is_err());
        r.discard = None;
        assert!(r.authorize(&b).is_ok());
        r.begin(&b, t).unwrap();
    }
}
