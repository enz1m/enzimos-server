//! Smart pools have a separate status contract from Classic pools. The
//! operation names here do not register handlers or enable mutations.
use serde::{Deserialize, Serialize};
use ts_rs::TS;

api_type! {
#[derive(Copy, Ord, PartialOrd)]
pub enum SmartPreset { Safe, SuperSafe, Fast }
}

api_type! {
pub enum SmartHealth { Ok, Degraded, Frozen, Offline, PartlyLost, Quarantined, NeedsDecision }
}

api_type! {
pub enum PoolDiskState {
    Current, Missing, Stale, Retired, Duplicate, Failing, Slow, Rebuilding,
    AwaitingDecision, Foreign,
}
}

api_type! {
pub enum Salvage { Known, Unknown }
}

api_type! {
pub enum SmartFolderState { Ready, Offline, Converting, Frozen, Lost, Deleted, Retained }
}

api_type! {
/// Only the local account and installation identifiers confer authority.
/// A new grant must be issued after a revocation.
#[serde(deny_unknown_fields)]
pub struct SmartGrant {
    pub account_uid: String,
    pub installation_id: String,
    pub name_at_grant: String,
    // Absent in legacy read-only decisions. Only an explicit true grants edit access.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub edit: Option<bool>,
    #[ts(type = "number")]
    pub epoch: u64,
}
}

api_type! {
pub struct SmartPoolDisk {
    pub disk_id: String,
    pub by_id: String,
    pub state: PoolDiskState,
    #[ts(type = "number")]
    pub size_bytes: u64,
    #[ts(type = "number")]
    pub allocated_bytes: u64,
    #[ts(type = "number")]
    pub reserved_bytes: u64,
}
}

api_type! {
/// Redundancy counts failures tolerated by the least protected live chunk.
pub struct SmartArea {
    pub id: String,
    pub preset: SmartPreset,
    pub readable: bool,
    pub writable: bool,
    pub redundancy: u8,
    pub salvage: Salvage,
}
}

api_type! {
pub struct SmartFolder {
    pub id: String,
    pub name: String,
    pub home: String,
    pub preset: SmartPreset,
    pub state: SmartFolderState,
    pub shared: bool,
    #[ts(type = "number | null")]
    pub visible_bytes: Option<u64>,
    #[ts(type = "number")]
    pub charged_bytes: u64,
    #[ts(type = "number")]
    pub headroom_bytes: u64,
    #[ts(type = "number")]
    pub unchecked_files: u64,
    #[ts(type = "number | null")]
    pub retained_until: Option<i64>,
    pub grants: Vec<SmartGrant>,
}
}

api_type! {
pub struct PresetCapacity {
    pub preset: SmartPreset,
    #[ts(type = "number")]
    pub raw_bytes: u64,
    #[ts(type = "number")]
    pub allocatable_bytes: u64,
    #[ts(type = "number")]
    pub reserved_bytes: u64,
    #[ts(type = "number")]
    pub largest_home_bytes: u64,
    #[ts(type = "number")]
    pub aggregate_free_bytes: u64,
    pub blocked_by: Option<String>,
}
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../web/src/lib/api/generated/")]
#[serde(rename_all = "kebab-case")]
pub enum SmartOperation {
    SmartPoolCreate,
    SmartPoolDiskAdd,
    SmartPoolDiskReplace,
    SmartPoolDiskRemove,
    SmartPoolDiskRejoin,
    SmartPoolAdjudicate,
    SmartPoolScrub,
    SmartPoolAudit,
    SmartPoolGrow,
    SmartPoolAreaCreate,
    SmartPoolScheduleSet,
    SmartPoolJobControl,
    SmartPoolImport,
    SmartPoolPrincipalMap,
    SmartPoolReassignOwners,
    SmartPoolSalvage,
    SmartPoolDestroy,
    SmartFolderCreate,
    SmartFolderSnapshot,
    SmartFolderDelete,
    SmartFolderPresetSet,
    SmartFolderAcceptConversion,
    SmartFolderRestoreDeleted,
    SmartFolderPurgeDeleted,
    SmartFolderRestoreRetained,
    SmartFastDiscard,
}

api_type! {
pub enum SmartJobState { Queued, Running, Paused, NeedsDecision, Done, Failed, Cancelled }
}

api_type! {
pub enum CancelMode { Drop, RollForwardOnly, None }
}

api_type! {
pub struct SmartJob {
    pub id: String,
    pub kind: SmartOperation,
    pub target: String,
    pub state: SmartJobState,
    pub boundary: String,
    #[ts(type = "number")]
    pub bytes_done: u64,
    #[ts(type = "number")]
    pub bytes_total: u64,
    #[ts(type = "number | null")]
    pub eta_seconds: Option<u64>,
    pub cancel: CancelMode,
}
}

api_type! {
pub struct SmartPool {
    pub id: String,
    pub name: String,
    pub health: SmartHealth,
    #[ts(type = "number")]
    pub generation: u64,
    pub schema_ok: bool,
    pub disks: Vec<SmartPoolDisk>,
    pub areas: Vec<SmartArea>,
    pub folders: Vec<SmartFolder>,
    pub capacity: Vec<PresetCapacity>,
    pub jobs: Vec<SmartJob>,
}
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../web/src/lib/api/generated/")]
#[serde(rename_all = "kebab-case")]
pub enum SmartQuery {
    SmartPoolStatus,
    SmartPoolSpace,
    SmartPoolFailurePreview,
    SmartPoolRecoveryKit,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn wire_names_and_scope() {
        assert_eq!(json!(SmartPreset::SuperSafe), "superSafe");
        assert_eq!(
            json!(SmartOperation::SmartPoolAdjudicate),
            "smart-pool-adjudicate"
        );
        assert_eq!(
            json!(SmartQuery::SmartPoolFailurePreview),
            "smart-pool-failure-preview"
        );
        assert!(serde_json::from_value::<SmartPreset>(json!("spaceSaver")).is_err());
        assert!(serde_json::from_value::<SmartGrant>(json!({"nameAtGrant":"anna"})).is_err());
    }
}
