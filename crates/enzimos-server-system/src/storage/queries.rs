//! Read-only storage queries.

use enzimos_server_protocol::StorageOverview;
use serde_json::Value;

use super::state::StateFiles;
use super::{import, inventory, pools, shares, snapshots, try_run};
use crate::operation::Refusal;
use crate::query::Query;

/// `storage`: disks, pools, import candidates and shares.
pub struct Storage {
    pub state: StateFiles,
}

impl Query for Storage {
    fn name(&self) -> &'static str {
        "storage"
    }

    fn run(&self, _params: &Value) -> Result<Value, Refusal> {
        let durable = self.state.durable();
        let runtime = self.state.runtime();
        let disks = inventory::gather(&durable)?;
        let scan = try_run("zpool", &["import", "-d", "/dev/disk/by-id"])
            .map(|o| import::parse_zpool_scan(&o))
            .unwrap_or_default();
        let mut listed = pools::list(&durable);
        super::health::annotate(&mut listed, &durable, &disks, super::now());
        let overview = StorageOverview {
            imports: import::candidates(&disks, &durable, &runtime, &scan),
            pools: listed,
            shares: shares::list(&self.state),
            disks,
            backups: durable.backups.clone(),
            cleanups: durable
                .pending_wipes
                .iter()
                .map(|w| enzimos_server_protocol::DiskCleanup {
                    disk: w.disk.clone(),
                    by_id: w.scope.by_id.clone(),
                    pool: w.pool.clone(),
                    reason: w.reason.clone(),
                })
                .collect(),
        };
        serde_json::to_value(overview).map_err(|e| Refusal("internal", e.to_string()))
    }
}

/// `time-zone`: the server's zone and the zones it can use.
pub struct TimeZone;

impl Query for TimeZone {
    fn name(&self) -> &'static str {
        "time-zone"
    }

    fn run(&self, _params: &Value) -> Result<Value, Refusal> {
        Ok(serde_json::json!({
            "timeZone": crate::timezone::name(),
            "timeZones": crate::timezone::available(),
        }))
    }
}

/// `snapshots`: `{dataset}`, newest first.
pub struct Snapshots {
    pub state: StateFiles,
}

impl Query for Snapshots {
    fn name(&self) -> &'static str {
        "snapshots"
    }

    fn run(&self, params: &Value) -> Result<Value, Refusal> {
        let dataset = super::param_str(params, "dataset")?;
        serde_json::to_value(snapshots::list(&self.state, dataset))
            .map_err(|e| Refusal("internal", e.to_string()))
    }
}
