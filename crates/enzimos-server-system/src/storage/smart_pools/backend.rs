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
        if self.kind == "smart-pool-import" {
            return super::adoption::review(s, &self.state, params);
        }
        let id = pool(params)?;
        let h = s.history(id)?;
        if self.kind == "smart-pool-job-control" && params["action"] == "finish-import" {
            require(
                h.origin.is_some() && h.settled() && !h.destroyed && s.pending_job(id)?.is_none(),
                "no adopted decision",
            )?;
            let layout = s.verified_layout(id)?;
            require(
                params["confirm"] == layout.name,
                "type the adopted pool name",
            )?;
            return Ok(json!({"params":params,"layout":layout,"revision":h.tip()}));
        }
        if self.kind == "smart-pool-job-control" && params["action"] == "abandon-provision" {
            require(
                !h.destroyed
                    && h.origin.is_none()
                    && h.tip().is_none()
                    && h.settled()
                    && s.pending_job(id)?.is_none()
                    && !s.journal.exists(&format!("pools/{id}/geometry"))?,
                "only incomplete disk preparation can be abandoned",
            )?;
            let initial: Value = s.journal.single(&format!("pools/{id}/provision"))?;
            require(
                params["confirm"].is_string() && params["confirm"] == initial["request"]["name"],
                "type the pool name",
            )?;
            return Ok(
                json!({"params":params,"initial":initial,"installation":s.installation(),"partialMediaRequiresSeparateErase":true}),
            );
        }
        if self.kind == "smart-pool-job-control" && params["action"] == "discard-provision" {
            let layout = s.discard_candidates(id)?;
            require(
                params["confirm"] == layout.name && params["discard"] == "Erase incomplete pool",
                "confirm permanent erasure of the incomplete pool",
            )?;
            return Ok(
                json!({"params":params,"eraseOnly":layout.members,"installation":s.installation()}),
            );
        }
        if self.kind == "smart-pool-job-control" && params["action"] == "finish-provision" {
            require(
                !s.partial_format(id)?,
                "interrupted format requires discard",
            )?;
            require(
                !h.destroyed && h.tip().is_none() && h.settled() && s.pending_job(id)?.is_none(),
                "not provisionable",
            )?;
            let geometry: super::Layout = s.journal.single(&format!("pools/{id}/geometry"))?;
            geometry.validate_geometry(s.installation())?;
            require(params["confirm"] == geometry.name, "type the pool name")?;
            let initial: Value = s.journal.single(&format!("pools/{id}/provision"))?;
            return Ok(
                json!({"params":params,"geometry":geometry,"initial":initial,"installation":s.installation()}),
            );
        }
        if self.kind == "smart-pool-job-control" {
            let j = s.pending_job(id)?.ok_or_else(|| invalid("no active job"))?;
            if j.recoverable() {
                require(
                    s.check_loss(id).is_ok()
                        && h.head.as_ref().is_some_and(|head| {
                            head.required
                                .iter()
                                .all(|m| Path::new(&m.disk.by_id).exists())
                        }),
                    "review surviving members first",
                )?;
            }
            require(
                params["job"] == j.id
                    && matches!(params["action"].as_str(), Some("resume" | "cancel")),
                "unexpected job control",
            )?;
            return Ok(json!({"params":params,"job":j,"installation":s.installation()}));
        }
        let interrupted = s.pending_job(id)?;
        if let Some(job) = &interrupted {
            require(
                job.recoverable()
                    && (s.check_loss(id).is_err()
                        || job
                            .layout
                            .members
                            .iter()
                            .any(|m| !Path::new(&m.disk.by_id).exists())),
                "resume the active job",
            )?;
        }
        require(
            (interrupted.is_none()
                || (self.kind == "smart-pool-adjudicate"
                    && interrupted.as_ref().is_some_and(|j| {
                        j.recoverable() && (j.base.as_ref() == h.tip() || h.decided_job(j))
                    })))
                && !h.destroyed,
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
            s.check_loss(id)?;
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
        if owner {
            let mounted = super::linux::command("findmnt", &["-rn", "-o", "UUID"])?;
            require(
                !layout
                    .areas
                    .iter()
                    .any(|a| mounted.lines().any(|uuid| uuid.trim() == a.fs_uuid)),
                "take pool offline before adjudication",
            )?;
            for m in head
                .required
                .iter()
                .filter(|m| !selected.contains(&m.records_guid))
            {
                for area in &layout.areas {
                    require(
                        !Path::new(&super::activation::lv_path(id, m, &area.fs_uuid))
                            .try_exists()
                            .map_err(super::unavailable)?,
                        "deactivate excluded legs before adjudication",
                    )?;
                }
            }
        }
        if self.kind.starts_with("smart-folder-")
            || matches!(
                self.kind,
                "smart-pool-scrub"
                    | "smart-pool-grow"
                    | "smart-pool-area-create"
                    | "smart-pool-reassign-owners"
            )
        {
            super::activation::writable(id, &layout)?;
        }
        if self.kind == "smart-pool-reassign-owners" {
            let steps = super::audit::owners(id, &layout, params)?;
            return Ok(
                json!({"params":params,"revision":revision,"layout":layout,"operation":enzimos_server_protocol::SmartOperation::SmartPoolReassignOwners,"steps":steps}),
            );
        }
        if self.kind == "smart-fast-discard" {
            let steps = super::discard::plan(s, id, &layout, params)?;
            return Ok(
                json!({"params":params,"revision":revision,"layout":layout,"operation":enzimos_server_protocol::SmartOperation::SmartFastDiscard,"steps":steps}),
            );
        }
        if self.kind.starts_with("smart-pool-disk-") && self.kind != "smart-pool-disk-add" {
            let (op, steps) = super::topology::plan(&layout, params, self.kind)?;
            super::topology::capacity(id, &layout, &steps)?;
            return Ok(
                json!({"params":params,"revision":revision,"layout":layout,"operation":op,"steps":steps}),
            );
        }
        if self.kind == "smart-pool-schedule-set" {
            require(
                params["days"].as_u64().is_some_and(|n| n <= 365),
                "invalid scrub schedule",
            )?;
            return Ok(json!({"params":params,"revision":revision,"previous":s.schedule(id)?}));
        }
        if matches!(self.kind, "smart-pool-area-create" | "smart-pool-disk-add") {
            let reservation =
                super::provision::reserve(&self.state, id, &layout, params, self.kind)?;
            return Ok(
                json!({"params":params,"revision":revision,"layout":layout,"operation":self.kind,"reservation":reservation}),
            );
        }
        if self.kind == "smart-pool-grow" {
            let steps = super::growth::plan(id, &layout, params)?;
            return Ok(
                json!({"params":params,"revision":revision,"layout":layout,"operation":self.kind,"steps":steps}),
            );
        }
        if self.kind == "smart-folder-preset-set" {
            let transfer = super::conversion::plan(id, &layout, params)?;
            return Ok(
                json!({"params":params,"revision":revision,"layout":layout,"operation":self.kind,"transfer":transfer}),
            );
        }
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
        Ok(
            json!({"params":params,"revision":revision,"layout":layout,"operation":self.kind,"interrupted":interrupted}),
        )
    }

    fn perform(&self, plan: &Value, progress: &ProgressFn) -> Result<Value> {
        let mut s = Store::open(self.mount.clone())?;
        progress("checking-smart-pool");
        if self.kind == "smart-pool-import" {
            require(
                self.review(&s, &plan["params"])? == *plan,
                "adoption plan changed",
            )?;
            return super::adoption::perform(&mut s, plan);
        }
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
            if params["action"] == "discard-provision" {
                s.discard_initial(id)?;
                return Ok(json!({"discarded":id}));
            }
            if params["action"] == "abandon-provision" {
                s.journal.quarantine(id)?;
                return Ok(json!({"abandoned":id,"partialMediaRequiresSeparateErase":true}));
            }
            if params["action"] == "finish-import" {
                let layout = s.verified_layout(id)?;
                super::adoption::adopt_groups(id, &layout)?;
                s.activate(id, false)?;
                return Ok(json!({"pool":id}));
            }
            if params["action"] == "finish-provision" {
                let r = s.finish_provision(id)?;
                s.activate(id, false)?;
                return Ok(json!(r));
            }
            if params["action"] == "cancel" {
                s.cancel_job(
                    id,
                    params["job"].as_str().ok_or_else(|| invalid("no job ID"))?,
                )?;
            } else {
                s.resume_linux(id)?;
            }
            return Ok(json!({"pool":id}));
        }
        if self.kind == "smart-pool-schedule-set" {
            let days = serde_json::from_value(params["days"].clone()).map_err(invalid)?;
            s.set_schedule(id, days, crate::storage::now())?;
            return s.schedule(id);
        }
        let base = serde_json::from_value(plan["revision"].clone()).map_err(invalid)?;
        let layout: super::Layout =
            serde_json::from_value(plan["layout"].clone()).map_err(invalid)?;
        let digest = plan_digest(plan);
        progress(self.kind);
        match self.kind {
            "smart-pool-audit" => {
                return Ok(json!(s.scan(&base, &layout, crate::storage::now())?));
            }
            "smart-pool-adjudicate" => {
                let disks = layout
                    .members
                    .iter()
                    .cloned()
                    .map(RecordDisk::open)
                    .collect::<Result<Vec<_>>>()?;
                let decided = s.commit_layout(
                    id,
                    Some(&base),
                    enzimos_server_protocol::SmartOperation::SmartPoolAdjudicate,
                    &digest,
                    &layout,
                    &disks,
                )?;
                s.follow_decision(id)?;
                return Ok(json!(decided));
            }
            "smart-pool-area-create" | "smart-pool-disk-add" => {
                let (op, step) = super::provision::allocation(self.kind, &plan["reservation"])?;
                let j = s.begin_job(&base, &layout, op, &digest, vec![step])?;
                if let Err(e) = s.run_allocation(&j, Some(&plan["reservation"])) {
                    s.rollback_enrollment(id)?;
                    return Err(e);
                }
                s.activate(id, false)?;
                return Ok(json!({"pool":id}));
            }
            "smart-pool-reassign-owners"
            | "smart-fast-discard"
            | "smart-pool-disk-remove"
            | "smart-pool-disk-replace"
            | "smart-pool-disk-rejoin" => {
                let steps = serde_json::from_value(plan["steps"].clone()).map_err(invalid)?;
                let op = serde_json::from_value(plan["operation"].clone()).map_err(invalid)?;
                s.begin_job(&base, &layout, op, &digest, steps)?;
            }
            "smart-pool-grow" => {
                let steps = serde_json::from_value(plan["steps"].clone()).map_err(invalid)?;
                s.begin_job(
                    &base,
                    &layout,
                    enzimos_server_protocol::SmartOperation::SmartPoolGrow,
                    &digest,
                    steps,
                )?;
            }
            "smart-pool-scrub" => {
                s.schedule_scrub(&base, &layout, &digest)?;
            }
            "smart-pool-destroy" => {
                s.schedule_destroy(&base, &layout, &digest, &layout.name)?;
            }
            "smart-folder-preset-set" => {
                let steps = super::conversion::steps(&plan["transfer"], crate::storage::now())?;
                s.begin_job(
                    &base,
                    &layout,
                    enzimos_server_protocol::SmartOperation::SmartFolderPresetSet,
                    &digest,
                    steps,
                )?;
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
    pub(super) fn check_new_name(&self, name: &str) -> Result<()> {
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

struct Forecast {
    mount: IntentMount,
    kind: &'static str,
}

fn survivors(mut all: BTreeSet<String>, lost: Vec<String>) -> Result<BTreeSet<String>> {
    require(!lost.is_empty(), "select disks to model")?;
    for id in lost {
        require(all.remove(&id), "unknown or duplicate loss")?;
    }
    Ok(all)
}

impl Query for Forecast {
    fn name(&self) -> &'static str {
        self.kind
    }
    fn run(&self, params: &Value) -> Result<Value> {
        use super::{activation, health, placement, provision};
        use enzimos_server_protocol::SmartPreset::{Fast, Safe, SuperSafe};
        let id = pool(params)?;
        let s = Store::review(self.mount.clone())?;
        let layout = s.verified_layout(id)?;
        let revision = s.history(id)?.tip().cloned();
        if self.kind == "smart-pool-recovery-kit" {
            let folders=layout.folders.iter().map(|f|json!({"id":f.id,"area":f.area,"subvolumeId":f.subvolume_id,"subvolumeUuid":f.subvolume_uuid,"snapshots":f.snapshots,"retainedUntil":f.retained_until,"retainedFrom":f.retained_from})).collect::<Vec<_>>();
            return Ok(
                json!({"schema":1,"revision":revision,"members":layout.members,"areas":layout.areas,"folders":folders,"readOnly":true}),
            );
        }
        if self.kind == "smart-pool-space" {
            let disks = layout
                .members
                .iter()
                .map(|m| {
                    Ok(placement::Space {
                        member: m.records_guid.clone(),
                        disk_bytes: m.disk.size_bytes,
                        free_extents: provision::report(id, m)?.1,
                        // verified_layout rejects any outstanding job.
                        reserved_extents: 0,
                    })
                })
                .collect::<Result<Vec<_>>>()?;
            let mut presets = Vec::new();
            for preset in [Safe, SuperSafe, Fast] {
                // LV capacity cannot authorize a filesystem write.
                let estimate = layout
                    .areas
                    .iter()
                    .find(|a| a.preset == preset)
                    .and_then(|a| super::growth::estimate(id, &layout, a).ok());
                let (capacity, witness) = placement::capacity(preset, &disks, estimate)?;
                presets.push(
                    json!({"capacity":capacity,"witness":witness,"writableEstimateKnown":estimate.is_some()}),
                );
            }
            return Ok(json!({"revision":revision,"presets":presets}));
        }
        let scrubbed =
            s.scrub_verified(revision.as_ref().ok_or_else(|| invalid("missing head"))?)?;
        let present = survivors(
            layout
                .members
                .iter()
                .map(|m| m.records_guid.clone())
                .collect(),
            serde_json::from_value(params["lost"].clone()).map_err(invalid)?,
        )?;
        let mut areas = Vec::new();
        for area in &layout.areas {
            let v = activation::probe(id, &layout, area)?;
            let forecast = health::assess(area, &v.tree, &v.devices, &present, scrubbed);
            let folders = layout
                .folders
                .iter()
                .filter(|f| f.area == area.fs_uuid)
                .map(|f| &f.id)
                .collect::<Vec<_>>();
            areas.push(json!({"profileAfterLoss":forecast,"folders":folders}));
        }
        Ok(
            json!({"revision":revision,"areas":areas,"lost":params["lost"],"scrubVerified":scrubbed}),
        )
    }
}

#[test]
fn preview_requires_a_nonempty_subset_without_repeated_disks() {
    let all = BTreeSet::from(["a".into(), "b".into()]);
    for lost in [vec![], vec!["c".into()], vec!["a".into(), "a".into()]] {
        assert!(survivors(all.clone(), lost).is_err());
    }
    assert_eq!(
        survivors(all.clone(), vec!["a".into()]).unwrap(),
        BTreeSet::from(["b".into()])
    );
    assert!(
        survivors(all, vec!["a".into(), "b".into()])
            .unwrap()
            .is_empty()
    );
}

fn inventory(
    s: &Store,
    id: &str,
    layout: &super::Layout,
    revision: &super::Revision,
) -> Result<Value> {
    use super::{activation, health, linux};
    use enzimos_server_protocol::{Salvage, SmartArea, SmartHealth};
    let scrubbed = s.scrub_verified(revision)?;
    let present = layout
        .members
        .iter()
        .map(|m| m.records_guid.clone())
        .collect();
    let mut areas = Vec::new();
    for a in &layout.areas {
        let inspect = || -> Result<SmartArea> {
            let root = activation::path(id, &a.fs_uuid);
            require(linux::mounted(&root, &a.fs_uuid, 5)?, "area offline")?;
            let v = activation::probe(id, layout, a)?;
            let mut state = health::assess(a, &v.tree, &v.devices, &present, scrubbed);
            let opts = linux::command("findmnt", &["-rn", "-o", "OPTIONS", "--mountpoint", &root])?;
            state.writable &= opts.trim().split(',').any(|o| o == "rw");
            Ok(state)
        };
        areas.push(inspect().unwrap_or_else(|_| SmartArea {
            id: a.fs_uuid.clone(),
            preset: a.preset,
            readable: false,
            writable: false,
            redundancy: 0,
            salvage: Salvage::Unknown,
        }));
    }
    let missing = layout
        .areas
        .iter()
        .any(|a| a.legs.iter().any(|leg| !present.contains(leg)));
    let health = if !areas.iter().any(|a| a.readable) {
        SmartHealth::Offline
    } else if missing && areas.iter().any(|a| !a.readable) {
        SmartHealth::PartlyLost
    } else if missing {
        SmartHealth::Degraded
    } else if areas.iter().any(|a| !a.writable) {
        SmartHealth::Frozen
    } else {
        SmartHealth::Ok
    };
    let folders=layout.folders.iter().map(|f|json!({"id":f.id,"name":f.name,"area":f.area,"retainedUntil":f.retained_until,"snapshots":f.snapshots.len()})).collect::<Vec<_>>();
    Ok(
        json!({"name":layout.name,"health":health,"areas":areas,"folders":folders,"scrubVerified":scrubbed}),
    )
}

// Inventory never activates groups or authorizes a decision. Plan and
// Submit both re-read the disks under the mutation lock.
fn decision_inventory(s: &Store, id: &str) -> Result<Value> {
    let h = s.history(id)?;
    let head = h.head.as_ref().ok_or_else(|| invalid("missing head"))?;
    require(!h.destroyed, "destroyed")?;
    let unique = super::activation::check_inventory(&head.required)
        .and_then(|_| super::activation::check_inventory(&head.retired))
        .is_ok();
    let mut verified = Vec::new();
    let mut members = Vec::new();
    for m in &head.required {
        let state = if !unique {
            "ambiguous".into()
        } else if !Path::new(&m.disk.by_id)
            .try_exists()
            .map_err(super::unavailable)?
        {
            "missing".into()
        } else if let Ok(d) = RecordDisk::preview(m.clone())
            && let Ok(info) = super::assembly::inspect(&h, &d)
        {
            if matches!(info.state, MemberState::Current | MemberState::Prepared)
                && info.current.is_some()
            {
                verified.push(d);
            }
            format!("{:?}", info.state).to_ascii_lowercase()
        } else {
            "conflict".into()
        };
        members.push(json!({"expected":m,"state":state}));
    }
    let keep = verified
        .iter()
        .map(|d| &d.member.records_guid)
        .collect::<Vec<_>>();
    let choice=s.resolution(id,&verified).ok().map(|(_,l)|json!({"kind":"smart-pool-adjudicate","pool":id,"keep":keep,"confirm":l.name,"requiresOffline":true}));
    Ok(
        json!({"expected":members,"retired":head.retired,"verified":keep,"review":choice,"revision":head.revision}),
    )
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
                let interrupted = job.as_ref().is_some_and(|j| j.recoverable());
                let mut value = json!({"pool":id,"recordState":state,"schedule":s.schedule(&id)?,"revision":h.tip(),"job":job.map(|j|json!({"id":j.id,"kind":j.operation}))});
                if interrupted {
                    let head = h.head.as_ref().ok_or_else(|| invalid("no active head"))?;
                    if s.check_loss(&id).is_err()
                        || head
                            .required
                            .iter()
                            .any(|m| !Path::new(&m.disk.by_id).exists())
                    {
                        value["decision"] = decision_inventory(&s, &id)?;
                        value["nextAction"] = json!("adjudicate");
                    } else {
                        value["nextAction"] = json!("resume");
                    }
                }
                if state == "needsReplay"
                    && !h.preparing()
                    && let Ok(decision) = decision_inventory(&s, &id)
                {
                    value["decision"] = decision;
                }
                if state == "uncommitted" && h.origin.is_none() {
                    let plan: Value = s.journal.single(&format!("pools/{id}/provision"))?;
                    value["provision"] = json!({"confirm":plan["request"]["name"],"action": if s.partial_format(&id)? {"discard-provision"} else if s.journal.exists(&format!("pools/{id}/geometry"))? {"finish-provision"} else {"abandon-provision"}});
                }
                if state == "enrolled" {
                    let layout = s.verified_layout(&id)?;
                    let revision = h.tip().ok_or_else(|| invalid("missing head"))?;
                    value["inventory"] = inventory(&s, &id, &layout, revision)?;
                    value["audit"] = json!(s.recent_scan(revision, crate::storage::now()));
                }
                Ok(value)
            })();
            pools.push(entry.unwrap_or_else(|_| {
                let mut status = json!({"pool":id,"recordState":"needsDecision"});
                if let Ok(decision) = decision_inventory(&s, &id) {
                    status["decision"] = decision;
                }
                status
            }));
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
        "smart-folder-preset-set",
        "smart-folder-accept-conversion",
        "smart-folder-restore-retained",
        "smart-folder-share",
        "smart-folder-create",
        "smart-folder-snapshot",
        "smart-folder-delete",
        "smart-folder-restore-deleted",
        "smart-folder-purge-deleted",
        "smart-pool-schedule-set",
        "smart-pool-area-create",
        "smart-pool-disk-add",
        "smart-fast-discard",
        "smart-pool-audit",
        "smart-pool-reassign-owners",
        "smart-pool-disk-remove",
        "smart-pool-disk-replace",
        "smart-pool-disk-rejoin",
        "smart-pool-grow",
        "smart-pool-import",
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
    let mut queries = queries.with(Status(mount.clone()));
    for kind in [
        "smart-pool-space",
        "smart-pool-failure-preview",
        "smart-pool-recovery-kit",
    ] {
        queries = queries.with(Forecast {
            mount: mount.clone(),
            kind,
        });
    }
    (registry, queries)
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
