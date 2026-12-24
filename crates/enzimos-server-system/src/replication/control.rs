//! Server-local control plane. Consent at both ends is required. A linked
//! server can query only an exact incoming grant on its own identity.
use super::{
    budget::{DAY, GIB, Limits, WEEK},
    journal::{Binding, Ledger, Receiver, Transfer, transaction},
    native::{Destination, Source, opaque},
};
use crate::automation::{cron::Schedule, scripts::id};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::io::{self, Result};
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Link {
    pub peer: String,
    pub device: String,
    pub certificate: String,
    pub client_certificate: String,
    pub local_ca: String,
    pub remote_ca: String,
}
impl Link {
    pub(super) fn checked(&self, db: &Ledger) -> Result<()> {
        if self.device.is_empty()
            || self.peer.is_empty()
            || db.fenced.contains(&self.device)
            || [
                &self.local_ca,
                &self.remote_ca,
                &self.certificate,
                &self.client_certificate,
            ]
            .iter()
            .any(|s| s.len() != 64 || !s.bytes().all(|c| c.is_ascii_hexdigit()))
            || self.local_ca == self.remote_ca
        {
            return Err(deny());
        }
        Ok(())
    }
    fn confirm(&self, pin: &str) -> Result<()> {
        let compact = pin
            .chars()
            .filter(|c| !c.is_ascii_whitespace())
            .collect::<String>();
        if !self.remote_ca.eq_ignore_ascii_case(&compact) {
            return Err(io::Error::other("Check the remote console fingerprint"));
        }
        Ok(())
    }
    pub(super) fn matches(&self, b: &Binding) -> bool {
        self.device == b.device
            && self.peer == b.peer
            && self.local_ca == b.local_ca
            && self.remote_ca == b.remote_ca
            && self.client_certificate == b.client_certificate
            && self.certificate == b.certificate
    }
}
pub(super) const INTERRUPTED: &str =
    "Transfer interrupted. Check the link, storage and receiver grant.";

#[derive(Clone, Copy, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub(super) enum Outcome {
    Success,
    Failed,
    Cancelled,
}

// Every stream frame reads the ledger, so expand the error summary only for the dashboard.
#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Run(pub i64, pub Option<u64>, pub Outcome);
impl Run {
    pub(super) fn view(&self) -> Value {
        json!({"at":self.0,"bytes":self.1,"result":self.2,"error":(self.2==Outcome::Failed).then_some(INTERRUPTED)})
    }
}
#[derive(Clone, Serialize, Deserialize)]
pub struct Job {
    pub link: Link,
    pub source: Source,
    pub limits: Limits,
    pub cron: String,
    pub zone: String,
    pub generation: String,
    pub target: Option<String>,
    pub enabled: bool,
    pub fence_pending: bool,
    pub pending: bool,
    pub intent: Option<String>,
    pub sending: Option<String>,
    pub final_decision: Option<String>,
    pub parent_guid: Option<String>,
    pub next_run: i64,
    pub missed: Option<i64>,
    pub last_occurrence: Option<String>,
    pub last_success: Option<i64>,
    /// When an interrupted copy goes on.
    #[serde(default)]
    pub(super) retry_at: Option<i64>,
    /// When a copy last got a good deal further, or finished.
    #[serde(default)]
    pub(super) progress: i64,
    #[serde(default)]
    pub(super) history: Vec<Run>,
    pub status: String,
    pub pins: Vec<Transfer>,
    pub retiring: Vec<Transfer>,
}
pub(super) fn deny() -> io::Error {
    io::Error::other("Replication request is not authorized")
}
pub(super) fn field<'a>(v: &'a Value, k: &str) -> Result<&'a str> {
    v[k].as_str()
        .filter(|s| !s.is_empty() && s.len() <= 256)
        .ok_or_else(deny)
}
pub(super) fn parse<T: serde::de::DeserializeOwned>(v: &Value) -> Result<T> {
    serde_json::from_value(v.clone()).map_err(|_| deny())
}
fn overview(db: &Ledger) -> Value {
    let jobs=db.jobs.iter().map(|(key,j)|json!({"id":key,"peer":j.link.peer,"source":j.source,"cron":j.cron,"zone":j.zone,
        "nextRun":j.next_run,"missed":j.missed,"generation":j.generation,"status":j.status,"enabled":j.enabled,"lastSuccess":j.last_success,"history":j.history.iter().map(Run::view).collect::<Vec<_>>(),
        "pinned":j.pins.len(),"retiring":j.retiring.len(),"fencePending":j.fence_pending,"target":j.target})).collect::<Vec<_>>();
    let targets=db.receivers.iter().map(|(key,r)|json!({"id":key,"peer":r.binding.peer,"enabled":r.enabled,
        "dataset":r.binding.dataset,"datasetGuid":r.binding.dataset_guid.to_string(),"raw":r.binding.raw,"pool":db.targets.get(key).map(|d|&d.pool),
        "quota":db.targets.get(key).map(|d|d.quota),"points":r.history.iter().map(|t|json!({"id":t.id,"created":t.created,"guid":t.end.to_string()})).collect::<Vec<_>>(),
        "expires":r.candidate.as_ref().map(|c|c.received_at.saturating_add(86400)),"partial":r.candidate.is_some(),"cleanup":r.discard.is_some()})).collect::<Vec<_>>();
    json!({"jobs":jobs,"targets":targets})
}
fn fence(db: &mut Ledger, device: &str) -> Result<()> {
    db.fenced.insert(device.to_owned());
    for r in db
        .receivers
        .values_mut()
        .filter(|r| r.binding.device == device && r.enabled)
    {
        r.revoke()?;
    }
    for j in db.jobs.values_mut().filter(|j| j.link.device == device) {
        retire(j, "Cancellation pending");
    }
    Ok(())
}
pub(super) fn retire(j: &mut Job, reason: &str) {
    j.enabled = false;
    j.fence_pending = j.target.is_some();
    j.pending = false;
    j.retiring.append(&mut j.pins);
    j.status = reason.into();
}
fn capacity(db: &Ledger, pool: u64, size: u64, free: u64, growth: u64) -> Result<()> {
    let sources = db
        .jobs
        .values()
        .filter(|j| {
            j.source.pool_guid == pool
                && (j.enabled || j.intent.is_some() || !j.retiring.is_empty())
        })
        .map(|j| j.source.quota);
    let sinks = db
        .targets
        .values()
        .filter(|d| d.pool_guid == pool)
        .map(|d| d.quota);
    if !super::budget::admit(size, free, growth, sources.chain(sinks)) {
        return Err(io::Error::other(
            "Replication quotas would consume the live pool reserve",
        ));
    }
    Ok(())
}
fn approve_source(link: Link, v: &Value) -> Result<Value> {
    link.confirm(field(v, "pin")?)?;
    let _guard = crate::apps::custom::storage_guard().map_err(|_| deny())?;
    let (source, space) = Source::inspect(field(v, "dataset")?)?;
    let limits: Limits = if v["limits"].is_null() {
        Limits::default()
    } else {
        parse(&v["limits"])?
    };
    source.check(&limits, &[], 0, true)?;
    let cron = field(v, "cron")?.to_owned();
    let zone = field(v, "zone")?.to_owned();
    let schedule = Schedule::parse(&cron, &zone).ok_or_else(deny)?;
    let (next_run, _) = schedule
        .next_instant(crate::storage::now(), None)
        .ok_or_else(deny)?;
    // The last snapshot has to be there for the next copy.
    if schedule
        .next_instant(next_run, None)
        .is_none_or(|(after, _)| after - next_run >= (WEEK + DAY) as i64)
    {
        return Err(io::Error::other(
            "Choose a schedule that runs at least once a week",
        ));
    }
    let key = id()?;
    let generation = id()?;
    let job = Job {
        link,
        source,
        limits,
        cron,
        zone,
        generation,
        target: None,
        enabled: true,
        fence_pending: false,
        pending: false,
        intent: None,
        sending: None,
        final_decision: None,
        parent_guid: None,
        next_run,
        missed: None,
        last_occurrence: None,
        last_success: None,
        retry_at: None,
        progress: 0,
        history: vec![],
        status: "Awaiting receiver approval".into(),
        pins: vec![],
        retiring: vec![],
    };
    transaction(|db| {
        job.link.checked(db)?;
        capacity(
            db,
            job.source.pool_guid,
            space.size,
            space.free,
            space.quota.saturating_sub(space.used),
        )?;
        if db.jobs.len() >= 64
            || db.jobs.values().any(|old| {
                old.source.dataset_guid == job.source.dataset_guid
                    && (old.enabled || !old.retiring.is_empty())
            })
        {
            return Err(deny());
        }
        db.jobs.insert(key.clone(), job);
        Ok(json!({"id":key}))
    })
}
fn offer(j: &Job) -> Value {
    json!({"dataset":j.source.dataset,"poolGuid":j.source.pool_guid.to_string(),
        "datasetGuid":j.source.dataset_guid.to_string(),"raw":j.source.raw,"generation":j.generation})
}
fn accept(link: Link, v: &Value) -> Result<Value> {
    link.confirm(field(v, "pin")?)?;
    let generation = field(v, "generation")?.to_owned();
    if !opaque(&generation) {
        return Err(deny());
    }
    let pool_guid = field(v, "poolGuid")?.parse::<u64>().map_err(|_| deny())?;
    let dataset_guid = field(v, "datasetGuid")?
        .parse::<u64>()
        .map_err(|_| deny())?;
    let raw = v["raw"].as_bool().ok_or_else(deny)?;
    let pool = field(v, "pool")?;
    let quota = v["quotaGiB"]
        .as_u64()
        .and_then(|q| q.checked_mul(GIB))
        .ok_or_else(deny)?;
    if dataset_guid == 0 || pool_guid == 0 {
        return Err(deny());
    }
    let dataset = field(v, "dataset")?.to_owned();
    super::native::source_pool(&dataset)?;
    let _guard = crate::apps::custom::storage_guard().map_err(|_| deny())?;
    let (local_guid, size, free) = super::native::pool_info(pool)?;
    let target = id()?;
    let check = |db: &mut Ledger| {
        link.checked(db)?;
        capacity(db, local_guid, size, free, quota)?;
        if db.targets.len() >= 64
            || db
                .receivers
                .values()
                .any(|r| r.binding.generation == generation)
        {
            return Err(deny());
        }
        Ok(())
    };
    transaction(check)?;
    let dest = Destination::provision(pool, target.clone(), quota)?;
    if dest.pool_guid != local_guid {
        return Err(deny());
    }
    transaction(|db| {
        check(db)?;
        let binding = Binding {
            peer: link.peer.clone(),
            device: link.device.clone(),
            certificate: link.certificate.clone(),
            client_certificate: link.client_certificate.clone(),
            local_ca: link.local_ca.clone(),
            remote_ca: link.remote_ca.clone(),
            generation: generation.clone(),
            dataset: dataset.clone(),
            dataset_guid,
            pool_guid,
            raw,
            target: target.clone(),
            parent_guid: dest.parent_guid,
        };
        db.receivers.insert(
            target.clone(),
            Receiver {
                binding,
                enabled: true,
                candidate: None,
                discard: None,
                pruning: None,
                history: vec![],
            },
        );
        db.targets.insert(target.clone(), dest);
        Ok(json!({"id":target}))
    })
}
pub fn request(scope: &str, identity: &str, body: &str) -> Result<Value> {
    if identity.len() > 8192 || body.len() > 1024 * 1024 {
        return Err(deny());
    }
    let v: Value = serde_json::from_str(body).map_err(|_| deny())?;
    let action = field(&v, "action")?;
    if scope == "fence" && action == "unlink" && !identity.is_empty() {
        transaction(|db| fence(db, identity))?;
        super::pipes::cancel(Some(identity), None);
        return Ok(Value::Null);
    }
    if scope == "admin" && action == "list" {
        return transaction(|db| Ok(overview(db)));
    }
    if !crate::update::automation_ready() && !matches!(action, "revoke" | "retire") {
        return Err(deny());
    }
    // Recovery points are owned locally and survive unpairing.
    if scope == "admin" && matches!(action, "clone" | "prune") {
        let _guard = crate::apps::custom::storage_guard().map_err(|_| deny())?;
        return super::transfer::history(action, &v);
    }
    let link: Link = serde_json::from_str(identity).map_err(|_| deny())?;
    match (scope, action) {
        ("admin", "source") => approve_source(link, &v),
        ("admin", "accept") => accept(link, &v),
        ("peer", "offers") => transaction(|db| {
            link.checked(db)?;
            Ok(json!(
                db.jobs
                    .values()
                    .filter(|j| j.link == link && j.enabled && j.target.is_none())
                    .map(offer)
                    .collect::<Vec<_>>()
            ))
        }),
        ("peer", "grant") => transaction(|db| {
            link.checked(db)?;
            let generation = field(&v, "generation")?;
            let r = db
                .receivers
                .values()
                .find(|r| {
                    r.enabled && link.matches(&r.binding) && r.binding.generation == generation
                })
                .ok_or_else(deny)?;
            Ok(
                json!({"target":r.binding.target,"generation":generation,"raw":r.binding.raw,"poolGuid":r.binding.pool_guid.to_string(),"dataset":r.binding.dataset,"datasetGuid":r.binding.dataset_guid.to_string(),"parentGuid":r.binding.parent_guid.to_string()}),
            )
        }),
        ("admin", "run" | "retire" | "revoke") => {
            let generation = transaction(|db| {
                link.checked(db)?;
                let key = field(&v, "id")?;
                if action == "revoke" {
                    let r = db
                        .receivers
                        .get_mut(key)
                        .filter(|r| link.matches(&r.binding))
                        .ok_or_else(deny)?;
                    let generation = r.binding.generation.clone();
                    if r.enabled {
                        r.revoke()?;
                    }
                    return Ok(Some(generation));
                } else {
                    let job = db
                        .jobs
                        .get_mut(key)
                        .filter(|j| j.link == link)
                        .ok_or_else(deny)?;
                    if !job.enabled {
                        return Err(io::Error::other(
                            "This copy plan is switched off. Make a new one to copy this folder again.",
                        ));
                    }
                    if action == "retire" {
                        retire(job, "Cancellation pending");
                        return Ok(Some(job.generation.clone()));
                    } else {
                        job.pending = true;
                    }
                }
                Ok(None)
            })?;
            if let Some(g) = generation {
                super::pipes::cancel(None, Some(&g));
            }
            Ok(Value::Null)
        }
        ("worker" | "peer", _) => super::transfer::dispatch(scope, &link, action, &v),
        _ => Err(deny()),
    }
}
