//! Sealed off-site plan and durable scheduler. The system service owns
//! the child, so an API restart can reattach to an in-flight job by id.
use crate::{
    AppState,
    auth::{Admin, Client, audit},
    error::{Error, Result},
    seal::Sealer,
    system::Call,
};
use axum::{Json, Router, extract::State, http::header, response::IntoResponse, routing::post};
use enzimos_server_protocol::NotificationLevel;
use enzimos_server_vms::schedule::next_daily;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap, fs, io::Write, os::unix::fs::OpenOptionsExt, path::PathBuf, sync::Arc,
    time::Duration,
};
use tokio::sync::Mutex;

#[derive(Clone, Default, Deserialize, Serialize)]
struct Policy {
    /// Save everything but `except`, what is new included. The system service
    /// then finds the sources and decides how long copies stay.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    all: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    except: Vec<String>,
    #[serde(default)]
    sources: Vec<String>,
    #[serde(default = "keep")]
    keep: u16,
    limit: u32,
    hour: Option<u8>,
}
fn keep() -> u16 {
    14
}
impl Policy {
    fn saves(&self) -> bool {
        self.all || !self.sources.is_empty()
    }
    fn covers(&self, id: &str) -> bool {
        match self.all {
            true => !self.except.iter().any(|e| e == id),
            false => self.sources.iter().any(|s| s == id),
        }
    }
    fn validate(&self) -> Result<()> {
        let ids = self.sources.iter().chain(&self.except);
        if ids.clone().count() > 1024
            || ids.clone().any(|id| id.len() > 256)
            || self.hour.is_some_and(|h| h >= 24 || !self.saves())
            || !(1..=3650).contains(&self.keep)
            || self.limit > 1_000_000
        {
            return Err(invalid());
        }
        Ok(())
    }
    fn next(&self, now: i64) -> Option<i64> {
        next_daily(self.hour?.into(), now, &jiff::tz::TimeZone::system())
    }
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Plan {
    kind: String,
    endpoint: String,
    region: String,
    access: String,
    secret: String,
    host_key: String,
    password: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    drive_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    drive_type: String,
    #[serde(default)]
    series: String,
    #[serde(flatten)]
    policy: Policy,
}
#[derive(Clone, Default, Serialize, Deserialize)]
struct Record {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    label: String,
    plan: Option<Plan>,
    pending: Option<Plan>,
    job: Value,
    last: Option<i64>,
    due: Option<i64>,
    missed: bool,
    /// When a scheduled backup last started, or the schedule was set.
    #[serde(default)]
    since: Option<i64>,
    #[serde(default)]
    queued: bool,
    #[serde(default)]
    manual: bool,
    #[serde(default)]
    cancelled: bool,
    #[serde(default)]
    started: Option<i64>,
    #[serde(default)]
    history: Vec<Value>,
    #[serde(default)]
    repository_bytes: Option<u64>,
    /// What the sources were called when they could last be read.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    names: BTreeMap<String, String>,
    /// What the last backup saved without all of its disks.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    partly: Vec<String>,
    /// When each source was last saved.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    saved: BTreeMap<String, i64>,
    /// When some files were last brought back, and how that went.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    tried: Option<Value>,
    /// Old copies could not be removed after the last backup.
    #[serde(default)]
    uncleaned: bool,
    /// When a check of the whole backup found damage. Only one that finds none ends this.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    unsound: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    bring: Option<bring::Bring>,
    /// The list to choose from, which other jobs must not replace.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    listed: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    now_back: Option<String>,
    /// Half-filled folders to remove.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    litter: Vec<bring::Litter>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    owed: Vec<bring::Owed>,
    #[serde(default)]
    trying: bool,
    /// Opens the backups at every place that was set up with it. Made here, and
    /// kept on the first record only.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    key: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    extra: Vec<Record>,
}
const MAX_DESTINATIONS: usize = 8;
const TRY_SECONDS: i64 = 30 * 86400;
impl Record {
    fn dest_id(&self) -> &str {
        if self.id.is_empty() {
            "default"
        } else {
            &self.id
        }
    }
    /// Each destination reports for itself, so that one that works never
    /// hides one that fails. A destination that could not be added is gone, so
    /// setup has one notice, which the next setup replaces.
    fn notice(&self, event: &str) -> String {
        match self.dest_id() {
            _ if matches!(event, "init" | "connect") => format!("cloud:{event}"),
            "default" => format!("cloud:{event}"),
            id => format!("cloud:{event}:{id}"),
        }
    }
    fn name(&self) -> String {
        let plan = self.plan.as_ref().or(self.pending.as_ref());
        match (self.label.is_empty(), plan) {
            (false, _) => self.label.clone(),
            (true, Some(p)) => p.endpoint.clone(),
            (true, None) => "the off-site destination".into(),
        }
    }
    fn rotation(&self, args: &Value) -> Result<Plan> {
        let field = |key: &str| {
            args[key]
                .as_str()
                .filter(|v| !v.trim().is_empty() && !v.contains('\0'))
                .map(str::to_owned)
                .ok_or_else(invalid)
        };
        let mut plan = self.plan.clone().ok_or_else(invalid)?;
        plan.access = field("access")?;
        plan.secret = field("secret")?;
        Ok(plan)
    }
    /// Takes the names from a finished backup and returns the sources that are
    /// `missed` or `locked`, as id and name.
    fn named(&mut self, job: &Value, which: &str) -> Vec<(String, String)> {
        for (id, name) in job["data"]["names"].as_object().into_iter().flatten() {
            if let Some(name) = name.as_str() {
                self.names.insert(id.clone(), name.into());
            }
        }
        let which = job["data"][which].as_array().into_iter().flatten();
        which
            .filter_map(Value::as_str)
            .map(|id| {
                let name = self.names.get(id).cloned();
                let name = name.unwrap_or_else(|| match id.split_once(':') {
                    None if id == "config" => "Server settings".into(),
                    Some(("smart", _)) | None => "a Smart Pool folder".into(),
                    Some((_, name)) => name.into(),
                });
                (id.into(), name)
            })
            .collect()
    }
    fn record_backup(
        &mut self,
        job: &Value,
        missed: &[(String, String)],
        locked: &[(String, String)],
        now: i64,
    ) {
        let list = |of: &[(String, String)]| -> Vec<_> {
            let row = |(id, name): &_| json!({"id":id,"name":name});
            of.iter().map(row).collect()
        };
        let result = match job["error"].as_str() {
            None if !missed.is_empty() => "partial",
            None => "success",
            Some("Cancelled") => "cancelled",
            Some(_) if job["gaveWay"] == true => "cancelled",
            Some(_) => "failed",
        };
        let error = job["error"]
            .as_str()
            .map(|s| s.chars().take(360).collect::<String>());
        self.history.insert(
            0,
            json!({"startedAt":self.started.unwrap_or(now),"endedAt":now,
            "result":result,"bytesAdded":job["bytesAdded"].as_u64(),"error":error,
            "missed":list(missed),"locked":list(locked)}),
        );
        self.history.truncate(500);
        for id in job["data"]["saved"].as_array().into_iter().flatten() {
            if let Some(id) = id.as_str() {
                self.saved.insert(id.into(), now);
            }
        }
    }
    fn damaged(&self) -> bool {
        let bad = |t: &Value| t["badCount"].as_u64().is_some_and(|n| n > 0);
        self.tried.as_ref().is_some_and(bad)
    }
    fn untried(&self, now: i64) -> bool {
        let good = |t: &&Value| t["error"].is_null() && t["badCount"] == 0;
        let at = self
            .tried
            .as_ref()
            .filter(good)
            .and_then(|t| t["at"].as_i64());
        at.is_none_or(|at| now - at >= TRY_SECONDS)
    }
    fn busy(&self) -> bool {
        self.job["done"] == false
    }
    fn any_busy(&self) -> bool {
        self.busy() || self.extra.iter().any(Record::busy)
    }
    fn busy_dest_id(&self) -> Option<String> {
        if self.busy() {
            Some(self.dest_id().to_owned())
        } else {
            self.extra
                .iter()
                .find(|d| d.busy())
                .map(|d| d.dest_id().to_owned())
        }
    }
    fn single_view(&self) -> Value {
        let plan = self.plan.as_ref().map(
            |p| json!({"kind":p.kind,"endpoint":p.endpoint,"region":p.region,"policy":p.policy}),
        );
        json!({"id":self.dest_id(),"label":self.label,"plan":plan,"job":self.job,"last":self.last,"due":self.due,"history":self.history,"partly":self.partly,"repositoryBytes":self.repository_bytes,"saved":self.saved,"tried":self.tried,"trying":self.trying,"uncleaned":self.uncleaned,"unsound":self.unsound,"bring":self.bring.as_ref().map(bring::Bring::view),"bringing":self.now_back})
    }
    fn all_views(&self) -> Vec<Value> {
        let mut list = Vec::new();
        if self.plan.is_some() || self.pending.is_some() || self.busy() || !self.extra.is_empty() {
            list.push(self.single_view());
        }
        for d in &self.extra {
            list.push(d.single_view());
        }
        list
    }
    #[cfg(test)]
    fn view(&self) -> Value {
        self.view_for(None)
    }
    fn view_for(&self, dest_id: Option<&str>) -> Value {
        let target = match dest_id {
            None | Some("default") => self,
            Some(id) if id == self.dest_id() => self,
            Some(id) => self
                .extra
                .iter()
                .find(|d| d.dest_id() == id)
                .unwrap_or(self),
        };
        let mut v = target.single_view();
        v["destinations"] = Value::Array(self.all_views());
        v
    }
    fn target_mut(&mut self, dest_id: Option<&str>) -> Result<&mut Record> {
        match dest_id {
            None | Some("default") => Ok(self),
            Some(id) if id == self.dest_id() => Ok(self),
            Some(id) => self
                .extra
                .iter_mut()
                .find(|d| d.dest_id() == id)
                .ok_or_else(invalid),
        }
    }
    /// Queues every destination with something to save. The scheduler runs
    /// them one after another.
    fn run_all(&mut self) {
        let ready = |t: &Record| {
            let saves = |p: &Plan| p.policy.saves();
            t.plan.as_ref().is_some_and(saves) && !(t.busy() && t.job["action"] == "backup")
        };
        let queue = |t: &mut Record| t.queued = true;
        if ready(self) {
            queue(self);
        }
        self.extra.iter_mut().filter(|t| ready(t)).for_each(queue);
    }
    fn schedule(&mut self, policy: &Policy, now: i64) {
        self.since = Some(now);
        self.due = policy.next(now);
        self.missed = false;
    }
    fn set_policy(&mut self, policy: Policy, now: i64) -> Result<()> {
        policy.validate()?;
        let plan = self.plan.as_mut().ok_or_else(invalid)?;
        let old = std::mem::replace(&mut plan.policy, policy.clone());
        if policy.hour != old.hour {
            self.schedule(&policy, now);
        }
        Ok(())
    }
}
mod bring;
pub(crate) struct Service {
    dir: PathBuf,
    lock: Mutex<()>,
    rotation: std::sync::Mutex<Option<(String, Plan)>>,
    oauth: crate::cloud_oauth::OAuthStore,
}
fn cloud_call(body: Value) -> Call {
    Call::CloudBackup(crate::system::CloudRequest(body))
}
fn invalid() -> Error {
    Error::bad_request("request-invalid", "Check the cloud backup options.")
}
/// 160 random bits in letters and digits that can't be mistaken on paper.
fn new_key() -> String {
    let key = data_encoding::BASE32_NOPAD.encode(&crate::random::bytes::<20>());
    in_groups(&key)
}
fn in_groups(key: &str) -> String {
    let groups: Vec<_> = key
        .as_bytes()
        .chunks(8)
        .map(String::from_utf8_lossy)
        .collect();
    groups.join("-")
}
fn written_key(typed: &str) -> Option<String> {
    let mut key = typed.replace(['-', ' '], "");
    key.make_ascii_uppercase();
    let bytes = data_encoding::BASE32_NOPAD.decode(key.as_bytes()).ok()?;
    (bytes.len() == 20).then(|| in_groups(&key))
}
enum Trigger {
    Manual,
    Scheduler,
}

/// Snapshot of configured cloud backup sources and their latest successful
/// run timestamps, loaded once per request.
#[derive(Default)]
pub(crate) struct BackupIndex {
    sources: std::collections::HashMap<String, Option<i64>>,
    everything: Vec<Policy>,
}

impl BackupIndex {
    pub(crate) fn status(&self, source_id: &str) -> (bool, Option<i64>) {
        match self.sources.get(source_id) {
            Some(last) => (true, *last),
            None => (self.everything.iter().any(|p| p.covers(source_id)), None),
        }
    }
}

impl Service {
    /// Loads the sealed cloud backup plan once and indexes every configured
    /// source id (such as `"share:<name>"` or `"smart:<folder_id>"`).
    pub(crate) async fn backup_index(&self, key: &Sealer) -> BackupIndex {
        let _guard = self.lock.lock().await;
        let Ok(record) = self.load(key) else {
            return BackupIndex::default();
        };
        let mut index = BackupIndex::default();
        for dest in std::iter::once(&record).chain(record.extra.iter()) {
            let Some(plan) = dest.plan.as_ref() else {
                continue;
            };
            for (src, at) in dest.saved.iter().filter(|(id, _)| plan.policy.covers(id)) {
                let entry = index.sources.entry(src.clone()).or_insert(None);
                *entry = (*entry).max(Some(*at));
            }
            if plan.policy.all {
                index.everything.push(plan.policy.clone());
            } else {
                for src in &plan.policy.sources {
                    index.sources.entry(src.clone()).or_insert(None);
                }
            }
        }
        index
    }

    pub(crate) async fn copies_of(&self, key: &Sealer, source: &str) -> Result<Vec<String>> {
        let _guard = self.lock.lock().await;
        let record = self.load(key)?;
        Ok(std::iter::once(&record)
            .chain(&record.extra)
            .filter(|d| {
                [&d.plan, &d.pending]
                    .into_iter()
                    .flatten()
                    .any(|p| p.policy.sources.iter().any(|s| s == source))
            })
            .map(Record::name)
            .collect())
    }

    fn load(&self, key: &Sealer) -> Result<Record> {
        let path = self.dir.join("plan.sealed");
        if !path.try_exists().map_err(Error::internal)? {
            return Ok(Record::default());
        }
        key.open_sealed(&fs::read(path).map_err(Error::internal)?)
            .and_then(|b| serde_json::from_slice(&b).ok())
            .ok_or_else(|| Error::internal("Cannot open cloud backup settings"))
    }
    fn save(&self, key: &Sealer, r: &Record) -> Result<()> {
        crate::prepare_private_dir(&self.dir)?;
        let tmp = self.dir.join("pending");
        let body = key.seal(&serde_json::to_vec(r).map_err(Error::internal)?);
        let mut f = fs::OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .mode(0o600)
            .open(&tmp)
            .map_err(Error::internal)?;
        f.write_all(&body)
            .and_then(|()| f.sync_all())
            .and_then(|()| fs::rename(tmp, self.dir.join("plan.sealed")))
            .and_then(|()| fs::File::open(&self.dir)?.sync_all())
            .map_err(Error::internal)
    }
    async fn dispatch(&self, state: &AppState, r: &Record, args: &Value) -> Result<Value> {
        let plan = r.pending.as_ref().or(r.plan.as_ref()).ok_or_else(invalid)?;
        let config = if r.job["action"] == "backup" && plan.policy.covers("config") {
            match crate::config_backup::export_file(state, plan.password.clone()).await {
                Ok(data) => data_encoding::BASE64.encode(&data),
                Err(_) => {
                    tracing::warn!("settings unavailable for backup");
                    String::new()
                }
            }
        } else {
            String::new()
        };
        let arg = |k: &str| args[k].as_str().unwrap_or_default();
        let left = args["left"].as_array().cloned().unwrap_or_default();
        let again = r.tried.as_ref().and_then(|t| t["again"].as_array());
        let again = again.cloned().unwrap_or_default();
        let list = |k: &str| args[k].as_array().cloned().unwrap_or_default();
        state.system.call(cloud_call(json!({"action":r.job["action"],"id":r.job["id"],"plan":plan,"known":r.names.keys().collect::<Vec<_>>(),"owed":r.owed,"config":config,"again":again,
            "manual":r.manual && plan.policy.hour.is_some(),
            "folder":args["folder"].as_bool().unwrap_or(false),
            "shareOnly":args["shareOnly"] == true,
            "restoredFolders":args["restoredFolders"].as_object().cloned().unwrap_or_default(),
            "acceptPartial":args["acceptPartial"] == true,
            "uid":arg("uid"),"account":arg("account"),"snapshot":arg("snapshot"),"path":arg("path"),"destination":arg("destination"),"name":arg("name"),"run":arg("run"),"item":arg("item"),"agreed":arg("agreed"),"left":left,
            "kind":arg("kind"),"others":args["others"].as_u64().unwrap_or(0),"people":list("people"),"absent":list("absent"),"previousVersions":args["previousVersions"]}))).await
    }
    #[cfg(test)]
    async fn begin(
        &self,
        state: &AppState,
        r: &mut Record,
        action: &str,
        args: &Value,
        trigger: Trigger,
    ) -> Result<()> {
        self.begin_target(state, r, None, action, args, trigger)
            .await
    }
    #[cfg(test)]
    async fn finish(&self, state: &AppState, r: &mut Record, job: Value) -> Result<()> {
        self.finish_target(state, r, None, job).await
    }
    async fn begin_target(
        &self,
        state: &AppState,
        root: &mut Record,
        dest_id: Option<&str>,
        action: &str,
        args: &Value,
        trigger: Trigger,
    ) -> Result<()> {
        let rotation = {
            let t = root.target_mut(dest_id)?;
            (action == "update-credentials")
                .then(|| t.rotation(args))
                .transpose()?
        };
        {
            let t = root.target_mut(dest_id)?;
            if action == "backup" && args["resume"] != true {
                t.started = Some(state.now());
                t.manual = args["manual"] == true || matches!(trigger, Trigger::Manual);
            }
            t.cancelled = false;
            t.job = json!({"action":action,"id":crate::random::token(),"done":false,"phase":"starting"});
        }
        // Only interrupted backups can be retried. Never replay a restore or init.
        self.save(&state.sealer, root)?;
        let dispatched = if let Some(plan) = rotation {
            let id = root.target_mut(dest_id)?.job["id"]
                .as_str()
                .ok_or_else(invalid)?
                .to_owned();
            let call = cloud_call(json!({"action":action,"id":id,"plan":plan}));
            *self.rotation.lock().unwrap() = Some((id, plan));
            state.system.call(call).await
        } else {
            let target_snapshot = root.target_mut(dest_id)?.clone();
            self.dispatch(state, &target_snapshot, args).await
        };
        match dispatched {
            Ok(job) => {
                root.target_mut(dest_id)?.job = job;
                self.save(&state.sealer, root)
            }
            Err(e) => {
                self.finish_target(
                    state,
                    root,
                    dest_id,
                    json!({"action":action,"done":true,"error":"Could not prepare or start the job."}),
                )
                .await?;
                match trigger {
                    Trigger::Manual => Err(e),
                    Trigger::Scheduler => Ok(()),
                }
            }
        }
    }
    async fn finish_target(
        &self,
        state: &AppState,
        root: &mut Record,
        dest_id: Option<&str>,
        job: Value,
    ) -> Result<()> {
        let now = state.now();
        let mut job = job;
        let refreshed_token = job
            .as_object_mut()
            .and_then(|m| m.remove("refreshedToken"))
            .and_then(|v| v.as_str().map(str::to_owned))
            .filter(|s| !s.is_empty() && s.len() <= 16384 && !s.contains(['\n', '\r', '\0']));
        let t = root.target_mut(dest_id)?;
        if job["action"] == "update-credentials" {
            if t.cancelled {
                job["error"] = json!("Cancelled");
            }
            let mut rotation = self.rotation.lock().unwrap();
            if job["error"].is_null() {
                if let Some((_, plan)) = rotation.as_ref().filter(|(id, _)| job["id"] == *id) {
                    t.plan = Some(plan.clone());
                } else {
                    job["error"] = json!("Verification interrupted. Enter the credentials again.");
                }
            } else {
                *rotation = None;
            }
        }
        let mut missed = Vec::new();
        if job["action"] == "backup" {
            missed = t.named(&job, "missed");
            let locked = t.named(&job, "locked");
            t.record_backup(&job, &missed, &locked, now);
            if job["gaveWay"] == true {
                t.queued = true;
                job["error"] = json!("Cancelled");
            }
            let settled = job["data"]["settled"].as_array().into_iter().flatten();
            for id in settled {
                t.owed.retain(|o| *id != *o.item);
            }
            if let Some(uncleaned) = job["data"]["uncleaned"].as_bool() {
                t.uncleaned = uncleaned;
            }
            if let Ok(partly) = serde_json::from_value(job["data"]["partly"].clone()) {
                t.partly = partly;
            }
            t.started = None;
        }
        if job["action"] == "contents" && job["error"].is_null() {
            let items = job["data"]["items"].take();
            job["data"]["items"] = bring::who_is_here(state, items).await?;
            t.listed = Some(job["data"]["items"].clone());
        }
        if job["action"] == "backup" {
            t.listed = None;
        }
        let is_part = job["action"] == "bring" || job["action"] == "bring-forget";
        if job["action"] == "bring" {
            t.brought(&job, now);
        } else if is_part {
            t.swept(&job);
        }
        let stopped: Vec<_> = job["stopped"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect();
        let ran: Vec<_> = (job["data"]["names"].as_object().into_iter().flatten())
            .filter(|(id, _)| id.starts_with("app:") || id.starts_with("custom:"))
            .filter_map(|(_, name)| name.as_str().map(str::to_owned))
            .filter(|name| !stopped.contains(name))
            .collect();
        let key = t.notice(job["action"].as_str().ok_or_else(invalid)?);
        let cleaning = (job["action"] == "backup" && job["error"].is_null())
            .then(|| (t.notice("clean"), t.uncleaned));
        let name = t.name();
        let pending = t.pending.take();
        let opened = pending
            .clone()
            .filter(|_| job["error"].is_null() && job["action"] == "connect");
        let success_notify = if job["error"].is_null() {
            if let Some(plan) = pending {
                t.schedule(&plan.policy, now);
                t.queued = plan.policy.all && job["action"] == "init";
                t.plan = Some(plan);
                t.last = None;
                t.history.clear();
                t.saved.clear();
                (t.tried, t.trying) = (None, false);
                (t.uncleaned, t.unsound) = (false, None);
                t.repository_bytes = None;
            }
            if let Some(bytes) = job["repositoryBytes"].as_u64() {
                t.repository_bytes = Some(bytes);
            }
            if job["action"] == "backup" {
                if missed.is_empty() {
                    t.last = Some(now);
                }
                t.trying |= t.untried(now);
                Some(true)
            } else {
                Some(false)
            }
        } else {
            None
        };
        let disk_away = job["action"] == "backup" && job["diskAway"] == true;
        let is_cancelled = job["error"] == "Cancelled";
        let mut bad = false;
        let still = job["action"] == "try" && !job["error"].is_null() && t.damaged();
        if job["action"] == "try" && !is_cancelled {
            let mut tried = job["data"]["tried"].clone();
            bad = tried["badCount"].as_u64().is_some_and(|n| n > 0);
            if let Some(found) = t.tried.take_if(|_| still) {
                tried = found;
            } else {
                tried["at"] = json!(now);
            }
            tried["error"] = job["error"].clone();
            t.tried = Some(tried);
        }
        let checked = job["action"] == "check" && job["error"].is_null();
        let cleared = checked.then(|| t.notice("try"));
        if checked {
            t.unsound = None;
        } else if job["damaged"] == true {
            t.unsound = Some(now);
        }
        if checked && t.untried(now) {
            (t.tried, t.trying) = (None, true);
        }
        // A restore never replaces a file. Whoever asked sees that at once, and
        // the backups are fine.
        let is_refused = job["refused"] == true;
        let is_rotation = job["action"] == "update-credentials";
        if let Some(tok) = refreshed_token
            && let Some(plan) = t.plan.as_mut()
        {
            plan.secret = tok;
        }
        t.job = job;
        // Backups of an earlier installation were opened with its key: that
        // stays the key here, and the next place needs no other one.
        if root.key.is_empty()
            && let Some(plan) = opened.filter(|p| written_key(&p.password).is_some())
        {
            root.key = plan.password;
        }
        if let Some(id) = dest_id
            && id != "default"
            && id != root.dest_id()
            && root
                .extra
                .iter()
                .any(|d| d.dest_id() == id && d.plan.is_none() && d.pending.is_none())
        {
            root.extra.retain(|d| d.dest_id() != id);
        }
        self.save(&state.sealer, root)?;
        if is_rotation {
            *self.rotation.lock().unwrap() = None;
        }
        if let Some(key) = cleared {
            crate::inbox::clear(state, key).await?;
        }
        match cleaning {
            Some((key, true)) => {
                let body = format!(
                    "The new backup on {name} is saved, but old ones there couldn’t be removed. Part of them may be damaged. Open Backups to check the whole backup."
                );
                let title = "Old backups couldn’t be cleaned up".into();
                let level = NotificationLevel::Warning;
                crate::dashboard::condition(state, "backups", &key, level, title, body).await?;
            }
            Some((key, false)) => crate::inbox::clear(state, key).await?,
            None => {}
        }
        for app in ran {
            crate::inbox::clear(state, format!("cloud:stopped:{app}")).await?;
        }
        for app in stopped {
            crate::dashboard::condition(
                state,
                "apps",
                &format!("cloud:stopped:{app}"),
                NotificationLevel::Error,
                format!("{app} didn’t start again"),
                "It was stopped for a few seconds for the backup. Start it under Apps.".into(),
            )
            .await?;
        }
        match success_notify {
            Some(true) if !missed.is_empty() => {
                let names = missed.into_iter().map(|(id, name)| match id.as_str() {
                    id if id.starts_with("pool:") => {
                        format!("everything on {name}, which can’t be read now")
                    }
                    _ => name,
                });
                let names: Vec<_> = names.collect();
                crate::dashboard::condition(
                    state,
                    "backups",
                    &key,
                    NotificationLevel::Warning,
                    "Backup incomplete".into(),
                    format!(
                        "Not saved to {name}: {}. Everything else was saved.",
                        names.join(", ")
                    ),
                )
                .await?;
            }
            Some(true) => {
                crate::dashboard::condition(
                    state,
                    "backups",
                    &key,
                    NotificationLevel::Success,
                    "Cloud backup completed".into(),
                    format!("A new recovery point is ready on {name}."),
                )
                .await?;
            }
            Some(false) if bad => {
                let body = format!(
                    "Some files from {name} came back damaged or not at all. Open Backups to see which."
                );
                let title = "A backup is damaged".into();
                let level = NotificationLevel::Error;
                crate::dashboard::condition(state, "backups", &key, level, title, body).await?;
            }
            Some(false) => {
                crate::inbox::clear(state, key).await?;
            }
            None if still => {}
            None if is_part => {}
            None if disk_away => {
                warn(state, &key, &format!("Nothing was saved to {name}. Check the backup disk under Disks and reconnect it for writing.")).await?;
            }
            None if !is_cancelled && !is_refused => {
                warn(
                    state,
                    &key,
                    &format!("The job for {name} failed. Open Backups to see why."),
                )
                .await?;
            }
            None => {}
        }
        Ok(())
    }
    async fn tick(&self, state: &AppState) -> Result<bool> {
        let _lock = self.lock.lock().await;
        let mut r = self.load(&state.sealer)?;
        let now = state.now();
        let ids: Vec<String> = std::iter::once(r.dest_id().to_owned())
            .chain(r.extra.iter().map(|d| d.dest_id().to_owned()))
            .collect();
        for id in &ids {
            let missed_now = {
                let t = r.target_mut(Some(id))?;
                if let (Some(plan), Some(since)) = (&t.plan, t.since) {
                    t.due = plan.policy.next(since);
                }
                if t.bringing() {
                    None
                } else if t.due.is_some_and(|at| now >= at + 3600) && !t.missed {
                    t.missed = true;
                    Some((t.notice("missed"), t.name()))
                } else {
                    None
                }
            };
            if let Some((key, name)) = missed_now {
                warn(
                    state,
                    &key,
                    &format!("The scheduled backup to {name} was missed. The server will catch up when it can."),
                )
                .await?;
                self.save(&state.sealer, &r)?;
            }
            self.remind(state, &mut r, id).await?;
        }
        let busy_id = ids
            .iter()
            .find(|id| r.target_mut(Some(id)).is_ok_and(|t| t.busy()))
            .cloned();
        if let Some(id) = busy_id {
            let (action, job_id, job_action, cancelled) = {
                let t = r.target_mut(Some(&id))?;
                (
                    if t.cancelled { "cancel" } else { "status" },
                    t.job["id"].clone(),
                    t.job["action"].clone(),
                    t.cancelled,
                )
            };
            let job = state
                .system
                .call(cloud_call(json!({"action":action,"id":job_id})))
                .await?;
            if job.is_null() {
                if job_action == "backup" && !cancelled {
                    self.begin_target(
                        state,
                        &mut r,
                        Some(&id),
                        "backup",
                        &json!({"resume":true}),
                        Trigger::Scheduler,
                    )
                    .await?;
                } else if job_action == "bring" && !cancelled {
                    let t = r.target_mut(Some(&id))?;
                    (t.job, t.now_back) = (Value::Null, None);
                    self.save(&state.sealer, &r)?;
                } else {
                    let error = if cancelled {
                        "Cancelled"
                    } else {
                        "Job interrupted. Start again."
                    };
                    let done = json!({"action":job_action,"done":true,"error":error});
                    self.finish_target(state, &mut r, Some(&id), done).await?;
                }
            } else if job["done"] == true {
                self.finish_target(state, &mut r, Some(&id), job).await?;
            }
        }
        let mut backed_up = false;
        if !r.any_busy() {
            for id in &ids {
                let due_now = {
                    let t = r.target_mut(Some(id))?;
                    if t.bringing() {
                        continue;
                    }
                    let due = t.due.is_some_and(|at| now >= at);
                    let queued = std::mem::take(&mut t.queued);
                    if due && let Some(policy) = t.plan.as_ref().map(|p| p.policy.clone()) {
                        t.schedule(&policy, now);
                    }
                    (due || queued).then(|| (t.notice("missed"), !due))
                };
                if let Some((key, manual)) = due_now {
                    crate::inbox::clear(state, key).await?;
                    self.begin_target(
                        state,
                        &mut r,
                        Some(id),
                        "backup",
                        &json!({"manual":manual}),
                        Trigger::Scheduler,
                    )
                    .await?;
                    backed_up = true;
                    break;
                }
            }
        }
        if !backed_up && !r.any_busy() && !self.bring_next(state, &mut r, &ids).await? {
            let waits = |id: &&String| {
                let t = r.target_mut(Some(id));
                t.is_ok_and(|t| std::mem::take(&mut t.trying) && t.plan.is_some())
            };
            if let Some(id) = ids.iter().find(waits) {
                self.begin_target(
                    state,
                    &mut r,
                    Some(id),
                    "try",
                    &json!({}),
                    Trigger::Scheduler,
                )
                .await?;
            }
        }
        Ok(r.any_busy())
    }
}
async fn warn(state: &AppState, key: &str, body: &str) -> Result<()> {
    crate::dashboard::condition(
        state,
        "backups",
        key,
        NotificationLevel::Error,
        "Off-site backup".into(),
        body.into(),
    )
    .await?;
    Ok(())
}
pub fn start(state: &mut AppState, dir: PathBuf) {
    let svc = Arc::new(Service {
        dir,
        lock: Mutex::new(()),
        rotation: Default::default(),
        oauth: Default::default(),
    });
    state.cloud = Some(svc.clone());
    let state = state.clone();
    tokio::spawn(async move {
        let mut warned = crate::inbox::active(&state, "cloud:scheduler")
            .await
            .unwrap_or(false);
        while state.system.started().await.is_none() {
            tokio::time::sleep(Duration::from_secs(5)).await;
        }
        let mut reconnected = false;
        loop {
            if !reconnected && let Ok(record) = svc.load(&state.sealer) {
                let endpoints: Vec<_> = std::iter::once(&record)
                    .chain(&record.extra)
                    .filter_map(|d| d.plan.as_ref())
                    .filter(|p| p.kind == "local")
                    .map(|p| &p.endpoint)
                    .collect();
                let call = cloud_call(json!({"action":"reconnect","endpoints":endpoints}));
                reconnected = state.system.call(call).await.is_ok_and(|v| v == true);
            }
            let seconds = match svc.tick(&state).await {
                Ok(active) => {
                    if warned {
                        warned = crate::inbox::clear(&state, "cloud:scheduler".into())
                            .await
                            .is_err();
                    }
                    if active { 2 } else { 15 }
                }
                Err(_) => {
                    if !warned {
                        warned=warn(&state,"cloud:scheduler","Cloud backup scheduler unavailable. Check storage and system services.").await.is_ok();
                    }
                    60
                }
            };
            tokio::time::sleep(Duration::from_secs(seconds)).await;
        }
    });
}
pub(crate) fn routes() -> Router<AppState> {
    Router::new().route("/settings/cloud-backup", post(handle))
}
/// The off-site destinations that something is saved to.
pub(crate) async fn destinations(state: &AppState) -> Result<Vec<String>> {
    let Some(svc) = &state.cloud else {
        return Ok(Vec::new());
    };
    let _lock = svc.lock.lock().await;
    let r = svc.load(&state.sealer)?;
    Ok(std::iter::once(&r)
        .chain(&r.extra)
        .filter(|d| d.plan.as_ref().is_some_and(|p| p.policy.saves()))
        .map(Record::name)
        .collect())
}

/// The latest backup attempt and the last run that actually saved items.
/// A cancelled or failed attempt does not clear an earlier partial result.
pub(crate) async fn backup_results(state: &AppState) -> Result<Vec<Value>> {
    let Some(svc) = &state.cloud else {
        return Ok(Vec::new());
    };
    let _lock = svc.lock.lock().await;
    let record = svc.load(&state.sealer)?;
    Ok(std::iter::once(&record)
        .chain(&record.extra)
        .filter_map(backup_result)
        .collect())
}

fn backup_result(record: &Record) -> Option<Value> {
    let policy = &record.plan.as_ref()?.policy;
    if !policy.saves() {
        return None;
    }
    let latest = record.history.first();
    let saved = record
        .history
        .iter()
        .find(|r| matches!(r["result"].as_str(), Some("success" | "partial")));
    let names = |key: &str| {
        saved
            .and_then(|r| r[key].as_array())
            .into_iter()
            .flatten()
            .filter(|item| item["id"].as_str().is_some_and(|id| policy.covers(id)))
            .filter_map(|item| {
                let kind = match item["id"].as_str()?.split(':').next()? {
                    "app" | "custom" => "app",
                    "vm" => "virtual machine",
                    "config" => "server settings",
                    _ => "folder",
                };
                Some(json!({"name": item["name"].as_str()?, "kind": kind}))
            })
            .collect::<Vec<_>>()
    };
    Some(json!({
        "running": record.busy() && record.job["action"] == "backup",
        "latestAttempt": latest.map_or("no backup yet", |r| r["result"].as_str().unwrap_or("unknown")),
        "lastSavedAt": saved.map(|r| &r["endedAt"]),
        "couldNotBeSaved": names("missed"),
        "locked": names("locked"),
    }))
}

/// Saves everything to every off-site destination now.
pub(crate) async fn back_up_now(state: &AppState) -> Result<()> {
    let svc = state.cloud.as_ref().ok_or_else(invalid)?;
    let lock = svc.lock.lock().await;
    let mut r = svc.load(&state.sealer)?;
    r.run_all();
    svc.save(&state.sealer, &r)?;
    drop(lock);
    svc.tick(state).await?;
    Ok(())
}

async fn handle(
    State(state): State<AppState>,
    Admin(admin): Admin,
    Client(client): Client,
    body: axum::body::Bytes,
) -> Result<impl IntoResponse> {
    let svc = state.cloud.as_ref().ok_or_else(invalid)?;
    if body.len() > 65536 {
        return Err(invalid());
    }
    let args: Value = serde_json::from_slice(&body).map_err(|_| invalid())?;
    let action = args["action"].as_str().ok_or_else(invalid)?;
    if matches!(action, "init" | "connect" | "disconnect" | "key") {
        crate::auth::confirm_password(
            &state,
            &admin,
            &client,
            args["currentPassword"].as_str().unwrap_or_default().into(),
        )
        .await?;
    }
    let reply = |v| ([(header::CACHE_CONTROL, "no-store")], Json(v));
    if matches!(action, "sources" | "places") {
        return Ok(reply(
            state
                .system
                .call(cloud_call(json!({"action":action,"uid":admin.account.uid128,"account":admin.account.name})))
                .await?,
        ));
    }
    if action == "oauth-start" {
        let provider = args["provider"].as_str().ok_or_else(invalid)?;
        let client_id = args["clientId"].as_str().unwrap_or_default().trim();
        let client_secret = args["clientSecret"].as_str().unwrap_or_default().trim();
        let prefer_code = args["flow"].as_str() == Some("code");
        let res = svc
            .oauth
            .start(provider, client_id, client_secret, prefer_code, state.now())
            .await?;
        return Ok(reply(res));
    }
    if action == "oauth-complete" {
        let session_id = args["sessionId"].as_str().ok_or_else(invalid)?;
        let code = args["code"].as_str();
        let res = svc.oauth.complete(session_id, code, state.now()).await?;
        return Ok(reply(res));
    }
    let lock = svc.lock.lock().await;
    let mut r = svc.load(&state.sealer)?;
    let dest_id = args["destinationId"].as_str().filter(|s| !s.is_empty());
    if action == "status" {
        let busy_id = r.busy_dest_id();
        let mut live_job = None;
        let mut failed_new_job = None;
        if let Some(id) = busy_id {
            let job_id = r.target_mut(Some(&id))?.job["id"].clone();
            let mut job = state
                .system
                .call(cloud_call(json!({"action":"status","id":job_id})))
                .await?;
            if job["done"] == true {
                let mut clean_job = job.clone();
                if let Some(m) = clean_job.as_object_mut() {
                    m.remove("refreshedToken");
                }
                svc.finish_target(&state, &mut r, Some(&id), job).await?;
                if dest_id == Some(id.as_str())
                    && !clean_job["error"].is_null()
                    && r.extra.iter().all(|d| d.dest_id() != id)
                    && r.dest_id() != id
                {
                    failed_new_job = Some(clean_job);
                }
            } else if !job.is_null() {
                if let Some(m) = job.as_object_mut() {
                    m.remove("refreshedToken");
                }
                live_job = Some((id, job));
            }
        }
        let mut view = r.view_for(dest_id);
        if let Some(failed) = failed_new_job {
            view["job"] = failed;
        }
        if let Some((ref id, ref job)) = live_job {
            if view["id"].as_str() == Some(id.as_str()) {
                view["job"] = job.clone();
            }
            if let Some(arr) = view["destinations"].as_array_mut() {
                for d in arr {
                    if d["id"].as_str() == Some(id.as_str()) {
                        d["job"] = job.clone();
                    }
                }
            }
        }
        return Ok(reply(view));
    }
    if action == "backup-all" {
        drop(lock);
        back_up_now(&state).await?;
        audit(
            &state,
            Some(admin.account.name),
            "cloud-backup",
            client,
            "ok",
        )
        .await;
        return Ok(reply(svc.load(&state.sealer)?.view_for(None)));
    }
    if action == "key" {
        if r.key.is_empty() {
            r.key = new_key();
            svc.save(&state.sealer, &r)?;
        }
        let others: Vec<_> = std::iter::once(&r)
            .chain(&r.extra)
            .filter(|d| d.plan.as_ref().is_some_and(|p| p.password != r.key))
            .map(Record::name)
            .collect();
        let name = Some(admin.account.name);
        audit(&state, name, "cloud-key", client, "ok").await;
        return Ok(reply(json!({"key":r.key,"others":others})));
    }
    let meanwhile = match action {
        "cancel" | "bring-end" => true,
        "bring-again" => {
            let copying = r.target_mut(dest_id)?.now_back.as_deref();
            args["item"].as_str().is_some_and(|i| copying != Some(i))
        }
        _ => false,
    };
    if r.any_busy() && !meanwhile {
        return Err(Error::bad_request(
            "busy",
            "Another backup task is running. Try again when it finishes.",
        ));
    }
    let adds = args["addDestination"] == true;
    if matches!(action, "disconnect" | "init" | "connect" | "backup")
        && !adds
        && r.target_mut(dest_id).is_ok_and(|t| t.bringing())
    {
        return Err(Error::bad_request(
            "bringing-back",
            "Not everything is back yet. Finish that first.",
        ));
    }
    let mut active_dest = dest_id.map(str::to_owned);
    let event = match action {
        "init" | "connect" => {
            let mut plan: Plan =
                serde_json::from_value(args["plan"].clone()).map_err(|_| invalid())?;
            if let Some(token_id) = args["oauthTokenId"].as_str().filter(|s| !s.is_empty()) {
                let tok = svc
                    .oauth
                    .take_token(token_id, &plan.kind, state.now())
                    .ok_or_else(invalid)?;
                plan.secret = tok.token_json;
                if plan.access.is_empty() {
                    plan.access = tok.client_id;
                }
                if plan.host_key.is_empty() {
                    plan.host_key = tok.client_secret;
                }
                if !tok.drive_id.is_empty() {
                    plan.drive_id = tok.drive_id;
                }
                if !tok.drive_type.is_empty() {
                    plan.drive_type = tok.drive_type;
                }
            }
            plan.policy.validate()?;
            if args["ownKey"] == true {
                plan.password = r.key.clone();
            } else if let Some(key) = written_key(&plan.password) {
                plan.password = key;
            }
            if plan.password.is_empty() {
                return Err(invalid());
            }
            plan.series = format!(
                "server-{}",
                data_encoding::HEXLOWER.encode(&crate::random::bytes::<12>())
            );
            let label = args["label"]
                .as_str()
                .unwrap_or_default()
                .trim()
                .chars()
                .take(64)
                .collect::<String>();
            let adding = dest_id == Some("new") || args["addDestination"] == true;
            let target_id = if adding && (r.plan.is_some() || r.pending.is_some()) {
                if 1 + r.extra.len() >= MAX_DESTINATIONS {
                    return Err(Error::bad_request(
                        "limit-reached",
                        "At most 8 backup destinations are supported.",
                    ));
                }
                let new_id = format!(
                    "dest-{}",
                    data_encoding::HEXLOWER.encode(&crate::random::bytes::<6>())
                );
                r.extra.push(Record {
                    id: new_id.clone(),
                    label,
                    pending: Some(plan),
                    ..Default::default()
                });
                Some(new_id)
            } else {
                let t = r.target_mut(if adding { None } else { dest_id })?;
                if !label.is_empty() {
                    t.label = label;
                }
                t.pending = Some(plan);
                Some(t.dest_id().to_owned())
            };
            active_dest = target_id.clone();
            svc.begin_target(
                &state,
                &mut r,
                target_id.as_deref(),
                action,
                &args,
                Trigger::Manual,
            )
            .await?;
            "cloud-connect"
        }
        "update-credentials" => {
            svc.begin_target(&state, &mut r, dest_id, action, &args, Trigger::Manual)
                .await?;
            "cloud-update-credentials"
        }
        "bring" => {
            let now = state.now();
            let t = r.target_mut(dest_id)?;
            if t.bringing() {
                return Err(invalid());
            }
            let listed = t.listed.as_ref().ok_or_else(|| {
                Error::bad_request(
                    "backups-changed",
                    "The backups changed. Open the list again.",
                )
            })?;
            let here = &args["here"];
            t.bring = Some(bring::Bring::new(listed, &args["items"], here, now)?);
            t.listed = None;
            svc.save(&state.sealer, &r)?;
            "cloud-restore"
        }
        "bring-again" => {
            let t = r.target_mut(dest_id)?;
            let list = t.bring.as_mut().filter(|b| b.open());
            list.ok_or_else(invalid)?.again(&args, &mut t.litter)?;
            svc.save(&state.sealer, &r)?;
            "cloud-restore"
        }
        "bring-end" => {
            let t = r.target_mut(dest_id)?;
            let copying = t.end_bring().ok_or_else(invalid)?;
            let (key, job_id) = (t.notice("waits"), t.job["id"].clone());
            svc.save(&state.sealer, &r)?;
            crate::inbox::clear(&state, key).await?;
            if copying {
                let call = cloud_call(json!({"action":"cancel","id":job_id}));
                let _ = state.system.call(call).await;
            }
            "cloud-restore"
        }
        "disconnect" => {
            let gone = r.target_mut(dest_id)?.clone();
            match dest_id {
                Some(id) if id != "default" && id != r.dest_id() => {
                    let before = r.extra.len();
                    r.extra.retain(|d| d.dest_id() != id);
                    if r.extra.len() == before {
                        return Err(invalid());
                    }
                    active_dest = None;
                }
                _ => {
                    let key = std::mem::take(&mut r.key);
                    if r.extra.is_empty() {
                        r = Record::default();
                    } else {
                        let mut promoted = r.extra.remove(0);
                        promoted.extra = std::mem::take(&mut r.extra);
                        r = promoted;
                    }
                    r.key = key;
                    active_dest = None;
                }
            }
            svc.save(&state.sealer, &r)?;
            for event in [
                "backup",
                "clean",
                "check",
                "try",
                "missed",
                "snapshots",
                "browse",
                "restore",
                "update-credentials",
            ] {
                crate::inbox::clear(&state, gone.notice(event)).await?;
            }
            "cloud-disconnect"
        }
        "policy" => {
            let t = r.target_mut(dest_id)?;
            t.set_policy(
                serde_json::from_value(args["policy"].clone()).map_err(|_| invalid())?,
                state.now(),
            )?;
            svc.save(&state.sealer, &r)?;
            "cloud-policy"
        }
        "cancel" if r.any_busy() => {
            let busy_id = r.busy_dest_id().ok_or_else(invalid)?;
            let job_id = {
                let t = r.target_mut(Some(&busy_id))?;
                t.cancelled = true;
                t.job["id"].clone()
            };
            svc.save(&state.sealer, &r)?;
            state
                .system
                .call(cloud_call(json!({"action":"cancel","id":job_id})))
                .await?;
            "cloud-cancel"
        }
        "backup" | "check" | "try" | "snapshots" | "browse" | "restore" | "contents"
            if r.target_mut(dest_id).is_ok_and(|t| t.plan.is_some()) =>
        {
            let params = json!({"uid":admin.account.uid128,"account":admin.account.name,
                "folder":args["folder"],
                "snapshot":args["snapshot"],"path":args["path"],"destination":args["destination"],"name":args["name"]});
            svc.begin_target(&state, &mut r, dest_id, action, &params, Trigger::Manual)
                .await?;
            match action {
                "backup" => "cloud-backup",
                "check" | "try" => "cloud-check",
                "restore" => "cloud-restore",
                _ => "cloud-browse",
            }
        }
        _ => return Err(invalid()),
    };
    audit(&state, Some(admin.account.name), event, client, "ok").await;
    Ok(reply(r.view_for(active_dest.as_deref())))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn example() -> Plan {
        serde_json::from_value(json!({"endpoint":"https://storage.example/bucket","kind":"s3","access":"private-id","secret":"private-token","password":"private-password","series":"server-one","region":"auto","hostKey":"","hour":3,"keep":7,"limit":128,"sources":["share:Photos"]})).unwrap()
    }
    fn service(dir: &tempfile::TempDir) -> Service {
        Service {
            dir: dir.path().join("cloud"),
            lock: Mutex::new(()),
            rotation: Default::default(),
            oauth: Default::default(),
        }
    }

    #[test]
    fn destinations_keep_separate_secrets_and_expose_only_policy() {
        let dir = tempfile::tempdir().unwrap();
        let svc = service(&dir);
        let key = Sealer::for_tests();
        let record = Record {
            plan: Some(example()),
            pending: Some(example()),
            ..Record::default()
        };
        svc.save(&key, &record).unwrap();
        let bytes = fs::read(svc.dir.join("plan.sealed")).unwrap();
        let view = svc.load(&key).unwrap().view();
        assert_eq!(view["plan"]["policy"]["keep"], 7);
        for secret in ["private-token", "private-password", "private-id"] {
            assert!(!view.to_string().contains(secret));
            assert!(!String::from_utf8_lossy(&bytes).contains(secret));
        }
        fs::write(svc.dir.join("plan.sealed"), &bytes[1..]).unwrap();
        assert!(svc.load(&key).is_err());
        multiple_destinations_seal_independently_and_hide_secrets();
    }

    #[tokio::test]
    async fn scheduled_backups_preserve_deadlines_and_record_failed_dispatch_once() {
        let dir = tempfile::tempdir().unwrap();
        let svc = service(&dir);
        let system = crate::system::FixedSystem::default().with(
            "cloud-backup",
            json!({"action":"update-credentials","done":false}),
        );
        let state = AppState::for_tests(None).0.with_system(system.clone());
        let mut r = Record {
            plan: Some(example()),
            last: Some(10),
            due: Some(50),
            ..Default::default()
        };
        let args = json!({"access":"replacement-id","secret":"replacement-secret","endpoint":"other","password":"ignored"});
        for (failed, cancelled) in [(true, false), (false, true), (false, false)] {
            svc.begin(&state, &mut r, "update-credentials", &args, Trigger::Manual)
                .await
                .unwrap();
            let saved = svc.load(&state.sealer).unwrap();
            assert_eq!(saved.plan.unwrap().secret, "private-token");
            let calls = system.calls();
            let Some(Call::CloudBackup(crate::system::CloudRequest(request))) = calls.last() else {
                panic!()
            };
            assert_eq!(request["plan"]["access"], "replacement-id");
            assert_eq!(request["plan"]["password"], "private-password");
            assert_eq!(request["plan"]["endpoint"], example().endpoint);
            let job = json!({"action":"update-credentials","id":request["id"],"done":true,"error":failed.then_some("rejected")});
            r.cancelled = cancelled;
            svc.finish(&state, &mut r, job).await.unwrap();
            r = svc.load(&state.sealer).unwrap();
            assert_eq!(
                r.plan.as_ref().unwrap().secret,
                if failed || cancelled {
                    "private-token"
                } else {
                    "replacement-secret"
                }
            );
            if cancelled {
                assert_eq!(r.job["error"], "Cancelled");
                assert_eq!(r.plan.as_ref().unwrap().access, "private-id");
                assert!(svc.rotation.lock().unwrap().is_none());
            }
            assert_eq!((r.last, r.due), (Some(10), Some(50)));
            assert!(!format!("{calls:?} {}", r.view()).contains("replacement"));
        }
        failed_scheduled_dispatch_is_reported_once_and_consumes_the_deadline().await;
    }

    async fn failed_scheduled_dispatch_is_reported_once_and_consumes_the_deadline() {
        let dir = tempfile::tempdir().unwrap();
        let svc = service(&dir);
        let system = Arc::new(crate::system::FixedSystem::default());
        let state = AppState::for_tests(None).0.with_system(system.clone());
        let record = Record {
            plan: Some(example()),
            due: Some(state.now()),
            ..Record::default()
        };
        svc.save(&state.sealer, &record).unwrap();
        for _ in 0..3 {
            assert!(!svc.tick(&state).await.unwrap());
        }
        let saved = svc.load(&state.sealer).unwrap();
        assert!(saved.job["error"].is_string());
        assert_eq!(saved.history[0]["result"], "failed");
        assert!(saved.due.unwrap() > state.now());
        assert_eq!(system.calls().len(), 1);
        let notices = state
            .store
            .run(|db| crate::store::notifications(db, 100))
            .await
            .unwrap();
        assert_eq!(
            notices
                .iter()
                .filter(|n| n.title == "Off-site backup")
                .count(),
            1
        );
    }

    #[tokio::test]
    async fn only_a_restore_that_went_wrong_raises_an_alert() {
        let dir = tempfile::tempdir().unwrap();
        let svc = service(&dir);
        let state = AppState::for_tests(None).0;
        let mut r = Record {
            plan: Some(example()),
            ..Record::default()
        };
        for (refused, alerts) in [(true, 0), (false, 1)] {
            let job = json!({"action":"restore","done":true,"error":"x","refused":refused});
            svc.finish(&state, &mut r, job).await.unwrap();
            let notices = state
                .store
                .run(|db| crate::store::notifications(db, 100))
                .await
                .unwrap();
            assert_eq!(notices.len(), alerts);
        }
    }

    #[tokio::test]
    async fn settings_use_the_existing_encrypted_restore_format() {
        let dir = tempfile::tempdir().unwrap();
        let svc = service(&dir);
        let system =
            crate::system::FixedSystem::default().with("cloud-backup", json!({"done":false}));
        system.set("export-config", json!({"shares":["Docs"]}));
        let state = AppState::for_tests(None).0.with_system(system.clone());
        let mut plan = example();
        plan.policy.sources = vec!["config".into()];
        let record = Record {
            plan: Some(plan),
            job: json!({"action":"backup","id":"settings"}),
            ..Default::default()
        };
        svc.dispatch(&state, &record, &Value::Null).await.unwrap();
        let calls = system.calls();
        let Some(Call::CloudBackup(crate::system::CloudRequest(request))) = calls.last() else {
            panic!("missing cloud job")
        };
        let data = data_encoding::BASE64
            .decode(request["config"].as_str().unwrap().as_bytes())
            .unwrap();
        let plain = crate::config_backup::decrypt("private-password", &data).unwrap();
        let bundle: Value = serde_json::from_slice(&plain).unwrap();
        assert_eq!(bundle["system"]["shares"][0], "Docs");
        assert!(!bundle.to_string().contains("private-token"));
    }

    fn multiple_destinations_seal_independently_and_hide_secrets() {
        let dir = tempfile::tempdir().unwrap();
        let svc = service(&dir);
        let key = Sealer::for_tests();
        let mut gdrive = example();
        gdrive.kind = "gdrive".into();
        gdrive.endpoint = "Backups/Home".into();
        gdrive.secret = r#"{"access_token":"secret-oauth-token","token_type":"Bearer"}"#.into();

        let mut local = example();
        local.kind = "local".into();
        local.endpoint = "/srv/enzimos-mounts/usb-disk/repo".into();
        local.access.clear();
        local.secret.clear();

        let record = Record {
            id: "default".into(),
            label: "USB Disk".into(),
            plan: Some(local),
            extra: vec![Record {
                id: "dest-cloud1".into(),
                label: "Google Drive".into(),
                plan: Some(gdrive),
                ..Default::default()
            }],
            ..Default::default()
        };
        svc.save(&key, &record).unwrap();
        let loaded = svc.load(&key).unwrap();
        let view = loaded.view_for(Some("dest-cloud1"));
        assert_eq!(view["id"], "dest-cloud1");
        assert_eq!(view["plan"]["kind"], "gdrive");
        assert_eq!(view["destinations"].as_array().unwrap().len(), 2);
        let serialized = view.to_string();
        assert!(!serialized.contains("secret-oauth-token"));
        assert!(!serialized.contains("private-password"));
    }

    #[tokio::test]
    async fn finish_persists_refreshed_token_and_strips_it_from_job() {
        let dir = tempfile::tempdir().unwrap();
        let svc = service(&dir);
        let state = AppState::for_tests(None).0;
        let mut plan = example();
        plan.kind = "onedrive".into();
        plan.endpoint = "Backups".into();
        plan.secret = r#"{"access_token":"old-tok","refresh_token":"old-ref"}"#.into();
        plan.drive_id = "drv-1".into();
        plan.drive_type = "personal".into();
        let mut record = Record {
            plan: Some(plan),
            job: json!({"action":"backup","id":"j1","done":false}),
            ..Default::default()
        };
        let rotated = r#"{"access_token":"new-tok","refresh_token":"new-ref"}"#;
        svc.finish_target(
            &state,
            &mut record,
            None,
            json!({
                "id": "j1",
                "action": "backup",
                "done": true,
                "error": Value::Null,
                "refreshedToken": rotated
            }),
        )
        .await
        .unwrap();
        let loaded = svc.load(&state.sealer).unwrap();
        assert_eq!(loaded.plan.as_ref().unwrap().secret, rotated);
        assert_eq!(loaded.plan.as_ref().unwrap().drive_id, "drv-1");
        assert_eq!(loaded.plan.as_ref().unwrap().drive_type, "personal");
        assert!(loaded.job.get("refreshedToken").is_none());
        assert!(!loaded.view().to_string().contains("new-ref"));
    }

    #[tokio::test]
    async fn backup_status_tracks_coverage_partial_runs_and_damage() {
        let dir = tempfile::tempdir().unwrap();
        let svc = service(&dir);
        let state = AppState::for_tests(None).0;
        let mut plan = example();
        plan.policy =
            serde_json::from_value(json!({"all":true,"except":["vm:toy"],"limit":0,"hour":3}))
                .unwrap();
        let mut record = Record {
            key: new_key(),
            pending: Some(plan),
            ..Default::default()
        };
        let made = json!({"action":"init","done":true});
        svc.finish(&state, &mut record, made).await.unwrap();
        assert!(record.queued);
        let job = json!({"action":"backup","done":true,"data":{"saved":["share:Docs"],"missed":[],"names":{}}});
        svc.finish(&state, &mut record, job).await.unwrap();
        let index = svc.backup_index(&state.sealer).await;
        assert_eq!(index.status("share:Docs"), (true, Some(state.now())));
        assert_eq!(index.status("share:New"), (true, None));
        assert_eq!(index.status("vm:toy"), (false, None));
        let gave_way = json!({"action":"backup","done":true,"error":"Waiting","gaveWay":true});
        svc.finish(&state, &mut record, gave_way).await.unwrap();
        assert!(record.queued);
        assert_eq!(record.history[0]["result"], "cancelled");
        assert!(!record.view().to_string().contains(&record.key));
        let typed = record.key.to_lowercase().replace('-', " ");
        assert_eq!(written_key(&typed), Some(record.key.clone()));
        let mut plan = record.plan.clone().unwrap();
        plan.password = record.key.clone();
        let mut again = Record {
            pending: Some(plan),
            ..Default::default()
        };
        let made = json!({"action":"connect","done":true});
        svc.finish(&state, &mut again, made).await.unwrap();
        assert_eq!(again.key, record.key);
        a_backup_that_missed_something_is_no_full_success().await;
        damage_is_remembered_until_a_full_check_passes().await;
    }

    async fn damage_is_remembered_until_a_full_check_passes() {
        let dir = tempfile::tempdir().unwrap();
        let svc = service(&dir);
        let state = AppState::for_tests(None).0;
        let mut record = Record {
            plan: Some(example()),
            ..Default::default()
        };
        let found = json!({"badCount":1,"bad":["Photos: a"],"again":["/photos/a"]});
        for job in [
            json!({"action":"try","done":true,"data":{"tried":found}}),
            json!({"action":"try","done":true,"error":"Not reachable"}),
        ] {
            svc.finish(&state, &mut record, job).await.unwrap();
            assert!(record.damaged());
            assert_eq!(record.tried.as_ref().unwrap()["again"][0], "/photos/a");
        }
        let notices = state.store.run(|db| crate::store::notifications(db, 100));
        assert_eq!(notices.await.unwrap()[0].title, "A backup is damaged");
        for job in [
            json!({"action":"check","done":true,"error":"Damaged","damaged":true}),
            json!({"action":"backup","done":true,"data":{"uncleaned":true,"locked":["pool:safe"]}}),
        ] {
            svc.finish(&state, &mut record, job).await.unwrap();
            assert!(record.unsound.is_some());
        }
        assert_eq!(record.history[0]["result"], "success");
        assert_eq!(record.history[0]["locked"][0]["name"], "safe");
        let notices = state.store.run(|db| crate::store::notifications(db, 100));
        let old = "Old backups couldn’t be cleaned up";
        assert!(notices.await.unwrap().iter().any(|n| n.title == old));
        let passed = json!({"action":"check","done":true});
        svc.finish(&state, &mut record, passed).await.unwrap();
        assert!(record.tried.is_none() && record.trying && record.unsound.is_none());
    }

    async fn a_backup_that_missed_something_is_no_full_success() {
        let dir = tempfile::tempdir().unwrap();
        let svc = service(&dir);
        let state = AppState::for_tests(None).0;
        let mut plan = example();
        plan.policy.sources = vec!["share:Docs".into(), "smart:0f".into()];
        let mut record = Record {
            plan: Some(plan),
            ..Default::default()
        };
        let names = json!({"share:Docs":"Docs","smart:0f":"Photos"});
        for data in [
            json!({"saved":["share:Docs","smart:0f"],"missed":[],"names":names}),
            json!({"saved":["share:Docs"],"missed":["smart:0f"],"names":{"share:Docs":"Docs"}}),
        ] {
            let job = json!({"action":"backup","done":true,"data":data});
            svc.finish(&state, &mut record, job).await.unwrap();
            if record.history.len() == 1 {
                record.history[0]["endedAt"] = json!(5);
                record.last = Some(5);
                record.saved.insert("smart:0f".into(), 5);
            }
        }
        record
            .plan
            .as_mut()
            .unwrap()
            .policy
            .sources
            .push("share:New".into());
        svc.save(&state.sealer, &record).unwrap();
        assert_eq!(record.last, Some(5));
        assert_eq!(record.history[0]["result"], "partial");
        assert_eq!(record.history[0]["missed"][0]["name"], "Photos");
        record.history.insert(0, json!({"result":"cancelled"}));
        let result = backup_result(&record).unwrap();
        assert_eq!(result["latestAttempt"], "cancelled");
        assert_eq!(
            result["couldNotBeSaved"],
            json!([{"name":"Photos","kind":"folder"}])
        );
        let index = svc.backup_index(&state.sealer).await;
        assert_eq!(index.status("share:New"), (true, None));
        assert_eq!(index.status("smart:0f"), (true, Some(5)));
        assert_eq!(index.status("share:Docs"), (true, Some(state.now())));
        let notices = state
            .store
            .run(|db| crate::store::notifications(db, 100))
            .await
            .unwrap();
        assert_eq!(notices[0].title, "Backup incomplete");
        assert!(notices[0].body.contains("Photos"));
    }
}
