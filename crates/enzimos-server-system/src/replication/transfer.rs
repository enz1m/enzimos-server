use super::{
    budget::GIB,
    control::{INTERRUPTED, Job, Link, Outcome, Run, deny, field, parse, retire},
    journal::{Binding, Ledger, Transfer, transaction},
    native::{Destination, opaque, receive_args, snapshot_guid, zfs},
    pipes,
    stream::Expected,
};
use crate::{
    automation::{cron::Schedule, scripts::id},
    storage::now,
};
use serde_json::{Value, json};
use std::io::Result;
const RETRY: i64 = 120;
/// Frames in a GiB. Only this much counts as getting further, so that a copy
/// that fails at the same place every time does not go on for ever.
const FAR: u64 = GIB / pipes::FRAME as u64;
fn far(v: &Value) -> bool {
    v["seq"].as_u64().is_some_and(|n| n > 0 && n % FAR == 0)
}
fn job<'a>(db: &'a mut Ledger, l: &Link, k: &str) -> Result<&'a mut Job> {
    l.checked(db)?;
    db.jobs
        .get_mut(k)
        .filter(|j| j.link == *l && j.enabled)
        .ok_or_else(deny)
}
fn due(l: &Link) -> Result<Value> {
    let time = now();
    transaction(|db| {
        l.checked(db)?;
        let mut jobs = vec![];
        for (key, j) in db
            .jobs
            .iter_mut()
            .filter(|(_, j)| j.link == *l && j.enabled)
        {
            let minute = time.div_euclid(60);
            if j.next_run <= time {
                let schedule = Schedule::parse(&j.cron, &j.zone).ok_or_else(deny)?;
                if j.next_run.div_euclid(60) < minute {
                    // Record the first skipped occurrence, never enqueue a backlog.
                    j.missed = Some(j.next_run);
                }
                if let Some(occurrence) = schedule.occurrence(time)
                    && j.last_occurrence
                        .as_ref()
                        .is_none_or(|old| old < &occurrence)
                {
                    j.last_occurrence = Some(occurrence);
                    if j.intent.is_some() || !j.retiring.is_empty() {
                        j.missed = Some(minute * 60);
                    } else {
                        j.pending = true;
                    }
                }
                j.next_run = schedule
                    .next_instant(time, j.last_occurrence.as_deref())
                    .ok_or_else(deny)?
                    .0;
            }
            if resumes(j, time) {
                j.pending = true;
            }
            if j.pending && j.intent.is_none() && j.retiring.is_empty() {
                j.pending = false;
                j.retry_at = None;
                jobs.push(json!({"id":key,"generation":j.generation}));
            }
        }
        Ok(json!(jobs))
    })
}
/// An interrupted copy goes on by itself. Without a time to wait for, the
/// server stopped in the middle of it.
fn resumes(j: &Job, time: i64) -> bool {
    j.sending.is_some() && j.retry_at.is_none_or(|at| at <= time)
}
fn interrupted(j: &mut Job, at: i64, bytes: Option<u64>) {
    j.status = INTERRUPTED.into();
    if j.sending.is_some() {
        j.retry_at = Some(at + RETRY);
        let started = j.pins.last().map_or(at, |t| t.created as i64);
        // One line for all the tries of a copy, however long the other server is away.
        if let Some(Run(when, sent, Outcome::Failed)) = j.history.first_mut()
            && *when >= started
        {
            *when = at;
            *sent = Some(sent.unwrap_or(0).saturating_add(bytes.unwrap_or(0)));
            return;
        }
    }
    record_run(j, at, bytes, Outcome::Failed);
}
// The durable intent precedes the locked envelope read. The send keeps this
// generation fenced across process restarts and resumable stream boundaries.
pub(super) fn pins_wrapping_key(job: &Job, pool: &str) -> bool {
    job.source.raw
        && job.source.dataset.split('/').next() == Some(pool)
        && (job.intent.is_some() || job.sending.is_some())
}

static CREATING: std::sync::Mutex<()> = std::sync::Mutex::new(());
fn prepare(l: &Link, k: &str, v: &Value) -> Result<Value> {
    let _creation = CREATING.try_lock().map_err(|_| deny())?;
    let grant = &v["grant"];
    let target = field(grant, "target")?;
    let parent = field(grant, "parentGuid")?;
    let j = transaction(|db| {
        let j = job(db, l, k)?;
        if grant["generation"] != j.generation
            || grant["raw"] != j.source.raw
            || grant["poolGuid"].as_str() != Some(&j.source.pool_guid.to_string())
            || grant["datasetGuid"].as_str() != Some(&j.source.dataset_guid.to_string())
            || !opaque(target)
            || j.target.as_deref().is_some_and(|s| s != target)
            || j.parent_guid.as_deref().is_some_and(|s| s != parent)
            || j.intent.is_some()
        {
            return Err(deny());
        }
        j.target = Some(target.into());
        j.parent_guid = Some(parent.into());
        j.status = "Preparing snapshot".into();
        Ok(j.clone())
    })?;
    if let Some(key) = &j.sending {
        let tx = j.pins.last().filter(|t| t.id == *key).ok_or_else(deny)?;
        if j.source.raw {
            crate::storage::pool_crypto::verify_encryption_root_envelope_for_send(
                &j.source.dataset,
                tx.recovery_envelope.as_deref().ok_or_else(deny)?,
            )
            .map_err(|_| deny())?;
        }
        transaction(|db| {
            job(db, l, k)?.status = "Sending".into();
            Ok(())
        })?;
        return Ok(json!(tx));
    }
    j.source.check(&j.limits, &j.pins, j.progress, true)?;
    let key = id()?;
    transaction(|db| {
        let live = job(db, l, k)?;
        if live.intent.is_some() || live.sending.is_some() {
            return Err(deny());
        }
        live.intent = Some(key.clone());
        Ok(())
    })?;
    let recovery_envelope = if j.source.raw {
        match crate::storage::pool_crypto::read_encryption_root_envelope(&j.source.dataset)
            .and_then(|(_, env)| env.encode_property())
        {
            Ok(encoded) => Some(encoded),
            Err(_) => {
                transaction(|db| {
                    let live = db.jobs.get_mut(k).ok_or_else(deny)?;
                    if live.intent.as_ref() == Some(&key) {
                        live.intent = None;
                        live.status = "Recovery envelope unavailable".into();
                    }
                    Ok(())
                })?;
                return Err(deny());
            }
        }
    } else {
        None
    };
    let end = j.source.create_pin(&key)?;
    let t = Transfer {
        id: key.clone(),
        generation: j.generation,
        base: j.pins.last().map(|t| t.end),
        end,
        created: now() as u64,
        recovery_envelope,
    };
    let accepted = transaction(|db| {
        let live = db
            .jobs
            .get_mut(k)
            .filter(|j| j.intent.as_ref() == Some(&key))
            .ok_or_else(deny)?;
        live.intent = None;
        if !live.enabled {
            live.retiring.push(t.clone());
            return Ok(false);
        }
        live.sending = Some(key);
        live.pins.push(t.clone());
        live.progress = t.created as i64;
        live.status = "Sending".into();
        Ok(true)
    })?;
    if !accepted {
        return Err(deny());
    }
    Ok(json!(t))
}
fn record_run(j: &mut Job, at: i64, bytes: Option<u64>, result: Outcome) {
    j.history.insert(0, Run(at, bytes, result));
    j.history.truncate(90);
}
fn sender(l: &Link, k: &str, v: &Value, a: &str) -> Result<Value> {
    let tx: Transfer = parse(&v["tx"])?;
    let j = transaction(|db| {
        let j = job(db, l, k)?;
        if j.sending.as_ref() != Some(&tx.id) || j.pins.last() != Some(&tx) {
            return Err(deny());
        }
        Ok(j.clone())
    })?;
    match a {
        "start" => {
            j.source.check(&j.limits, &j.pins, j.progress, false)?;
            if j.source.raw {
                let expected = tx.recovery_envelope.as_deref().ok_or_else(deny)?;
                crate::storage::pool_crypto::verify_encryption_root_envelope_for_send(
                    &j.source.dataset,
                    expected,
                )
                .map_err(|_| deny())?;
            }
            let name = j.source.snapshot(&tx.id)?;
            if snapshot_guid(&name)? != tx.end {
                return Err(deny());
            }
            let mut args = vec!["send".into()];
            if let Some(token) = v["token"].as_str() {
                super::native::verify_resume(token, &name, &tx, j.source.raw)?;
                args.extend(["-t".into(), token.into()]);
            } else {
                if j.source.raw {
                    args.push("-w".into());
                }
                if let Some(guid) = tx.base {
                    let base = j.pins.first().filter(|p| p.end == guid).ok_or_else(deny)?;
                    let prev = j.source.snapshot(&base.id)?;
                    if snapshot_guid(&prev)? != guid {
                        return Err(deny());
                    }
                    args.extend(["-i".into(), prev]);
                }
                args.push(name);
            }
            transaction(|db| {
                let j = job(db, l, k)?;
                if j.sending.as_ref() != Some(&tx.id) {
                    return Err(deny());
                }
                pipes::open(
                    &tx.id,
                    &j.source.pool_guid.to_string(),
                    &l.device,
                    &j.generation,
                    &args,
                    None,
                )
            })?;
        }
        "read" => {
            let frame = pipes::frame(
                &tx.id,
                &j.generation,
                v["seq"].as_u64().ok_or_else(deny)?,
                None,
            )?;
            if far(v) {
                transaction(|db| {
                    job(db, l, k)?.progress = now();
                    Ok(())
                })?;
            }
            return Ok(json!(frame));
        }
        "heartbeat" => pipes::touch(&tx.id, &j.generation)?,
        "permit" => {
            if j.source.raw {
                let expected = tx.recovery_envelope.as_deref().ok_or_else(deny)?;
                crate::storage::pool_crypto::verify_encryption_root_envelope_for_send(
                    &j.source.dataset,
                    expected,
                )
                .map_err(|_| deny())?;
            }
            return transaction(|db| {
                let j = job(db, l, k)?;
                let challenge = field(v, "challenge")?;
                if !opaque(challenge) || j.sending.as_ref() != Some(&tx.id) {
                    return Err(deny());
                }
                j.final_decision = Some(challenge.into());
                Ok(json!({"tx":tx,"challenge":challenge,"target":j.target}))
            });
        }
        "ack" => transaction(|db| {
            let j = job(db, l, k)?;
            if j.sending.as_ref() != Some(&tx.id)
                || j.final_decision.is_none()
                || v["receipt"] != json!(tx)
            {
                return Err(deny());
            }
            let at = now();
            j.last_success = Some(at);
            j.progress = at;
            record_run(j, at, v["bytes"].as_u64(), Outcome::Success);
            j.status = "Verified".into();
            j.sending = None;
            j.final_decision = None;
            if j.pins.len() == 2 {
                j.retiring.push(j.pins.remove(0));
            }
            Ok(())
        })?,
        _ => return Err(deny()),
    }
    Ok(Value::Null)
}
#[derive(Debug, PartialEq, Eq)]
enum BeginPlan {
    Revalidate,
    Receive(Option<String>),
}
fn begin_plan(
    has_candidate: bool,
    validated: bool,
    token: Option<String>,
    snap_exists: bool,
) -> BeginPlan {
    if has_candidate && (validated || (token.is_none() && snap_exists)) {
        BeginPlan::Revalidate
    } else {
        BeginPlan::Receive(token)
    }
}
fn finish_received(
    dest: &Destination,
    b: &Binding,
    key: &str,
    tx: &Transfer,
    snap: &str,
) -> Result<Value> {
    dest.verify(Some(b.raw))?;
    if b.raw {
        let encoded = tx.recovery_envelope.as_deref().ok_or_else(deny)?;
        let env = crate::storage::encryption::RecoveryEnvelope::decode_property(encoded)
            .map_err(|_| deny())?;
        if env.source_pool_guid != b.pool_guid.to_string() {
            return Err(deny());
        }
        let child = dest.child()?;
        let prop_arg = format!(
            "{}={}",
            crate::storage::encryption::ZFS_ENVELOPE_PROP,
            encoded
        );
        zfs(&["set", &prop_arg, &child])?;
        zfs(&["set", &prop_arg, snap])?;
        let readback = crate::storage::pool_crypto::read_zfs_envelope_prop(
            snap,
            crate::storage::encryption::ZFS_ENVELOPE_PROP,
        )
        .map_err(|_| deny())?;
        if readback != env {
            return Err(deny());
        }
    }
    if snapshot_guid(snap)? != tx.end {
        return Err(deny());
    }
    let tag = format!("enzimos-{}", tx.id);
    if !zfs(&["holds", "-H", snap])?
        .lines()
        .any(|s| s.split_whitespace().nth(1) == Some(tag.as_str()))
    {
        zfs(&["hold", &tag, snap])?;
    }
    transaction(|db| {
        let challenge = db
            .receivers
            .get_mut(key)
            .ok_or_else(deny)?
            .validated(b, tx)?;
        Ok(json!({"challenge":challenge}))
    })
}
fn receive(l: &Link, v: &Value, a: &str) -> Result<Value> {
    let key = field(v, "target")?;
    let tx: Transfer = parse(&v["tx"])?;
    if !opaque(&tx.id) || tx.created == 0 || tx.created > now() as u64 + 300 {
        return Err(deny());
    }
    let (dest, r) = transaction(|db| {
        l.checked(db)?;
        let r = db
            .receivers
            .get(key)
            .filter(|r| l.matches(&r.binding) && r.binding.generation == tx.generation)
            .ok_or_else(deny)?;
        r.authorize(&r.binding)?;
        let dest = db
            .targets
            .get(key)
            .filter(|d| d.parent_guid == r.binding.parent_guid)
            .ok_or_else(deny)?;
        Ok((dest.clone(), r.clone()))
    })?;
    let b = &r.binding;
    if r.history.last() == Some(&tx) {
        return Ok(json!({"receipt":tx}));
    }
    if a != "begin" && !r.candidate.as_ref().is_some_and(|c| c.transfer == tx) {
        return Err(deny());
    }
    let path = dest.child()?;
    let snap = format!("{path}@replica-{}", tx.id);
    match a {
        "begin" => {
            dest.verify(None)?;
            if r.history.len() >= 256 {
                return Err(deny());
            }
            if let Some(base) = r.history.last() {
                dest.verify(Some(b.raw))?;
                if snapshot_guid(&format!("{path}@replica-{}", base.id))? != base.end {
                    return Err(deny());
                }
            }
            if pipes::is_live(&tx.id) {
                return Err(deny());
            }
            if let Some(c) = &r.candidate
                && c.transfer != tx
            {
                return Err(deny());
            }
            let validated = r.candidate.as_ref().is_some_and(|c| c.validated);
            // A crash before spawning the first receive has an intent but
            // no child. Only an authoritative listing proves absence.
            let child_exists = r.candidate.is_some()
                && !validated
                && zfs(&[
                    "list",
                    "-H",
                    "-r",
                    "-t",
                    "filesystem",
                    "-o",
                    "name",
                    &dest.parent()?,
                ])?
                .lines()
                .any(|d| d == path);
            let token = if child_exists {
                let value = zfs(&["get", "-H", "-o", "value", "receive_resume_token", &path])?;
                if value == "-" { None } else { Some(value) }
            } else {
                None
            };
            let snap_exists = child_exists
                && token.is_none()
                && zfs(&[
                    "list", "-H", "-d", "1", "-t", "snapshot", "-o", "name", &path,
                ])?
                .lines()
                .any(|s| s == snap);
            let token = match begin_plan(r.candidate.is_some(), validated, token, snap_exists) {
                BeginPlan::Revalidate => return finish_received(&dest, b, key, &tx, &snap),
                BeginPlan::Receive(token) => token,
            };
            let args = receive_args(&path, b.raw);
            let expected = Expected {
                name: format!("{}@replica-{}", b.dataset, tx.id),
                raw: b.raw,
                resume: token.is_some(),
                base: tx.base,
                end: tx.end,
                max_bytes: dest.quota,
            };
            transaction(|db| {
                let live = db.receivers.get_mut(key).ok_or_else(deny)?;
                live.authorize(b)?;
                if live.candidate.is_none() {
                    live.begin(b, tx.clone())?;
                }
                let c = live
                    .candidate
                    .as_mut()
                    .filter(|c| c.transfer == tx && !c.validated)
                    .ok_or_else(deny)?;
                c.resume = token.clone();
                Ok(())
            })?;
            transaction(|db| {
                db.receivers.get(key).ok_or_else(deny)?.authorize(b)?;
                pipes::open(
                    &tx.id,
                    &dest.pool_guid.to_string(),
                    &l.device,
                    &tx.generation,
                    &args,
                    Some(expected),
                )
            })?;
            Ok(json!({"token":token}))
        }
        "heartbeat" => {
            pipes::touch(&tx.id, &tx.generation)?;
            Ok(Value::Null)
        }
        "write" => {
            let data = v["data"].as_str().ok_or_else(deny)?;
            pipes::frame(
                &tx.id,
                &tx.generation,
                v["seq"].as_u64().ok_or_else(deny)?,
                Some(data),
            )?;
            if !data.is_empty() {
                if far(v) {
                    transaction(|db| {
                        let r = db.receivers.get_mut(key).ok_or_else(deny)?;
                        if let Some(c) = r.candidate.as_mut().filter(|c| c.transfer == tx) {
                            c.received_at = now();
                        }
                        Ok(())
                    })?;
                }
                return Ok(Value::Null);
            }
            finish_received(&dest, b, key, &tx, &snap)
        }
        "publish" => {
            dest.verify(Some(b.raw))?;
            if snapshot_guid(&snap)? != tx.end {
                return Err(deny());
            }
            transaction(|db| {
                l.checked(db)?;
                let live = db.receivers.get_mut(key).ok_or_else(deny)?;
                live.publish(b, &tx, field(v, "challenge")?)?;
                Ok(json!({"receipt":tx}))
            })
        }
        _ => Err(deny()),
    }
}
fn apply_fence(j: &mut Job, confirmed: &Value, when: i64) -> Result<()> {
    if confirmed["fenced"] != true || confirmed["target"] != json!(j.target) {
        return Err(deny());
    }
    let last: Option<Transfer> = parse(&confirmed["last"])?;
    let committed = last.as_ref().is_some_and(|t| {
        j.sending.as_deref() == Some(t.id.as_str())
            && t.generation == j.generation
            && j.final_decision.is_some()
    });
    if j.sending.is_some() {
        record_run(
            j,
            when,
            None,
            if committed {
                Outcome::Success
            } else {
                Outcome::Cancelled
            },
        );
    }
    j.fence_pending = false;
    j.sending = None;
    j.final_decision = None;
    if committed {
        j.last_success = Some(when);
    }
    if j.status == "Cancellation pending" {
        j.status = if committed {
            "Committed before stop".into()
        } else {
            "Stopped".into()
        };
    }
    Ok(())
}
pub fn dispatch(scope: &str, l: &Link, a: &str, v: &Value) -> Result<Value> {
    match (scope, a) {
        ("peer", "withdraw") => withdraw(l, v),
        ("worker", "fences") => transaction(|db| {
            l.checked(db)?;
            Ok(json!(db.jobs.iter().filter(|(_,j)|j.link==*l&&j.fence_pending).map(|(k,j)|json!({"id":k,"action":"withdraw","target":j.target,"generation":j.generation})).collect::<Vec<_>>()))
        }),
        ("worker", "fenced") => transaction(|db| {
            let j = db
                .jobs
                .get_mut(field(v, "id")?)
                .filter(|j| j.link == *l && !j.enabled && j.fence_pending)
                .ok_or_else(deny)?;
            apply_fence(j, &v["confirmed"], now())?;
            Ok(Value::Null)
        }),
        ("worker", "due") => due(l),
        ("worker", "prepare") => prepare(l, field(v, "id")?, v),
        ("worker", "failure") => transaction(|db| {
            let j = job(db, l, field(v, "id")?)?;
            interrupted(j, now(), v["bytes"].as_u64());
            Ok(Value::Null)
        }),
        ("worker", _) => sender(l, field(v, "id")?, v, a),
        ("peer", _) => receive(l, v, a),
        _ => Err(deny()),
    }
}
pub fn watch() {
    cleanup();
    let Ok(jobs) = transaction(|db| Ok(db.jobs.clone())) else {
        return;
    };
    for (key, j) in jobs {
        // After interruption, discard only the private snapshot marked
        // with this journaled intent. No schedule automatically replays it.
        if let Some(intent) = &j.intent
            && let Ok(_guard) = CREATING.try_lock()
            && let Ok(snapshot) = j.source.owned_snapshot(intent)
        {
            let _ = transaction(|db| {
                let live = db
                    .jobs
                    .get_mut(&key)
                    .filter(|live| live.intent.as_ref() == Some(intent))
                    .ok_or_else(deny)?;
                if let Some(end) = snapshot {
                    live.retiring.push(Transfer {
                        id: intent.clone(),
                        generation: live.generation.clone(),
                        end,
                        base: None,
                        created: now() as u64,
                        recovery_envelope: None,
                    });
                }
                live.intent = None;
                live.status = "Snapshot creation interrupted. Check source storage.".into();
                Ok(())
            });
        }
        if j.enabled
            && !j.pins.is_empty()
            && j.source
                .check(&j.limits, &j.pins, j.progress, false)
                .is_err()
        {
            let _ = transaction(|db| {
                let live = db.jobs.get_mut(&key).ok_or_else(deny)?;
                if live.generation == j.generation {
                    retire(
                        live,
                        "Replication has fallen behind. The next run will need a full send.",
                    );
                }
                Ok(())
            });
            pipes::cancel(None, Some(&j.generation));
        }
        for old in j.retiring {
            if j.source.release(&old).is_err() {
                let _ = transaction(|db| {
                    db.jobs.get_mut(&key).ok_or_else(deny)?.status="Snapshot cleanup interrupted. Check foreign holds, clones and source space.".into();
                    Ok(())
                });
            } else {
                let _ = transaction(|db| {
                    db.jobs
                        .get_mut(&key)
                        .ok_or_else(deny)?
                        .retiring
                        .retain(|t| t != &old);
                    Ok(())
                });
            }
        }
    }
}

pub(super) fn history(a: &str, v: &Value) -> Result<Value> {
    let key = field(v, "id")?;
    let point = field(v, "point")?;
    let guid = field(v, "guid")?;
    let (dest, tx, raw) = transaction(|db| {
        let dest = db.targets.get(key).ok_or_else(deny)?.clone();
        let receiver = db
            .receivers
            .get_mut(key)
            .filter(|r| r.binding.target == key && v["peer"] == r.binding.peer)
            .ok_or_else(deny)?;
        let index = receiver
            .history
            .iter()
            .position(|t| t.id == point && t.end.to_string() == guid)
            .ok_or_else(deny)?;
        let tx = receiver.history[index].clone();
        if a == "prune" {
            if receiver.history.len() <= index + 2
                || receiver.pruning.is_some()
                || receiver.candidate.is_some()
                || v["confirmed"] != true
            {
                return Err(deny());
            }
            receiver.pruning = Some(tx.clone());
        }
        Ok((dest, tx, receiver.binding.raw))
    })?;
    if a == "clone" {
        let clone = id()?;
        dest.isolate_clone(&tx, &clone, raw)?;
        return Ok(json!({"clone":format!("{}/restore-{clone}",dest.parent()?)}));
    }
    Ok(json!({"pending":true}))
}
fn cleanup() {
    let Ok((targets, receivers)) = transaction(|db| {
        for r in db.receivers.values_mut() {
            if r.candidate
                .as_ref()
                .is_some_and(|c| now().saturating_sub(c.received_at) >= 86400)
            {
                r.expire_candidate();
            }
        }
        Ok((db.targets.clone(), db.receivers.clone()))
    }) else {
        return;
    };
    for (key, r) in receivers {
        let Some(dest) = targets.get(&key) else {
            continue;
        };
        if let Some(tx) = r.discard {
            pipes::cancel(None, Some(&tx.generation));
            if dest.discard(&tx, true, r.binding.raw).is_ok() {
                let _ = transaction(|db| {
                    let live = db.receivers.get_mut(&key).ok_or_else(deny)?;
                    if live.discard.as_ref() == Some(&tx) {
                        live.discard = None;
                    }
                    Ok(())
                });
            }
        }
        if let Some(tx) = r.pruning
            && dest.discard(&tx, false, r.binding.raw).is_ok()
        {
            let _ = transaction(|db| {
                let live = db.receivers.get_mut(&key).ok_or_else(deny)?;
                if live.pruning.as_ref() == Some(&tx) {
                    live.history.retain(|p| p != &tx);
                    live.pruning = None;
                }
                Ok(())
            });
        }
    }
}
fn withdraw(l: &Link, v: &Value) -> Result<Value> {
    let key = field(v, "target")?;
    let generation = field(v, "generation")?;
    let (result, changed) = transaction(|db| {
        l.checked(db)?;
        let r = db
            .receivers
            .get_mut(key)
            .filter(|r| l.matches(&r.binding))
            .ok_or_else(deny)?;
        let changed = r.enabled;
        if r.enabled {
            if r.binding.generation != generation {
                return Err(deny());
            }
            r.revoke()?;
        }
        Ok((
            json!({"target":key,"fenced":true,"last":r.history.last()}),
            changed,
        ))
    })?;
    if changed {
        pipes::cancel(None, Some(generation));
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_interrupted_copy_goes_on_after_two_minutes() {
        let (mut j, tx) = fence_job(false);
        j.pins.push(tx);
        assert!(resumes(&j, 600), "the server stopped in the middle");
        interrupted(&mut j, 600, Some(5));
        assert!(!resumes(&j, 719));
        assert!(resumes(&j, 720));
        interrupted(&mut j, 730, Some(7));
        assert_eq!(j.history.len(), 1);
        assert_eq!(j.history[0].view()["bytes"], 12);
        j.sending = None;
        assert!(!resumes(&j, 9999));
    }

    #[test]
    fn begin_revalidates_snapshot_received_before_crash() {
        assert_eq!(begin_plan(true, false, None, true), BeginPlan::Revalidate);
        assert_eq!(begin_plan(true, true, None, false), BeginPlan::Revalidate);
        assert_eq!(
            begin_plan(true, false, Some("1-tok".into()), false),
            BeginPlan::Receive(Some("1-tok".into()))
        );
        assert_eq!(
            begin_plan(true, false, None, false),
            BeginPlan::Receive(None)
        );
        assert_eq!(
            begin_plan(false, false, None, true),
            BeginPlan::Receive(None)
        );
    }

    fn fence_job(permitted: bool) -> (Job, Transfer) {
        let generation = "a".repeat(32);
        let tx = Transfer {
            id: "b".repeat(32),
            generation: generation.clone(),
            base: None,
            end: 99,
            created: 500,
            recovery_envelope: None,
        };
        let target = "c".repeat(32);
        let job = Job {
            link: Link {
                peer: "backup".into(),
                device: "d".repeat(32),
                certificate: "1".repeat(64),
                client_certificate: "2".repeat(64),
                local_ca: "3".repeat(64),
                remote_ca: "4".repeat(64),
            },
            source: super::super::native::Source {
                dataset: "tank/docs".into(),
                pool_guid: 1,
                dataset_guid: 2,
                raw: false,
                quota: 1024,
            },
            limits: super::super::budget::Limits::default(),
            cron: "0 * * * *".into(),
            zone: "UTC".into(),
            generation,
            target: Some(target),
            enabled: false,
            fence_pending: true,
            pending: false,
            intent: None,
            sending: Some(tx.id.clone()),
            final_decision: permitted.then(|| "e".repeat(32)),
            parent_guid: Some("8".into()),
            next_run: 0,
            missed: None,
            last_occurrence: None,
            last_success: None,
            retry_at: None,
            progress: 0,
            history: vec![],
            status: "Cancellation pending".into(),
            pins: vec![],
            retiring: vec![tx.clone()],
        };
        (job, tx)
    }

    #[test]
    fn fenced_reports_prior_commit_when_confirmed_last_matches_permit() {
        let (mut j, tx) = fence_job(true);
        let confirmed = json!({"target": j.target, "fenced": true, "last": tx});
        apply_fence(&mut j, &confirmed, 700).unwrap();
        assert!(!j.fence_pending);
        assert!(j.sending.is_none());
        assert!(j.final_decision.is_none());
        assert_eq!(j.last_success, Some(700));
        assert_eq!(j.history[0].view()["result"], "success");
        assert_eq!(j.status, "Committed before stop");

        let (mut unpermitted, tx) = fence_job(false);
        let confirmed = json!({"target": unpermitted.target, "fenced": true, "last": tx});
        apply_fence(&mut unpermitted, &confirmed, 700).unwrap();
        assert_eq!(unpermitted.last_success, None);
        assert_eq!(unpermitted.status, "Stopped");

        let (mut none, _) = fence_job(true);
        let confirmed = json!({"target": none.target, "fenced": true, "last": null});
        apply_fence(&mut none, &confirmed, 700).unwrap();
        assert_eq!(none.last_success, None);
        assert_eq!(none.status, "Stopped");
    }
}
