//! Interactive approvals are not queue entries. Losing the service loses
//! outstanding challenges, including any pending terminal launch.
use super::{Guard, Request, now, scripts};
use std::collections::BTreeMap;
use std::io;
use std::sync::{LazyLock, Mutex};
use std::time::Instant;

#[derive(PartialEq, Eq)]
struct Decision {
    actor: String,
    session: String,
    epoch: u128,
    action: String,
    revision: String,
}
static PENDING: LazyLock<Mutex<BTreeMap<String, (Instant, Decision)>>> =
    LazyLock::new(Default::default);
pub(super) fn cancel(session: &str) {
    PENDING
        .lock()
        .unwrap()
        .retain(|_, (_, d)| d.session != session);
}
pub(crate) const ACCESS_OFF: &str = "Full access is off";
pub(crate) const WRONG_CODE: &str = "Review again and use a fresh root authenticator code";

pub(super) fn check(
    g: &mut Guard,
    r: &Request,
    actor: &str,
    session: &str,
    revision: String,
) -> io::Result<Option<String>> {
    if !g.state.enabled() {
        return Err(io::Error::other(ACCESS_OFF));
    }
    let decision = Decision {
        actor: actor.into(),
        session: session.into(),
        epoch: g.state.epoch(),
        action: r.action.clone(),
        revision,
    };
    let mut pending = PENDING.lock().unwrap();
    pending.retain(|_, (created, _)| created.elapsed().as_secs() < 60);
    if r.challenge.is_empty() && r.code.is_empty() {
        if pending.len() >= 64 {
            return Err(io::Error::other("Too many pending approvals"));
        }
        let key = scripts::id()?;
        pending.insert(key.clone(), (Instant::now(), decision));
        return Ok(Some(key));
    }
    let valid = pending
        .remove(&r.challenge)
        .is_some_and(|(_, approved)| decision == approved);
    if !valid || !g.approve(&r.code, now())? {
        return Err(io::Error::other(WRONG_CODE));
    }
    Ok(None)
}
