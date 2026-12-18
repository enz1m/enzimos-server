//! Optional system-service providers. Configuration comes only from the
//! service's argument vector. Pool requests cannot select an intent mount.
use super::{
    IntentMount, MemberState, RecordDisk, Result, Store, invalid, provision::Create, require,
};
use crate::{
    operation::plan_digest,
    provider::{ProgressFn, Provider, Registry, RunFuture},
    query::{Queries, Query},
    storage::state::StateFiles,
};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::path::Path;

pub fn mount(value: &str) -> Result<IntentMount> {
    let (uuid, sub) = value
        .split_once('/')
        .ok_or_else(|| invalid("expected filesystem UUID/subvolume ID"))?;
    let id = sub.parse().map_err(invalid)?;
    require(
        super::records::guid(uuid) && id >= 256,
        "invalid intent mount",
    )?;
    Ok(IntentMount {
        filesystem_uuid: uuid.into(),
        subvolume_id: id,
    })
}

fn pool(params: &Value) -> Result<&str> {
    params["pool"]
        .as_str()
        .filter(|s| crate::operation::valid_id(s))
        .ok_or_else(|| invalid("invalid pool ID"))
}

#[derive(Clone)]
struct Operation {
    kind: &'static str,
    mount: IntentMount,
    state: StateFiles,
}

impl Operation {
    fn review(&self, s: &Store, params: &Value) -> Result<Value> {
        let id = pool(params)?;
        let h = s.history(id)?;
        if self.kind == "smart-pool-job-control" {
            let j = s.pending_job(id)?.ok_or_else(|| invalid("no active job"))?;
            require(
                params["job"] == j.id
                    && matches!(params["action"].as_str(), Some("resume" | "cancel")),
                "unexpected job control",
            )?;
            return Ok(json!({"params":params,"job":j,"installation":s.installation()}));
        }
        require(
            s.pending_job(id)?.is_none() && !h.destroyed,
            "job active or pool destroyed",
        )?;
        let head = h
            .head
            .as_ref()
            .ok_or_else(|| invalid("no local decision"))?;
        super::activation::check_inventory(&head.required)?;
        let owner = self.kind == "smart-pool-adjudicate";
        let mut selected = head
            .required
            .iter()
            .map(|m| m.records_guid.clone())
            .collect::<BTreeSet<_>>();
        if owner {
            let ids: Vec<String> =
                serde_json::from_value(params["keep"].clone()).map_err(invalid)?;
            let chosen = ids.iter().cloned().collect::<BTreeSet<_>>();
            require(
                !ids.is_empty() && ids.len() == chosen.len() && chosen.is_subset(&selected),
                "unknown or duplicate survivor",
            )?;
            selected = chosen;
        } else {
            require(h.settled(), "unfinished record transaction")?;
        }
        let mut disks = Vec::new();
        for m in &head.required {
            if selected.contains(&m.records_guid) {
                let disk = RecordDisk::preview(m.clone())?;
                if !owner {
                    require(
                        super::assembly::inspect(&h, &disk)?.state == MemberState::Current,
                        "unverified member",
                    )?;
                }
                disks.push(disk);
            }
        }
        for m in &head.retired {
            if Path::new(&format!("/dev/disk/by-partuuid/{}", m.records_guid))
                .try_exists()
                .map_err(super::unavailable)?
            {
                let disk = RecordDisk::preview(m.clone())?;
                require(
                    super::assembly::inspect(&h, &disk)?.state == MemberState::Stale,
                    "conflicting retired disk",
                )?;
            }
        }
        let (revision, layout) = s.resolution(id, &disks)?;
        if self.kind == "smart-folder-share" {
            super::readiness::validate(&layout, params)?;
        } else if self.kind.starts_with("smart-folder-") {
            super::folders::validate(self.kind, &layout, params)?;
        }
        if owner || self.kind == "smart-pool-destroy" {
            require(
                params["confirm"] == layout.name,
                "type the pool name to confirm",
            )?;
        }
        Ok(json!({"params":params,"revision":revision,"layout":layout,"operation":self.kind}))
    }

    fn perform(&self, plan: &Value, progress: &ProgressFn) -> Result<Value> {
        let mut s = Store::open(self.mount.clone())?;
        progress("checking-smart-pool");
        if self.kind == "smart-pool-create" {
            require(
                plan["installation"] == s.installation(),
                "installation changed",
            )?;
            s.check_new_name(plan["request"]["name"].as_str().unwrap_or_default())?;
            progress("preparing-disks");
            let revision = s.provision(&self.state, plan)?;
            progress("checking-areas");
            s.activate(&revision.pool, false)?;
            return Ok(json!(revision));
        }
        let params = &plan["params"];
        let id = pool(params)?;
        require(self.review(&s, params)? == *plan, "reviewed plan changed")?;
        if self.kind == "smart-pool-job-control" {
            if params["action"] == "cancel" {
                s.cancel_unstarted(
                    id,
                    params["job"].as_str().ok_or_else(|| invalid("no job ID"))?,
                )?;
            } else {
                s.resume_linux(id)?;
            }
            return Ok(json!({"pool":id}));
        }
        let base = serde_json::from_value(plan["revision"].clone()).map_err(invalid)?;
        let layout: super::Layout =
            serde_json::from_value(plan["layout"].clone()).map_err(invalid)?;
        let digest = plan_digest(plan);
        progress(self.kind);
        match self.kind {
            "smart-pool-adjudicate" => {
                let disks = layout
                    .members
                    .iter()
                    .cloned()
                    .map(RecordDisk::open)
                    .collect::<Result<Vec<_>>>()?;
                return Ok(json!(s.commit(
                    id,
                    Some(&base),
                    enzimos_server_protocol::SmartOperation::SmartPoolAdjudicate,
                    &digest,
                    &layout,
                    &disks
                )?));
            }
            "smart-pool-scrub" => {
                s.schedule_scrub(&base, &layout, &digest)?;
            }
            "smart-pool-destroy" => {
                s.schedule_destroy(&base, &layout, &digest, &layout.name)?;
            }
            "smart-folder-share" => {
                let (folder, accounts) = super::readiness::validate(&layout, params)?;
                let disks = layout
                    .members
                    .iter()
                    .cloned()
                    .map(RecordDisk::open)
                    .collect::<Result<Vec<_>>>()?;
                let (next, r) =
                    s.set_folder_access(&base, layout, &folder, &accounts, &digest, &disks)?;
                drop(disks);
                s.publish(&r, &next, &folder, &accounts)?;
                return Ok(json!({"pool":id,"folder":folder,"readOnly":true}));
            }
            kind if kind.starts_with("smart-folder-") => {
                let (op, steps) =
                    super::folders::steps(kind, &layout, params, crate::storage::now())?;
                s.begin_job(&base, &layout, op, &digest, steps)?;
            }
            _ => return Err(invalid("unsupported Smart operation")),
        }
        s.resume_linux(id)?;
        Ok(json!({"pool":id}))
    }
}

impl Store {
    fn check_new_name(&self, name: &str) -> Result<()> {
        for id in self.enrolled_pools()? {
            let h = self.history(&id)?;
            if h.destroyed && self.pending_job(&id)?.is_none() {
                continue;
            }
            let plan: Value = self.journal.single(&format!("pools/{id}/provision"))?;
            require(plan["request"]["name"] != name, "pool name in use")?;
        }
        Ok(())
    }
}

impl Provider for Operation {
    fn name(&self) -> &'static str {
        self.kind
    }
    fn plan(&self, params: &Value) -> Result<Value> {
        let s = Store::review(self.mount.clone())?;
        if self.kind == "smart-pool-create" {
            let req: Create = serde_json::from_value(params.clone()).map_err(invalid)?;
            s.check_new_name(&req.name)?;
            let mut plan = req.plan(&self.state)?;
            plan["installation"] = json!(s.installation());
            return Ok(plan);
        }
        self.review(&s, params)
    }
    fn run(&self, plan: Value, progress: ProgressFn) -> RunFuture {
        let op = self.clone();
        Box::pin(async move {
            tokio::task::spawn_blocking(move || op.perform(&plan, &progress))
                .await
                .map_err(super::unavailable)?
        })
    }
}

struct Status(IntentMount);
impl Query for Status {
    fn name(&self) -> &'static str {
        "smart-pool-status"
    }
    fn run(&self, _: &Value) -> Result<Value> {
        let s = Store::review(self.0.clone())?;
        let mut pools = Vec::new();
        for id in s.enrolled_pools()? {
            let entry = (|| -> Result<Value> {
                let h = s.history(&id)?;
                let job = s.pending_job(&id)?;
                let state = if h.destroyed {
                    "destroyed"
                } else if job.is_some() {
                    "fenced"
                } else if !h.settled() {
                    "needsReplay"
                } else if h.head.is_none() {
                    "uncommitted"
                } else {
                    "enrolled"
                };
                Ok(
                    json!({"pool":id,"recordState":state,"revision":h.tip(),"job":job.map(|j|json!({"id":j.id,"kind":j.operation}))}),
                )
            })();
            pools.push(entry.unwrap_or_else(|_| json!({"pool":id,"recordState":"needsDecision"})));
        }
        Ok(json!({"pools":pools}))
    }
}

pub fn register(
    mut registry: Registry,
    queries: Queries,
    state: &StateFiles,
    mount: Option<IntentMount>,
) -> (Registry, Queries) {
    let Some(mount) = mount else {
        return (registry, queries);
    };
    for kind in [
        "smart-folder-share",
        "smart-folder-create",
        "smart-folder-delete",
        "smart-folder-restore-deleted",
        "smart-folder-purge-deleted",
        "smart-pool-create",
        "smart-pool-scrub",
        "smart-pool-destroy",
        "smart-pool-job-control",
        "smart-pool-adjudicate",
    ] {
        registry = registry.with(Operation {
            kind,
            mount: mount.clone(),
            state: state.clone(),
        });
    }
    (registry, queries.with(Status(mount)))
}

#[test]
fn providers_only_exist_with_a_trusted_mount() {
    let store = StateFiles::system();
    let (r, q) = register(Registry::default(), Queries::default(), &store, None);
    assert!(r.names().is_empty() && q.names().is_empty());
    assert!(mount("not-a-path/256").is_err());
    let m = mount("10000000-0000-0000-0000-000000000001/256").unwrap();
    let (r, q) = register(r, q, &store, Some(m));
    assert!(r.get("smart-pool-create").is_some() && q.get("smart-pool-status").is_some());
    assert!(r.get("pool-create").is_none());
}
