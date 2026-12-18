//! Server-local control plane. Consent at both ends is required. A linked
//! server can query only an exact incoming grant on its own identity.
use super::{
    budget::{GIB, Limits},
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
    fn checked(&self, db: &Ledger) -> Result<()> {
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
    fn matches(&self, b: &Binding) -> bool {
        self.device == b.device
            && self.peer == b.peer
            && self.local_ca == b.local_ca
            && self.remote_ca == b.remote_ca
            && self.client_certificate == b.client_certificate
            && self.certificate == b.certificate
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
    pub pending: bool,
    pub last_minute: i64,
    pub last_occurrence: Option<String>,
    pub last_success: Option<i64>,
    pub status: String,
    pub pins: Vec<Transfer>,
    pub retiring: Vec<Transfer>,
}
fn deny() -> io::Error {
    io::Error::other("Replication request is not authorized")
}
fn field<'a>(v: &'a Value, k: &str) -> Result<&'a str> {
    v[k].as_str()
        .filter(|s| !s.is_empty() && s.len() <= 256)
        .ok_or_else(deny)
}
fn parse<T: serde::de::DeserializeOwned>(v: &Value) -> Result<T> {
    serde_json::from_value(v.clone()).map_err(|_| deny())
}
fn overview(db: &Ledger) -> Value {
    let jobs=db.jobs.iter().map(|(key,j)|json!({"id":key,"peer":j.link.peer,"source":j.source,"cron":j.cron,"zone":j.zone,
        "generation":j.generation,"status":j.status,"enabled":j.enabled,"lastSuccess":j.last_success,
        "pinned":j.pins.len(),"retiring":j.retiring.len(),"target":j.target})).collect::<Vec<_>>();
    let targets=db.receivers.iter().map(|(key,r)|json!({"id":key,"peer":r.binding.peer,"enabled":r.enabled,
        "datasetGuid":r.binding.dataset_guid.to_string(),"raw":r.binding.raw,"pool":db.targets.get(key).map(|d|&d.pool),
        "quota":db.targets.get(key).map(|d|d.quota),"points":r.history.iter().map(|t|json!({"id":t.id,"created":t.created,"guid":t.end.to_string()})).collect::<Vec<_>>(),
        "partial":r.candidate.is_some(),"cleanup":r.discard.is_some()})).collect::<Vec<_>>();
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
fn retire(j: &mut Job, reason: &str) {
    j.enabled = false;
    j.pending = false;
    j.retiring.append(&mut j.pins);
    j.status = reason.into();
}
fn approve_source(link: Link, v: &Value) -> Result<Value> {
    link.confirm(field(v, "pin")?)?;
    let (source, _) = Source::inspect(field(v, "dataset")?)?;
    let limits: Limits = if v["limits"].is_null() {
        Limits::default()
    } else {
        parse(&v["limits"])?
    };
    source.check(&limits, &[], true)?;
    let cron = field(v, "cron")?.to_owned();
    let zone = field(v, "zone")?.to_owned();
    Schedule::parse(&cron, &zone).ok_or_else(deny)?;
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
        pending: false,
        last_minute: 0,
        last_occurrence: None,
        last_success: None,
        status: "Awaiting receiver approval".into(),
        pins: vec![],
        retiring: vec![],
    };
    transaction(|db| {
        job.link.checked(db)?;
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
    let target = id()?;
    let check = |db: &mut Ledger| {
        link.checked(db)?;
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
        return transaction(|db| {
            fence(db, identity)?;
            Ok(Value::Null)
        });
    }
    if scope == "admin" && action == "list" {
        return transaction(|db| Ok(overview(db)));
    }
    if !crate::update::automation_ready() && !matches!(action, "revoke" | "retire") {
        return Err(deny());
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
                json!({"target":r.binding.target,"generation":generation,"raw":r.binding.raw,"poolGuid":r.binding.pool_guid.to_string(),"datasetGuid":r.binding.dataset_guid.to_string(),"parentGuid":r.binding.parent_guid.to_string()}),
            )
        }),
        ("admin", "run" | "retire" | "revoke") => transaction(|db| {
            link.checked(db)?;
            let key = field(&v, "id")?;
            if action == "revoke" {
                let r = db
                    .receivers
                    .get_mut(key)
                    .filter(|r| link.matches(&r.binding))
                    .ok_or_else(deny)?;
                if r.enabled {
                    r.revoke()?;
                }
            } else {
                let job = db
                    .jobs
                    .get_mut(key)
                    .filter(|j| j.link == link && j.enabled)
                    .ok_or_else(deny)?;
                if action == "retire" {
                    retire(job, "Cancellation pending");
                } else {
                    job.pending = true;
                }
            }
            Ok(Value::Null)
        }),
        _ => Err(deny()),
    }
}
