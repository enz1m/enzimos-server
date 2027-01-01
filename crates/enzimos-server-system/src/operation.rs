//! Durable operation records, one JSON file each in a root-owned directory.

use std::collections::BTreeMap;
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

/// Records kept on disk; the oldest finished ones are removed beyond this.
const CAPACITY: usize = 256;
/// An unsubmitted plan older than this can no longer be submitted.
pub const PLAN_LIFETIME_SECONDS: i64 = 60 * 60;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum State {
    /// Planned and waiting for the caller to submit it by its digest.
    Planned,
    Queued,
    Running,
    Completed,
    /// Refused or failed without an uncertain outcome; `error` says why.
    Failed,
    Cancelled,
    /// Interrupted while running. The system may be partly changed; the
    /// operation is never repeated.
    Uncertain,
}

impl State {
    pub fn is_finished(self) -> bool {
        matches!(
            self,
            State::Completed | State::Failed | State::Cancelled | State::Uncertain
        )
    }
}

/// Every state change a record may make. This is System1's lifecycle (enzimos-packages
/// `operation_record::transition`) with one addition: `running` may end in `failed`, where
/// System1 reports a definite failure as a completed record with an error result. A running
/// record may also stay running while its progress step advances.
pub const TRANSITIONS: &[(State, State)] = &[
    (State::Planned, State::Queued),
    (State::Planned, State::Cancelled),
    (State::Queued, State::Running),
    (State::Queued, State::Cancelled),
    (State::Queued, State::Uncertain),
    (State::Running, State::Running),
    (State::Running, State::Completed),
    (State::Running, State::Uncertain),
    (State::Running, State::Failed),
];

pub fn allowed(from: State, to: State) -> bool {
    TRANSITIONS.contains(&(from, to))
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Record {
    pub schema: u32,
    /// Caller-chosen: 32 lowercase hex digits. Repeating a request with the
    /// same id returns the same record instead of doing the work twice.
    pub id: String,
    pub operation: String,
    /// The account the caller acted for, recorded for the audit trail.
    pub actor: String,
    pub state: State,
    /// The provider's last progress step, such as `formatting`.
    pub progress: String,
    pub plan: Value,
    pub plan_sha256: String,
    pub result: Value,
    /// A stable error code when `state` is `failed` or `uncertain`.
    pub error: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

/// Errors returned to the caller as stable codes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal(pub &'static str, pub String);

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.0, self.1)
    }
}

fn refuse(code: &'static str, detail: impl Into<String>) -> Refusal {
    Refusal(code, detail.into())
}

pub fn valid_id(id: &str) -> bool {
    id.len() == 32
        && id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// SHA-256 of the plan's canonical JSON (keys sorted, no whitespace).
pub fn plan_digest(plan: &Value) -> String {
    let canonical = serde_json::to_vec(&canonicalize(plan)).expect("JSON values serialize");
    Sha256::digest(&canonical)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn canonicalize(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let sorted: BTreeMap<_, _> = map
                .iter()
                .map(|(k, v)| (k.clone(), canonicalize(v)))
                .collect();
            Value::Object(sorted.into_iter().collect())
        }
        Value::Array(items) => Value::Array(items.iter().map(canonicalize).collect()),
        other => other.clone(),
    }
}

impl Record {
    /// These take their turn themselves and give it back before they copy.
    pub(crate) fn replaces_disk(&self) -> bool {
        matches!(
            self.operation.as_str(),
            "smart-pool-disk-replace" | "smart-pool-disk-rejoin"
        )
    }

    pub(crate) fn waiting_for_replacement(&self) -> bool {
        self.replaces_disk()
            && self.state == State::Running
            && self.progress == "waiting-for-replacement"
    }

    pub(crate) fn is_scheduled_update(&self) -> bool {
        self.operation == "system-update" && self.actor == "automatic updates"
    }

    /// Pool checks take hours and only read, so the pools and everything else
    /// stay in use meanwhile.
    pub(crate) fn is_check(&self) -> bool {
        matches!(
            self.operation.as_str(),
            "smart-pool-scrub" | "smart-parity-set-scrub"
        )
    }

    /// A snapshot is taken in an instant and leaves the data as it is, so an
    /// app backup that runs for hours doesn't hold it up.
    pub(crate) fn is_snapshot(&self) -> bool {
        self.operation == "snapshot-create"
    }

    /// New room or a new disk is being prepared for this pool, or a failing
    /// disk leaves it. That can take long too and keeps only this pool busy.
    pub(crate) fn is_preparing_disks(&self) -> bool {
        let pool = self.plan["params"]["pool"].as_str();
        if self.operation == "smart-pool-job-control"
            && self.plan["params"]["action"] == "copy-retired-folder"
        {
            return pool.is_some_and(crate::storage::smart_pools::copying_folder);
        }
        if self.replaces_disk() {
            use crate::storage::smart_pools::{refilling, replacing};
            return pool.is_some_and(|pool| refilling(pool) || replacing(pool));
        }
        matches!(
            self.operation.as_str(),
            "smart-parity-expand"
                | "smart-pool-disk-add"
                | "smart-parity-folder-create"
                | "smart-parity-set-create"
                | "smart-fast-mirror-replace"
                | "smart-pool-job-control"
        ) && pool.is_some_and(crate::storage::smart_pools::preparing_disks)
    }

    /// Can take days, and may start over or keep a folder closed when the
    /// server restarts meanwhile. Automatic updates wait for it for a while.
    pub(crate) fn delays_update(&self) -> bool {
        let copies_folder = self.operation == "smart-pool-job-control"
            && self.plan["params"]["action"] == "copy-retired-folder";
        self.is_check()
            // Nothing takes up the copy of a folder again after a restart.
            || self.is_preparing_disks() && !copies_folder
    }
}

pub struct Store {
    dir: PathBuf,
    records: BTreeMap<String, Record>,
    interrupted: Vec<String>,
}

fn immediate(operation: &str) -> bool {
    matches!(
        operation,
        "smart-pool-create" | "smart-folder-create" | "smart-folder-share" | "smart-folder-delete"
    )
}

impl Store {
    /// Opens the directory, creating it with mode 0700. Records that were
    /// running when the service stopped become `uncertain`.
    pub fn open(dir: &Path, now: i64) -> std::io::Result<Self> {
        std::fs::create_dir_all(dir)?;
        if std::fs::metadata(dir)?.permissions().mode() & 0o7777 != 0o700 {
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
        }
        let mut store = Self {
            dir: dir.to_owned(),
            records: BTreeMap::new(),
            interrupted: Vec::new(),
        };
        for entry in std::fs::read_dir(dir)? {
            let path = entry?.path();
            if path.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            let bytes = std::fs::read(&path)?;
            match serde_json::from_slice::<Record>(&bytes) {
                Ok(record)
                    if valid_id(&record.id)
                        && path.file_stem().and_then(|s| s.to_str()) == Some(&record.id) =>
                {
                    store.records.insert(record.id.clone(), record);
                }
                _ => {
                    tracing::warn!(path = %path.display(), "ignoring an unreadable operation record")
                }
            }
        }
        let interrupted: Vec<String> = store
            .records
            .values()
            .filter(|r| r.state == State::Running)
            .map(|r| r.id.clone())
            .collect();
        for id in interrupted {
            let mut record = store.records[&id].clone();
            debug_assert!(allowed(State::Running, State::Uncertain));
            record.state = State::Uncertain;
            record.error = Some("interrupted".into());
            record.updated_at = now;
            tracing::warn!(
                id,
                operation = record.operation,
                "an operation was interrupted; marked uncertain"
            );
            if let Err(e) = store.write(&record) {
                tracing::warn!(id, %e, "interrupted operation will be saved with the next plan");
                store.records.insert(id.clone(), record);
                store.interrupted.push(id);
            }
        }
        Ok(store)
    }

    pub fn get(&self, id: &str) -> Option<&Record> {
        self.records.get(id)
    }

    pub(crate) fn busy(&self) -> bool {
        self.records
            .values()
            .any(|r| matches!(r.state, State::Running | State::Queued))
    }

    pub(crate) fn smart_activity(&self) -> Option<Value> {
        self.records.values().filter(|r| {
            !r.is_check()
                && !r.waiting_for_replacement()
                && !r.is_preparing_disks()
                && (r.operation.starts_with("smart-pool-")
                    || r.operation.starts_with("smart-folder-")
                    || r.operation.starts_with("smart-parity-")
                    || r.operation == "smart-fast-discard")
        })
            .filter(|r|matches!(r.state,State::Running|State::Queued))
            .min_by_key(|r|(r.state != State::Running,r.updated_at))
            .map(|r|serde_json::json!({"id":r.id,"kind":r.operation,"pool":r.plan["params"]["pool"],"state":r.state,"progress":r.progress}))
    }

    /// Queued operations, oldest first; the service resumes these at start.
    pub fn queued(&self) -> Vec<String> {
        let mut queued: Vec<&Record> = self
            .records
            .values()
            .filter(|r| r.state == State::Queued)
            .collect();
        queued.sort_by_key(|r| r.updated_at);
        queued.into_iter().map(|r| r.id.clone()).collect()
    }

    pub(crate) fn preview(id: &str, operation: &str, actor: &str, plan: Value, now: i64) -> Record {
        Record {
            schema: 1,
            id: id.to_owned(),
            operation: operation.to_owned(),
            actor: actor.to_owned(),
            state: State::Planned,
            progress: "planned".into(),
            plan_sha256: plan_digest(&plan),
            plan,
            result: Value::Null,
            error: None,
            created_at: now,
            updated_at: now,
        }
    }

    pub fn plan(
        &mut self,
        id: &str,
        operation: &str,
        actor: &str,
        plan: Value,
        now: i64,
    ) -> Result<Record, Refusal> {
        if !valid_id(id) {
            return Err(refuse(
                "request-invalid",
                "the request id must be 32 lowercase hex digits",
            ));
        }
        if let Some(existing) = self.records.get(id) {
            if existing.operation != operation || existing.actor != actor {
                return Err(refuse(
                    "request-id-reused",
                    "this request id belongs to another operation",
                ));
            }
            return Ok(existing.clone());
        }
        self.retire(now);
        for id in std::mem::take(&mut self.interrupted) {
            let record = self.records[&id].clone();
            if self.write(&record).is_err() {
                self.interrupted.push(id);
            }
        }
        let record = Self::preview(id, operation, actor, plan, now);
        // A preview has no side effects. A restart before submit requires
        // a fresh review. Queued and Running still persist the full plan
        // and its digest before the worker can touch storage.
        if immediate(operation) {
            self.records.insert(id.to_owned(), record.clone());
        } else {
            self.write(&record)
                .map_err(|e| refuse("storage-failed", e.to_string()))?;
        }
        Ok(record)
    }

    // Called with the same store lock as submit. Persist terminal expiry
    // even if the request never reached Submit, without cancelling a queue.
    pub fn status(&mut self, id: &str, now: i64) -> Result<Record, Refusal> {
        let record = self
            .get(id)
            .cloned()
            .ok_or_else(|| refuse("not-found", "no such operation"))?;
        if record.state == State::Planned
            && now.saturating_sub(record.created_at) > PLAN_LIFETIME_SECONDS
        {
            return self.update(record, now, |r| {
                r.state = State::Cancelled;
                r.error = Some("plan-expired".into());
                r.progress = "expired".into();
            });
        }
        Ok(record)
    }

    /// Claim an idle worker in the same store turn as submission. Only
    /// requests that actually wait in the queue must resume after reboot.
    pub(crate) fn dispatch(&mut self, id: &str, digest: &str, now: i64) -> Result<Record, Refusal> {
        if self.get(id).is_some_and(|r| {
            r.state == State::Planned && r.plan_sha256 == digest && immediate(&r.operation)
        }) && !self.busy()
        {
            let mut record = self.status(id, now)?;
            if record.state == State::Planned {
                // Both transitions are under the same lock. No observer can
                // see Queued, and Running reaches disk before dispatch.
                record.state = State::Queued;
                return self.mark_running(record, now);
            }
        }
        self.submit(id, digest, now)
    }

    /// Queues a planned operation if `digest` matches its plan. Submitting
    /// again returns the current record; an uncertain one is refused.
    pub fn submit(&mut self, id: &str, digest: &str, now: i64) -> Result<Record, Refusal> {
        let record = self.status(id, now)?;
        if record.error.as_deref() == Some("plan-expired") {
            return Err(refuse("plan-expired", "plan again"));
        }
        if record.plan_sha256 != digest {
            return Err(refuse(
                "plan-changed",
                "the digest does not match the reviewed plan",
            ));
        }
        // A running manual check can block the queue before the scheduled
        // update even reaches its admission gate.
        if record.state == State::Planned && record.operation == "system-update" {
            crate::storage::smart_pools::scrub_pace::waiting(None);
        }
        if record.state == State::Planned
            && record.is_scheduled_update()
            // Asked first, so that a night counts whatever else is running.
            && (!crate::update::storage_allows_update(self.records.values().any(|r| {
                matches!(r.state, State::Running | State::Queued) && r.delays_update()
            })) || self.records.values().any(|r| {
                matches!(r.state, State::Running | State::Queued)
                    && !r.waiting_for_replacement()
                    && !r.delays_update()
            }) || self.records.values().any(|other| {
                other.id != record.id
                    && other.operation == "system-update"
                    && other.actor != record.actor
                    && other.state == State::Planned
                    && (0..=PLAN_LIFETIME_SECONDS).contains(&now.saturating_sub(other.created_at))
            }) || crate::update::scheduled_admission().is_err())
        {
            return Err(refuse("server-busy", "wait for running operations"));
        }
        match record.state {
            State::Planned => self.update(record, now, |r| r.state = State::Queued),
            State::Uncertain => Err(refuse(
                "operation-uncertain",
                "this operation was interrupted; check the system and plan again",
            )),
            State::Cancelled => Err(refuse(
                "operation-cancelled",
                "this operation was cancelled",
            )),
            _ => Ok(record),
        }
    }

    pub fn cancel(&mut self, id: &str, now: i64) -> Result<Record, Refusal> {
        let record = self
            .records
            .get(id)
            .ok_or_else(|| refuse("not-found", "no such operation"))?
            .clone();
        match record.state {
            State::Planned | State::Queued => {
                self.update(record, now, |r| r.state = State::Cancelled)
            }
            State::Running => Err(refuse(
                "operation-running",
                "a running operation cannot be cancelled",
            )),
            _ => Ok(record),
        }
    }

    pub(crate) fn defer_scheduled_update(&mut self, id: &str, now: i64) -> Result<Record, Refusal> {
        let mut record = self
            .records
            .get(id)
            .filter(|r| {
                r.is_scheduled_update() && matches!(r.state, State::Queued | State::Running)
            })
            .ok_or_else(|| refuse("transition-refused", "no scheduled update to defer"))?
            .clone();
        // The provider can also defer after download, before changing the system.
        record.state = State::Cancelled;
        record.error = Some("server-busy".into());
        record.updated_at = now;
        self.write(&record)
            .map_err(|e| refuse("storage-failed", e.to_string()))?;
        Ok(record)
    }

    /// Marks a queued operation as running. This is written before the provider changes anything.
    pub fn start(&mut self, id: &str, now: i64) -> Result<Record, Refusal> {
        let record = self
            .records
            .get(id)
            .ok_or_else(|| refuse("not-found", "no such operation"))?
            .clone();
        if record.state != State::Queued {
            return Err(refuse(
                "transition-refused",
                format!("cannot start from {:?}", record.state),
            ));
        }
        // A queued plan can wait out a restart or a long operation ahead of
        // it: past its lifetime it fails unchanged, to be reviewed again.
        if now - record.created_at > PLAN_LIFETIME_SECONDS {
            let running = self.update(record, now, |r| r.state = State::Running)?;
            self.finish(
                &running.id,
                Err(Refusal(
                    "plan-expired",
                    "the review is too old; nothing was changed, review it again".into(),
                )),
                now,
            )?;
            return Err(refuse("plan-expired", "review it again"));
        }
        self.mark_running(record, now)
    }

    fn mark_running(&mut self, record: Record, now: i64) -> Result<Record, Refusal> {
        self.update(record, now, |r| {
            r.state = State::Running;
            r.progress = "starting".into();
        })
    }

    pub fn progress(&mut self, id: &str, step: &str, now: i64) -> Result<Record, Refusal> {
        // Recovery uses the durable Running state and never resumes from a step.
        let mut record = self.running(id)?;
        record.progress = step.to_owned();
        record.updated_at = now;
        self.records.insert(id.to_owned(), record.clone());
        Ok(record)
    }

    pub fn finish(
        &mut self,
        id: &str,
        outcome: Result<Value, Refusal>,
        now: i64,
    ) -> Result<Record, Refusal> {
        let record = self.running(id)?;
        self.update(record, now, |r| match outcome {
            Ok(result) => {
                r.state = State::Completed;
                r.progress = "completed".into();
                r.result = result;
            }
            Err(Refusal(code, detail)) => {
                r.state = State::Failed;
                r.error = Some(code.into());
                r.result = serde_json::json!({ "detail": detail });
            }
        })
    }

    fn running(&self, id: &str) -> Result<Record, Refusal> {
        let record = self
            .records
            .get(id)
            .ok_or_else(|| refuse("not-found", "no such operation"))?;
        if record.state != State::Running {
            return Err(refuse(
                "transition-refused",
                format!("not running: {:?}", record.state),
            ));
        }
        Ok(record.clone())
    }

    fn update(
        &mut self,
        mut record: Record,
        now: i64,
        change: impl FnOnce(&mut Record),
    ) -> Result<Record, Refusal> {
        let before = record.state;
        change(&mut record);
        if !allowed(before, record.state) {
            return Err(refuse(
                "transition-refused",
                format!("{before:?} to {:?}", record.state),
            ));
        }
        record.updated_at = now;
        if let Err(e) = self.write(&record) {
            // The provider already finished. Keep the outcome visible until
            // the receipt can be saved. Restart still uses the on-disk state.
            if before == State::Running && matches!(record.state, State::Completed | State::Failed)
            {
                self.records.insert(record.id.clone(), record);
            }
            return Err(refuse("storage-failed", e.to_string()));
        }
        Ok(record)
    }

    pub(crate) fn retry_receipt(&mut self, record: &Record) -> std::io::Result<()> {
        // A retired receipt must not reappear or replace a reused ID.
        if self.get(&record.id) == Some(record) {
            self.write(record)?;
        }
        Ok(())
    }

    fn path(&self, id: &str) -> PathBuf {
        self.dir.join(format!("{id}.json"))
    }

    /// Writes through a synced temporary file and an atomic rename, then
    /// syncs the directory, so a power cut leaves the old or the new record.
    fn write(&mut self, record: &Record) -> std::io::Result<()> {
        let path = self.path(&record.id);
        let tmp = self.dir.join(format!(".{}.tmp", record.id));
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&tmp)?;
        file.write_all(&serde_json::to_vec_pretty(record).expect("records serialize"))?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&tmp, &path)?;
        std::fs::File::open(&self.dir)?.sync_all()?;
        self.records.insert(record.id.clone(), record.clone());
        Ok(())
    }

    /// Makes room for another record. Plans nobody carried out go first, so
    /// that many of them can't push out what was done.
    fn retire(&mut self, now: i64) {
        let abandoned = |r: &Record| {
            r.state == State::Cancelled
                || r.state == State::Planned
                    && now.saturating_sub(r.created_at) > PLAN_LIFETIME_SECONDS
        };
        let mut finished: Vec<(bool, i64, String)> = self
            .records
            .values()
            .filter(|r| abandoned(r) || r.state.is_finished() && r.state != State::Uncertain)
            .map(|r| (!abandoned(r), r.updated_at, r.id.clone()))
            .collect();
        if self.records.len() < CAPACITY {
            return;
        }
        finished.sort();
        let excess = self.records.len() + 1 - CAPACITY;
        for (_, _, id) in finished.into_iter().take(excess) {
            if std::fs::remove_file(self.path(&id))
                .is_err_and(|e| e.kind() != std::io::ErrorKind::NotFound)
            {
                continue;
            }
            self.records.remove(&id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const ID: &str = "0123456789abcdef0123456789abcdef";

    /// System1's transition table (enzimos-packages `crates/backend/src/operation_record.rs`,
    /// `transition`), copied here so a change on either side shows up as a failing test. Move
    /// both to a shared crate rather than editing one copy.
    const SYSTEM1_TRANSITIONS: &[(&str, &str)] = &[
        ("planned", "queued"),
        ("planned", "cancelled"),
        ("queued", "running"),
        ("queued", "cancelled"),
        ("queued", "uncertain"),
        ("running", "running"),
        ("running", "completed"),
        ("running", "uncertain"),
    ];

    fn name(state: State) -> String {
        serde_json::to_value(state)
            .unwrap()
            .as_str()
            .unwrap()
            .to_owned()
    }

    #[test]
    fn review_and_digest_rules_match_operation_transitions() {
        let ours: Vec<(String, String)> = TRANSITIONS
            .iter()
            .map(|&(a, b)| (name(a), name(b)))
            .collect();
        let theirs: Vec<(String, String)> = SYSTEM1_TRANSITIONS
            .iter()
            .map(|&(a, b)| (a.to_owned(), b.to_owned()))
            .collect();
        for pair in &theirs {
            assert!(
                ours.contains(pair),
                "System1 allows {pair:?} and ServerSystem1 does not"
            );
        }
        let extra: Vec<_> = ours.iter().filter(|p| !theirs.contains(p)).collect();
        assert_eq!(
            extra,
            [&("running".to_owned(), "failed".to_owned())],
            "only the documented addition"
        );
        for terminal in [
            State::Completed,
            State::Failed,
            State::Cancelled,
            State::Uncertain,
        ] {
            assert!(
                TRANSITIONS.iter().all(|&(from, _)| from != terminal),
                "{terminal:?}"
            );
        }
        review_rules_match_system1();
        {
            assert_eq!(
                plan_digest(&json!({"a": 1, "b": [2, {"d": 4, "c": 3}]})),
                plan_digest(&json!({"b": [2, {"c": 3, "d": 4}], "a": 1}))
            );
            assert_ne!(plan_digest(&json!({"a": 1})), plan_digest(&json!({"a": 2})));
        }
    }

    #[test]
    fn failed_receipt_stays_finished_and_can_be_retried() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::open(dir.path(), 0).unwrap();
        let plan = store
            .plan(ID, "smart-folder-share", "anna", json!({}), 1)
            .unwrap();
        store.dispatch(ID, &plan.plan_sha256, 2).unwrap();
        let blocked = dir.path().join(format!(".{ID}.tmp"));
        std::fs::create_dir(&blocked).unwrap();
        assert!(store.finish(ID, Ok(json!({"shared": true})), 3).is_err());
        let done = store.status(ID, 4).unwrap();
        assert_eq!(done.state, State::Completed);
        assert!(store.smart_activity().is_none());
        std::fs::remove_dir(blocked).unwrap();
        store.retry_receipt(&done).unwrap();
        assert_eq!(Store::open(dir.path(), 5).unwrap().get(ID), Some(&done));
    }

    fn review_rules_match_system1() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::open(dir.path(), 0).unwrap();
        let first = store
            .plan(ID, "noop", "anna", json!({"disk": "A"}), 0)
            .unwrap();
        let again = store
            .plan(ID, "noop", "anna", json!({"disk": "B"}), 1)
            .unwrap();
        assert_eq!(again.plan_sha256, first.plan_sha256);
        assert_eq!(
            store
                .submit(ID, &plan_digest(&json!({"disk": "B"})), 2)
                .unwrap_err()
                .0,
            "plan-changed"
        );
        store.submit(ID, &first.plan_sha256, 2).unwrap();
        store.start(ID, 3).unwrap();
        drop(store);
        let mut store = Store::open(dir.path(), 4).unwrap();
        assert_eq!(
            store.submit(ID, &first.plan_sha256, 5).unwrap_err().0,
            "operation-uncertain"
        );
        assert_eq!(store.start(ID, 5).unwrap_err().0, "transition-refused");
    }

    #[test]
    fn only_waiting_folder_changes_resume_after_restart() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::open(dir.path(), 0).unwrap();
        let next = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        for (id, expected) in [(ID, State::Running), (next, State::Queued)] {
            let plan = store
                .plan(id, "smart-folder-share", "anna", json!({}), 1)
                .unwrap();
            assert!(!store.path(id).exists());
            let sent = store.dispatch(id, &plan.plan_sha256, 2).unwrap();
            assert_eq!(sent.state, expected);
            assert_eq!(store.dispatch(id, &plan.plan_sha256, 3).unwrap(), sent);
        }
        drop(store);
        let reopened = Store::open(dir.path(), 4).unwrap();
        assert_eq!(reopened.get(ID).unwrap().state, State::Uncertain);
        assert_eq!(reopened.queued(), [next]);
    }

    #[test]
    fn progress_is_live_but_restart_uses_the_running_record() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::open(dir.path(), 0).unwrap();
        let plan = store.plan(ID, "noop", "anna", json!({}), 1).unwrap();
        store.submit(ID, &plan.plan_sha256, 2).unwrap();
        store.start(ID, 3).unwrap();
        let before = std::fs::read(store.path(ID)).unwrap();
        store.progress(ID, "checking", 4).unwrap();
        assert_eq!(store.status(ID, 4).unwrap().progress, "checking");
        assert_eq!(std::fs::read(store.path(ID)).unwrap(), before);
        drop(store);
        let reopened = Store::open(dir.path(), 5).unwrap();
        assert_eq!(reopened.get(ID).unwrap().state, State::Uncertain);
    }

    #[test]
    fn lifecycle_is_durable_and_idempotent() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::open(dir.path(), 0).unwrap();
        let planned = store.plan(ID, "noop", "anna", json!({"x": 1}), 10).unwrap();
        assert_eq!(
            store.plan(ID, "noop", "anna", json!({"x": 2}), 11).unwrap(),
            planned,
            "a repeated id returns the first plan"
        );
        assert_eq!(
            store
                .plan(ID, "other", "anna", json!({}), 11)
                .unwrap_err()
                .0,
            "request-id-reused"
        );
        assert_eq!(
            store.submit(ID, "0".repeat(64).as_str(), 12).unwrap_err().0,
            "plan-changed"
        );
        let queued = store.submit(ID, &planned.plan_sha256, 12).unwrap();
        assert_eq!(queued.state, State::Queued);
        assert_eq!(
            store.submit(ID, &planned.plan_sha256, 13).unwrap().state,
            State::Queued
        );

        let reopened = Store::open(dir.path(), 20).unwrap();
        assert_eq!(
            reopened.queued(),
            vec![ID.to_owned()],
            "queued work resumes after a restart"
        );
        let mode = std::fs::metadata(dir.path().join(format!("{ID}.json")))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    #[test]
    fn restart_never_replays_uncertain_work_even_after_write_failure() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::open(dir.path(), 0).unwrap();
        let planned = store.plan(ID, "noop", "anna", json!({}), 0).unwrap();
        store.submit(ID, &planned.plan_sha256, 1).unwrap();
        store.start(ID, 2).unwrap();
        drop(store);

        let mut store = Store::open(dir.path(), 100).unwrap();
        let record = store.get(ID).unwrap().clone();
        assert_eq!(
            (record.state, record.error.as_deref()),
            (State::Uncertain, Some("interrupted"))
        );
        assert!(store.queued().is_empty());
        assert_eq!(
            store.submit(ID, &planned.plan_sha256, 101).unwrap_err().0,
            "operation-uncertain"
        );
        assert_eq!(store.cancel(ID, 101).unwrap().state, State::Uncertain);
        interrupted_work_stays_uncertain_until_the_record_can_be_written();
    }

    fn interrupted_work_stays_uncertain_until_the_record_can_be_written() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::open(dir.path(), 0).unwrap();
        let planned = store.plan(ID, "noop", "anna", json!({}), 0).unwrap();
        store.submit(ID, &planned.plan_sha256, 1).unwrap();
        store.start(ID, 2).unwrap();
        let tmp = dir.path().join(format!(".{ID}.tmp"));
        std::fs::create_dir(&tmp).unwrap();
        let mut store = Store::open(dir.path(), 3).unwrap();
        assert_eq!(store.get(ID).unwrap().state, State::Uncertain);
        assert!(!store.busy());
        std::fs::remove_dir(tmp).unwrap();
        store
            .plan("a".repeat(32).as_str(), "noop", "anna", json!({}), 4)
            .unwrap();
        let saved: Record =
            serde_json::from_slice(&std::fs::read(store.path(ID)).unwrap()).unwrap();
        assert_eq!(saved.state, State::Uncertain);
    }

    #[test]
    fn expired_plans_stay_expired_across_queues_and_restarts() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::open(dir.path(), 0).unwrap();
        let planned = store.plan(ID, "noop", "anna", json!({}), 0).unwrap();
        store.submit(ID, &planned.plan_sha256, 10).unwrap();
        let refused = store.start(ID, PLAN_LIFETIME_SECONDS + 1).unwrap_err();
        assert_eq!(refused.0, "plan-expired");
        let record = store.get(ID).unwrap();
        assert_eq!(record.state, State::Failed);
        assert_eq!(record.error.as_deref(), Some("plan-expired"));
        let other = "fedcba9876543210fedcba9876543210";
        let planned = store.plan(other, "noop", "anna", json!({}), 0).unwrap();
        store.submit(other, &planned.plan_sha256, 10).unwrap();
        assert_eq!(
            store.start(other, PLAN_LIFETIME_SECONDS).unwrap().state,
            State::Running
        );
        unsubmitted_expiry_is_terminal_even_after_restart_and_clock_rollback();
    }

    fn unsubmitted_expiry_is_terminal_even_after_restart_and_clock_rollback() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::open(dir.path(), 0).unwrap();
        let plan = store.plan(ID, "noop", "anna", json!({}), 0).unwrap();
        assert_eq!(
            store.status(ID, PLAN_LIFETIME_SECONDS).unwrap().state,
            State::Planned
        );
        assert_eq!(
            store.status(ID, PLAN_LIFETIME_SECONDS + 1).unwrap().state,
            State::Cancelled
        );
        drop(store);
        let mut store = Store::open(dir.path(), 0).unwrap();
        assert_eq!(
            store.submit(ID, &plan.plan_sha256, 0).unwrap_err().0,
            "plan-expired"
        );
    }

    #[test]
    fn cancellation_respects_running_work_and_completed_history() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::open(dir.path(), 0).unwrap();
        let planned = store.plan(ID, "noop", "anna", json!({}), 0).unwrap();
        assert_eq!(
            store
                .submit(ID, &planned.plan_sha256, PLAN_LIFETIME_SECONDS + 1)
                .unwrap_err()
                .0,
            "plan-expired"
        );
        let other = "fedcba9876543210fedcba9876543210";
        let planned = store.plan(other, "noop", "anna", json!({}), 0).unwrap();
        store.submit(other, &planned.plan_sha256, 1).unwrap();
        store.start(other, 2).unwrap();
        assert_eq!(store.cancel(other, 3).unwrap_err().0, "operation-running");
        let done = store
            .finish(other, Err(Refusal("disk-busy", "in use".into())), 4)
            .unwrap();
        assert_eq!(
            (done.state, done.error.as_deref()),
            (State::Failed, Some("disk-busy"))
        );
        {
            let dir = tempfile::tempdir().unwrap();
            let mut store = Store::open(dir.path(), 0).unwrap();
            let plan = store.plan(ID, "noop", "anna", json!({}), 0).unwrap();
            store.submit(ID, &plan.plan_sha256, 0).unwrap();
            store.start(ID, 0).unwrap();
            store.finish(ID, Ok(json!({})), 0).unwrap();
            for n in 0..=CAPACITY {
                let id = format!("{n:032x}");
                store.plan(&id, "noop", "anna", json!({}), 1).unwrap();
                store.cancel(&id, 1).unwrap();
            }
            assert!(store.get(ID).is_some());
        }
    }
}
