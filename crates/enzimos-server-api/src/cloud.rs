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
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{fs, io::Write, os::unix::fs::OpenOptionsExt, path::PathBuf, sync::Arc, time::Duration};
use tokio::sync::Mutex;

#[derive(Clone, Default, Deserialize, Serialize)]
struct Policy {
    sources: Vec<String>,
    keep: u16,
    limit: u32,
    hour: Option<u8>,
}
impl Policy {
    fn validate(&self) -> Result<()> {
        if self.sources.len() > 256
            || self.sources.iter().any(|id| id.len() > 256)
            || self
                .hour
                .is_some_and(|h| h >= 24 || self.sources.is_empty())
            || !(1..=3650).contains(&self.keep)
            || self.limit > 1_000_000
        {
            return Err(invalid());
        }
        Ok(())
    }
    fn next(&self, now: i64) -> Option<i64> {
        let at = now.div_euclid(86400) * 86400 + i64::from(self.hour?) * 3600;
        Some(if at <= now { at + 86400 } else { at })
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
    #[serde(default)]
    series: String,
    #[serde(flatten)]
    policy: Policy,
}
#[derive(Default, Serialize, Deserialize)]
struct Record {
    plan: Option<Plan>,
    pending: Option<Plan>,
    job: Value,
    last: Option<i64>,
    due: Option<i64>,
    missed: bool,
    #[serde(default)]
    cancelled: bool,
    #[serde(default)]
    started: Option<i64>,
    #[serde(default)]
    history: Vec<Value>,
    #[serde(default)]
    repository_bytes: Option<u64>,
}
impl Record {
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
    fn record_backup(&mut self, job: &Value, now: i64) {
        let result = match job["error"].as_str() {
            None => "success",
            Some("Cancelled") => "cancelled",
            Some(_) => "failed",
        };
        let error = job["error"]
            .as_str()
            .map(|s| s.chars().take(360).collect::<String>());
        self.history.insert(
            0,
            json!({"startedAt":self.started.unwrap_or(now),"endedAt":now,
            "result":result,"bytesAdded":job["bytesAdded"].as_u64(),"error":error}),
        );
        self.history.truncate(500);
    }
    fn busy(&self) -> bool {
        self.job["done"] == false
    }
    fn view(&self) -> Value {
        let plan = self.plan.as_ref().map(
            |p| json!({"kind":p.kind,"endpoint":p.endpoint,"region":p.region,"policy":p.policy}),
        );
        json!({"plan":plan,"job":self.job,"last":self.last,"due":self.due,"history":self.history,"repositoryBytes":self.repository_bytes})
    }
    fn set_policy(&mut self, policy: Policy, now: i64) -> Result<()> {
        policy.validate()?;
        let plan = self.plan.as_mut().ok_or_else(invalid)?;
        if policy.hour != plan.policy.hour {
            self.due = policy.next(now);
            self.missed = false;
        }
        plan.policy = policy;
        Ok(())
    }
}
pub(crate) struct Service {
    dir: PathBuf,
    lock: Mutex<()>,
    rotation: std::sync::Mutex<Option<(String, Plan)>>,
}
fn cloud_call(body: Value) -> Call {
    Call::CloudBackup(crate::system::CloudRequest(body))
}
fn invalid() -> Error {
    Error::bad_request("request-invalid", "Check the cloud backup options.")
}
enum Trigger {
    Manual,
    Scheduler,
}

impl Service {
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
        let config =
            if r.job["action"] == "backup" && plan.policy.sources.iter().any(|id| id == "config") {
                data_encoding::BASE64
                    .encode(&crate::config_backup::export_file(state, plan.password.clone()).await?)
            } else {
                String::new()
            };
        let arg = |k: &str| args[k].as_str().unwrap_or_default();
        state.system.call(cloud_call(json!({"action":r.job["action"],"id":r.job["id"],"plan":plan,"config":config,"resume":args["resume"].as_bool().unwrap_or(false),
            "folder":args["folder"].as_bool().unwrap_or(false),
            "uid":arg("uid"),"account":arg("account"),"snapshot":arg("snapshot"),"path":arg("path"),"destination":arg("destination"),"name":arg("name")}))).await
    }
    async fn begin(
        &self,
        state: &AppState,
        r: &mut Record,
        action: &str,
        args: &Value,
        trigger: Trigger,
    ) -> Result<()> {
        let rotation = (action == "update-credentials")
            .then(|| r.rotation(args))
            .transpose()?;
        if action == "backup" && args["resume"] != true {
            r.started = Some(state.now());
        }
        r.cancelled = false;
        r.job =
            json!({"action":action,"id":crate::random::token(),"done":false,"phase":"starting"});
        // An interrupted backup is retryable. Never replay a restore or init.
        self.save(&state.sealer, r)?;
        let dispatched = if let Some(plan) = rotation {
            let id = r.job["id"].as_str().ok_or_else(invalid)?.to_owned();
            let call = cloud_call(json!({"action":action,"id":id,"plan":plan}));
            *self.rotation.lock().unwrap() = Some((id, plan));
            state.system.call(call).await
        } else {
            self.dispatch(state, r, args).await
        };
        match dispatched {
            Ok(job) => {
                r.job = job;
                self.save(&state.sealer, r)
            }
            Err(e) => {
                self.finish(state,r,json!({"action":action,"done":true,"error":"Could not prepare or start the job."})).await?;
                // finish has persisted and announced the failed job. Only
                // scheduler infrastructure failures should reach the outer alarm.
                match trigger {
                    Trigger::Manual => Err(e),
                    Trigger::Scheduler => Ok(()),
                }
            }
        }
    }
    async fn finish(&self, state: &AppState, r: &mut Record, job: Value) -> Result<()> {
        let now = state.now();
        let mut job = job;
        if job["action"] == "update-credentials" {
            if r.cancelled {
                job["error"] = json!("Cancelled");
            }
            let mut rotation = self.rotation.lock().unwrap();
            if job["error"].is_null() {
                if let Some((_, plan)) = rotation.as_ref().filter(|(id, _)| job["id"] == *id) {
                    r.plan = Some(plan.clone());
                } else {
                    job["error"] = json!("Verification interrupted. Enter the credentials again.");
                }
            } else {
                *rotation = None;
            }
        }
        if job["action"] == "backup" {
            r.record_backup(&job, now);
            r.started = None;
        }
        let pending = r.pending.take();
        let key = format!("cloud:{}", job["action"].as_str().ok_or_else(invalid)?);
        if job["error"].is_null() {
            if let Some(plan) = pending {
                r.due = plan.policy.next(now);
                r.missed = false;
                r.plan = Some(plan);
                r.last = None;
                r.history.clear();
                r.repository_bytes = None;
            }
            if let Some(bytes) = job["repositoryBytes"].as_u64() {
                r.repository_bytes = Some(bytes);
            }
            if job["action"] == "backup" {
                r.last = Some(now);
                crate::dashboard::condition(
                    state,
                    "backups",
                    &key,
                    NotificationLevel::Success,
                    "Cloud backup completed".into(),
                    "The off-site recovery point is ready.".into(),
                )
                .await?;
            } else {
                crate::inbox::clear(state, key).await?;
            }
        } else if job["error"] != "Cancelled" {
            warn(
                state,
                &key,
                "Cloud backup job failed. Open Settings to check the repository and job status.",
            )
            .await?;
        }
        r.job = job;
        self.save(&state.sealer, r)?;
        if r.job["action"] == "update-credentials" {
            *self.rotation.lock().unwrap() = None;
        }
        Ok(())
    }
    async fn tick(&self, state: &AppState) -> Result<bool> {
        let _lock = self.lock.lock().await;
        let mut r = self.load(&state.sealer)?;
        let now = state.now();
        if r.due.is_some_and(|at| now >= at + 3600) && !r.missed {
            warn(
                state,
                "cloud:missed",
                "A scheduled cloud backup was missed. The server will catch up when available.",
            )
            .await?;
            r.missed = true;
            self.save(&state.sealer, &r)?;
        }
        if r.busy() {
            let action = if r.cancelled { "cancel" } else { "status" };
            let job = state
                .system
                .call(cloud_call(json!({"action":action,"id":r.job["id"]})))
                .await?;
            if job.is_null() {
                if r.job["action"] == "backup" && !r.cancelled {
                    self.begin(
                        state,
                        &mut r,
                        "backup",
                        &json!({"resume":true}),
                        Trigger::Scheduler,
                    )
                    .await?;
                } else {
                    let error = if r.cancelled {
                        "Cancelled"
                    } else {
                        "Job interrupted. Start again."
                    };
                    let done = json!({"action":r.job["action"],"done":true,"error":error});
                    self.finish(state, &mut r, done).await?;
                }
            } else if job["done"] == true {
                self.finish(state, &mut r, job).await?;
            }
        }
        if !r.busy() && r.due.is_some_and(|at| now >= at) {
            r.due = r.plan.as_ref().and_then(|p| p.policy.next(now));
            r.missed = false;
            crate::inbox::clear(state, "cloud:missed".into()).await?;
            self.begin(state, &mut r, "backup", &Value::Null, Trigger::Scheduler)
                .await?;
        }
        Ok(r.busy())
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
    });
    state.cloud = Some(svc.clone());
    let state = state.clone();
    tokio::spawn(async move {
        let mut warned = crate::inbox::active(&state, "cloud:scheduler")
            .await
            .unwrap_or(false);
        loop {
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
    if matches!(action, "init" | "connect" | "disconnect") {
        crate::auth::confirm_password(
            &state,
            &admin,
            &client,
            args["currentPassword"].as_str().unwrap_or_default().into(),
        )
        .await?;
    }
    let reply = |v| ([(header::CACHE_CONTROL, "no-store")], Json(v));
    if action == "sources" {
        return Ok(reply(
            state
                .system
                .call(cloud_call(json!({"action":"sources","uid":admin.account.uid128,"account":admin.account.name})))
                .await?,
        ));
    }
    let _lock = svc.lock.lock().await;
    let mut r = svc.load(&state.sealer)?;
    if action == "status" {
        let mut view = r.view();
        if r.busy() {
            let job = state
                .system
                .call(cloud_call(json!({"action":"status","id":r.job["id"]})))
                .await?;
            if job["done"] == true {
                svc.finish(&state, &mut r, job).await?;
                view = r.view();
            } else if !job.is_null() {
                view["job"] = job;
            }
        }
        return Ok(reply(view));
    }
    if r.busy() && action != "cancel" {
        return Err(Error::bad_request("busy", "A cloud job is running."));
    }
    let event = match action {
        "init" | "connect" => {
            let mut plan: Plan =
                serde_json::from_value(args["plan"].clone()).map_err(|_| invalid())?;
            plan.policy.validate()?;
            plan.series = format!(
                "server-{}",
                data_encoding::HEXLOWER.encode(&crate::random::bytes::<12>())
            );
            r.pending = Some(plan);
            svc.begin(&state, &mut r, action, &args, Trigger::Manual)
                .await?;
            "cloud-connect"
        }
        "update-credentials" => {
            svc.begin(&state, &mut r, action, &args, Trigger::Manual)
                .await?;
            "cloud-update-credentials"
        }
        "disconnect" => {
            r = Record::default();
            svc.save(&state.sealer, &r)?;
            "cloud-disconnect"
        }
        "policy" => {
            r.set_policy(
                serde_json::from_value(args["policy"].clone()).map_err(|_| invalid())?,
                state.now(),
            )?;
            svc.save(&state.sealer, &r)?;
            "cloud-policy"
        }
        "cancel" if r.busy() => {
            r.cancelled = true;
            svc.save(&state.sealer, &r)?;
            state
                .system
                .call(cloud_call(json!({"action":"cancel","id":r.job["id"]})))
                .await?;
            "cloud-cancel"
        }
        "backup" | "check" | "snapshots" | "browse" | "restore" if r.plan.is_some() => {
            let params = json!({"uid":admin.account.uid128,"account":admin.account.name,
                "folder":args["folder"],
                "snapshot":args["snapshot"],"path":args["path"],"destination":args["destination"],"name":args["name"]});
            svc.begin(&state, &mut r, action, &params, Trigger::Manual)
                .await?;
            match action {
                "backup" => "cloud-backup",
                "check" => "cloud-check",
                "restore" => "cloud-restore",
                _ => "cloud-browse",
            }
        }
        _ => return Err(invalid()),
    };
    audit(&state, Some(admin.account.name), event, client, "ok").await;
    Ok(reply(r.view()))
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
        }
    }

    #[test]
    fn plans_are_sealed_and_only_policy_is_returned() {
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
    }
    #[tokio::test]
    async fn rotate_only_after_verification_and_preserve_schedule() {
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
    }

    #[tokio::test]
    async fn history_keeps_recent_runs_and_last_measured_size() {
        let dir = tempfile::tempdir().unwrap();
        let svc = service(&dir);
        let state = AppState::for_tests(None).0;
        let mut r = Record {
            started: Some(7),
            history: vec![Value::Null; 500],
            ..Default::default()
        };
        svc.finish(
            &state,
            &mut r,
            json!({"action":"backup","done":true,"bytesAdded":123,"repositoryBytes":456}),
        )
        .await
        .unwrap();
        svc.finish(
            &state,
            &mut r,
            json!({"action":"backup","done":true,"error":"Cancelled"}),
        )
        .await
        .unwrap();
        let v = svc.load(&state.sealer).unwrap().view();
        assert_eq!(v["history"].as_array().unwrap().len(), 500);
        assert_eq!(v["history"][0]["result"], "cancelled");
        assert_eq!(v["history"][1]["startedAt"], 7);
        assert_eq!(v["history"][1]["bytesAdded"], 123);
        assert_eq!(v["repositoryBytes"], 456);
    }

    #[tokio::test]
    async fn failed_scheduled_dispatch_is_reported_once_and_consumes_the_deadline() {
        let dir = tempfile::tempdir().unwrap();
        let svc = service(&dir);
        // No worker response is configured, so dispatch fails immediately.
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
    async fn missed_schedule_catches_up_once_and_reports_failure() {
        let dir = tempfile::tempdir().unwrap();
        let svc = service(&dir);
        let system = crate::system::FixedSystem::default().with(
            "cloud-backup",
            json!({"id":"active","action":"backup","done":false}),
        );
        let state = AppState::for_tests(None).0.with_system(system.clone());
        let record = Record {
            plan: Some(example()),
            due: Some(state.now() - 86400),
            ..Record::default()
        };
        svc.save(&state.sealer, &record).unwrap();
        assert!(svc.tick(&state).await.unwrap());
        assert!(svc.tick(&state).await.unwrap());
        assert!(svc.load(&state.sealer).unwrap().due.unwrap() > state.now());
        system.set(
            "cloud-backup",
            json!({"action":"backup","done":true,"error":"failed"}),
        );
        assert!(!svc.tick(&state).await.unwrap());
        assert!(!svc.tick(&state).await.unwrap());
        assert_eq!(
            system
                .calls()
                .iter()
                .filter(|c| matches!(c,Call::CloudBackup(crate::system::CloudRequest(v)) if v["action"]=="backup"))
                .count(),
            1
        );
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
            2
        );
    }
    #[tokio::test]
    async fn successful_jobs_clear_only_their_own_incident() {
        let dir = tempfile::tempdir().unwrap();
        let svc = service(&dir);
        let state = AppState::for_tests(None).0;
        let mut record = Record::default();
        for action in ["backup", "restore"] {
            svc.finish(
                &state,
                &mut record,
                json!({"action":action,"done":true,"error":"failed"}),
            )
            .await
            .unwrap();
        }
        assert!(crate::inbox::active(&state, "cloud:restore").await.unwrap());
        svc.finish(&state, &mut record, json!({"action":"restore","done":true}))
            .await
            .unwrap();
        assert!(!crate::inbox::active(&state, "cloud:restore").await.unwrap());
        assert!(crate::inbox::active(&state, "cloud:backup").await.unwrap());
        svc.finish(&state, &mut record, json!({"action":"backup","done":true}))
            .await
            .unwrap();
        assert!(!crate::inbox::active(&state, "cloud:backup").await.unwrap());
    }

    #[tokio::test]
    async fn healthy_scheduler_start_resolves_a_persisted_failure() {
        let dir = tempfile::tempdir().unwrap();
        let mut state = AppState::for_tests(None).0;
        warn(&state, "cloud:scheduler", "Unavailable")
            .await
            .unwrap();
        start(&mut state, dir.path().to_owned());
        tokio::time::timeout(std::time::Duration::from_secs(3), async {
            while crate::inbox::active(&state, "cloud:scheduler")
                .await
                .unwrap()
            {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn cancelled_restore_finishes_without_a_failure_alert() {
        let dir = tempfile::tempdir().unwrap();
        let svc = service(&dir);
        let state = AppState::for_tests(None).0;
        let mut record = Record::default();
        svc.finish(
            &state,
            &mut record,
            json!({"action":"restore","done":true,"error":"Cancelled"}),
        )
        .await
        .unwrap();
        assert_eq!(svc.load(&state.sealer).unwrap().job["error"], "Cancelled");
        let notices = state
            .store
            .run(|db| crate::store::notifications(db, 100))
            .await
            .unwrap();
        assert!(!notices.iter().any(|n| n.title == "Off-site backup"));
    }

    #[tokio::test]
    async fn retry_only_an_interrupted_uncancelled_backup() {
        let dir = tempfile::tempdir().unwrap();
        let svc = service(&dir);
        let system = crate::system::FixedSystem::default().with("cloud-backup", Value::Null);
        let state = AppState::for_tests(None).0.with_system(system.clone());
        for (action, cancelled) in [("restore", false), ("backup", true), ("backup", false)] {
            let record = Record {
                plan: Some(example()),
                job: json!({"id":"missing","action":action,"done":false}),
                cancelled,
                ..Record::default()
            };
            svc.save(&state.sealer, &record).unwrap();
            svc.tick(&state).await.unwrap();
        }
        let starts = system
            .calls()
            .into_iter()
            .filter_map(|c| match c {
                Call::CloudBackup(crate::system::CloudRequest(v))
                    if v["action"] != "status" && v["action"] != "cancel" =>
                {
                    Some(v["action"].clone())
                }
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(starts, vec![json!("backup")]);
        assert!(!format!("{:?}", system.calls()).contains("private-password"));
    }
    #[test]
    fn daily_utc_schedule_and_limits() {
        let mut policy = example().policy;
        assert_eq!(policy.next(1), Some(10800));
        assert_eq!(policy.next(10800), Some(97200));
        policy.hour = None;
        assert_eq!(policy.next(0), None);
        policy.keep = 0;
        assert!(policy.validate().is_err());
        policy.keep = 1;
        policy.hour = Some(24);
        assert!(policy.validate().is_err());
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
}
