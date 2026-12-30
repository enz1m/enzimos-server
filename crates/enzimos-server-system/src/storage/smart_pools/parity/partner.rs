//! The new disk that md fills while the disk it replaces stays in the array.
//! Until the records name the new one, both belong to the same slot, and md can
//! hand over between any two reads.
use super::{ParityMember, ParitySet, dm_name};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Mutex;

#[derive(Clone)]
pub(super) struct Partner {
    pub old: String,
    pub new: ParityMember,
}

impl Partner {
    pub fn dm(&self, pool: &str, home: &str) -> String {
        dm_name(pool, &self.new.member_guid, home)
    }
}

static PARTNERS: Mutex<BTreeMap<String, Partner>> = Mutex::new(BTreeMap::new());

fn all() -> std::sync::MutexGuard<'static, BTreeMap<String, Partner>> {
    PARTNERS.lock().unwrap_or_else(|e| e.into_inner())
}

pub(super) fn of(home: &str) -> Option<Partner> {
    all().get(home).cloned()
}

/// The new disk while the records don't name it as a member yet.
pub(super) fn beside(set: &ParitySet) -> Option<Partner> {
    of(&set.home_id).filter(|p| !set.has_member(&p.new.member_guid))
}

static REFUSED: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());

/// The closed repair has to finish this set.
pub(super) fn refuse(home: &str) {
    let mut refused = REFUSED.lock().unwrap_or_else(|e| e.into_inner());
    refused.insert(home.to_owned());
}

pub(super) fn refused(home: &str) -> bool {
    let refused = REFUSED.lock().unwrap_or_else(|e| e.into_inner());
    refused.contains(home)
}

pub(super) fn set(home: &str, partner: Partner) {
    let mut refused = REFUSED.lock().unwrap_or_else(|e| e.into_inner());
    refused.remove(home);
    all().insert(home.to_owned(), partner);
}

pub(super) fn clear(home: &str) {
    all().remove(home);
}
