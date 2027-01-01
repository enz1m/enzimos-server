//! Read-only storage queries.

use enzimos_server_protocol::{OlderState, PoolKind, PoolLayout, SecondCopy, StorageOverview};
use serde_json::{Value, json};

use super::encryption::PENDING_SECRETS;
use super::pool_crypto;
use super::state::{ManagedPool, StateFiles};
use super::{import, inventory, pools, shares, snapshots};
use crate::operation::Refusal;
use crate::query::Query;

/// Only the storage page can remember a negative lookup. A device name
/// can be reused after hotplug, so compare the kernel disk sequence too.
type Devices = Vec<(String, String, u64)>;

#[derive(Default)]
struct Missing {
    devices: Devices,
    pools: std::collections::BTreeSet<String>,
}

impl Missing {
    fn skip(&mut self, devices: &Devices, uuid: &str, absent: bool) -> bool {
        if self.devices != *devices {
            self.devices.clone_from(devices);
            self.pools.clear();
        }
        if !absent || devices.is_empty() {
            self.pools.remove(uuid);
            return false;
        }
        self.pools.contains(uuid)
    }
}

fn stable(id: &str) -> bool {
    ["wwn-", "serial-"]
        .iter()
        .any(|prefix| id.strip_prefix(prefix).is_some_and(|s| !s.is_empty()))
}

fn page_discovery(
    disks: &[enzimos_server_protocol::StorageDisk],
) -> impl FnMut(&ManagedPool) -> Option<String> {
    use enzimos_server_protocol::DiskRole;
    use std::collections::BTreeMap;
    use std::sync::{LazyLock, Mutex};

    static LAST: LazyLock<Mutex<Missing>> = LazyLock::new(Mutex::default);
    let history = || LAST.lock().unwrap_or_else(|e| e.into_inner());
    let devices = disks
        .iter()
        .map(|d| {
            if d.silent
                || d.identity_shared
                || !stable(&d.disk.id)
                || matches!(d.role, DiskRole::Unknown { .. })
            {
                return None;
            }
            let seq = std::fs::read_to_string(format!("/sys/class/block/{}/diskseq", d.disk.name))
                .ok()?;
            Some((
                d.disk.id.clone(),
                d.disk.name.clone(),
                seq.trim().parse().ok()?,
            ))
        })
        .collect::<Option<Devices>>()
        .unwrap_or_default();

    let mut seen = BTreeMap::new();
    move |pool| {
        let uuid = &pool.uuid;
        let absent = || {
            let present = disks.iter().any(|d| {
                pool.disks.contains(&d.disk.id)
                    || matches!(&d.role, DiskRole::Pool { pool: name } if *name == pool.name)
            });
            let missing = |path: String| {
                std::fs::symlink_metadata(path)
                    .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
            };
            !present
                && !uuid.is_empty()
                && !pool.disks.is_empty()
                && pool.disks.iter().all(|id| stable(id))
                && missing(format!("/dev/disk/by-uuid/{uuid}"))
                && missing(format!("/sys/fs/btrfs/{uuid}"))
        };
        seen.entry(uuid.clone())
            .or_insert_with(|| {
                let absent = absent();
                if history().skip(&devices, uuid, absent) {
                    return None;
                }
                // Never hold the history lock over a disk operation.
                let shown = super::mirror::show(pool);
                if absent && shown.is_none() && !devices.is_empty() {
                    let mut last = history();
                    if last.devices == devices {
                        last.pools.insert(uuid.clone());
                    }
                }
                shown
            })
            .clone()
    }
}

#[test]
fn absent_pool_is_checked_again_after_hotplug_or_uncertain_identity() {
    let mut last = Missing::default();
    let mut disks = vec![("serial-A".into(), "sda".into(), 1)];
    assert!(!last.skip(&disks, "pool", true));
    last.pools.insert("pool".into());
    assert!(last.skip(&disks, "pool", true));
    disks[0].2 += 1;
    assert!(!last.skip(&disks, "pool", true));
    last.pools.insert("pool".into());
    assert!(!last.skip(&disks, "pool", false));
    assert!(!last.skip(&disks, "pool", true));
    last.pools.insert("pool".into());
    assert!(!last.skip(&Vec::new(), "pool", true));
}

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
        let disks = inventory::gather_for_page(&durable)?;
        let scan = import::scan(&durable, &disks);
        let mut show = page_discovery(&disks);
        let mut listed = pools::list_with(&durable, &mut show);
        for pool in &mut listed {
            if let Some(reason) = runtime.locked_pools.get(&pool.name)
                && (pool.locked == Some(true) || super::mirror::is_fence(reason))
            {
                pool.lock_reason = Some(reason.clone());
                if super::mirror::is_fence(reason) && pool.health == "online" {
                    pool.health = "degraded".into();
                }
                let held = reason.starts_with(super::zfs_older::OLDER);
                if held {
                    // Its key wouldn't open it.
                    pool.locked = None;
                }
                if held || pool.kind == PoolKind::Zfs && reason == super::mirror::READ_ONLY {
                    pool.older = Some(OlderState {
                        last_change: runtime.last_change.get(&pool.name).copied(),
                        split: runtime.split.get(&pool.name).cloned(),
                    });
                }
            }
            if pool.kind == PoolKind::Zfs && !super::zfs_loaded() {
                pool.locked = None;
                pool.older = None;
                pool.lock_reason = Some(super::ZFS_NOT_LOADED.into());
            }
            // Btrfs keeps a mirror open on the disks that are left.
            if pool.kind == PoolKind::Btrfs
                && pool.layout == PoolLayout::Mirror
                && pool.health == "online"
                && pool
                    .disks
                    .iter()
                    .any(|id| !disks.iter().any(|d| d.disk.id == *id))
            {
                pool.health = "degraded".into();
            }
            if let Some(managed) = durable.pools.iter().find(|p| p.name == pool.name)
                && super::mirror::may_be_older(&durable, managed, |id| {
                    disks.iter().any(|d| d.disk.id == *id)
                })
            {
                let read_only = pool.lock_reason.as_deref() == Some(super::mirror::READ_ONLY);
                pool.older = Some(OlderState {
                    last_change: runtime
                        .last_change
                        .get(&pool.name)
                        .copied()
                        .filter(|_| read_only),
                    split: None,
                });
            }
            pool.second_copy = super::mirror::second_copy(
                &durable,
                &pool.name,
                pool.lock_reason.is_none()
                    && pool
                        .disks
                        .iter()
                        .all(|id| disks.iter().any(|d| d.disk.id == *id)),
            );
            // Also while the disk is disconnected: replacing it gives up what
            // only it has.
            if (pool.health == "degraded" || pool.kind == PoolKind::Btrfs)
                && let Some(managed) = durable.pools.iter().find(|p| p.name == pool.name)
            {
                if super::zfs_return::changed_disk(&durable, managed).is_some() {
                    pool.second_copy = Some(SecondCopy::Changed);
                } else if pool.kind == PoolKind::Zfs {
                    pool.second_copy = super::zfs_return::second_copy(&durable, managed);
                }
            }
            // Not healthy before all of its data has a good second copy again.
            let one_copy = durable.one_copy.contains(&pool.name);
            let unproven = pool
                .disks
                .iter()
                .any(|d| durable.unproven.get(d) == Some(&pool.name));
            if (one_copy || unproven) && pool.health == "online" {
                pool.health = "degraded".into();
            }
            if pool.kind == PoolKind::Btrfs
                && (one_copy
                    || unproven
                    || durable.replacements.values().any(|r| r.pool == pool.name))
            {
                pool.activity = super::mirror::reading(&pool.name)
                    .or_else(|| super::replace::btrfs_progress(&pool.path))
                    .or_else(|| {
                        super::health::replacing(&pool.name)
                            .then(|| "Rebuild in progress".to_owned())
                    });
            }
        }
        super::health::annotate(&mut listed, &durable, &disks, super::now(), show);
        let overview = StorageOverview {
            multichannel: durable.multichannel,
            imports: import::candidates(&disks, &runtime, &scan),
            pools: listed,
            shares: shares::list(&self.state),
            groups: durable.groups.clone(),
            disks,
            backups: durable.backups.clone(),
            not_started: runtime.not_started,
            tpm_ready: super::encryption::tpm_seal_preconditions()
                .is_ok()
                .then_some(true),
        };
        serde_json::to_value(overview).map_err(|e| Refusal("internal", e.to_string()))
    }
}

/// `shares-served`: the shares that can be opened now.
pub struct SharesServed {
    pub state: StateFiles,
}

impl Query for SharesServed {
    fn name(&self) -> &'static str {
        "shares-served"
    }

    fn run(&self, _params: &Value) -> Result<Value, Refusal> {
        serde_json::to_value(shares::served(&self.state)?)
            .map_err(|e| Refusal("internal", e.to_string()))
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

/// Snapshots across managed pools, optionally filtered by dataset, newest first.
pub struct Snapshots {
    pub state: StateFiles,
}

impl Query for Snapshots {
    fn name(&self) -> &'static str {
        "snapshots"
    }

    fn run(&self, params: &Value) -> Result<Value, Refusal> {
        let dataset = match &params["dataset"] {
            Value::Null => None,
            _ => Some(super::param_str(params, "dataset")?),
        };
        serde_json::to_value(snapshots::list(&self.state, dataset))
            .map_err(|e| Refusal("internal", e.to_string()))
    }
}

/// Non-persistent secret preparation for encrypted pool creation.
/// Secrets stay in volatile RAM only and never enter SQLite or operation records.
pub struct EncryptionPrepare;

impl Query for EncryptionPrepare {
    fn name(&self) -> &'static str {
        "encryption-prepare"
    }

    fn run(&self, params: &Value) -> Result<Value, Refusal> {
        super::encryption::check_secret_environment()?;
        let actor = super::param_str(params, "actor")?;
        let session_id = super::param_str(params, "sessionId")?;
        let passphrase = params
            .get("passphrase")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let (prep_id, recovery_key) = PENDING_SECRETS.prepare(actor, session_id, passphrase)?;
        Ok(json!({
            "prepId": prep_id,
            "recoveryKey": recovery_key.as_str(),
        }))
    }
}

/// Confirms the owner recorded the generated recovery key (last 2 groups).
pub struct EncryptionConfirm;

impl Query for EncryptionConfirm {
    fn name(&self) -> &'static str {
        "encryption-confirm"
    }

    fn run(&self, params: &Value) -> Result<Value, Refusal> {
        super::encryption::check_secret_environment()?;
        let prep_id = super::param_str(params, "prepId")?;
        let actor = super::param_str(params, "actor")?;
        let session_id = super::param_str(params, "sessionId")?;
        let last_two = super::param_str(params, "lastTwoGroups")?;
        PENDING_SECRETS.confirm(prep_id, actor, session_id, last_two)?;
        Ok(json!({ "confirmed": true }))
    }
}

/// Purges any unconsumed prepared secrets when an admin session logs out or expires.
pub struct EncryptionPurgeSession;

impl Query for EncryptionPurgeSession {
    fn name(&self) -> &'static str {
        "encryption-purge-session"
    }

    fn run(&self, params: &Value) -> Result<Value, Refusal> {
        if let Some(arr) = params.get("sessionIds").and_then(Value::as_array) {
            let ids: Vec<String> = arr
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect();
            PENDING_SECRETS.purge_sessions(&ids);
        } else {
            let session_id = super::param_str(params, "sessionId")?;
            PENDING_SECRETS.purge_session(session_id);
        }
        Ok(json!({ "ok": true }))
    }
}

/// Non-persistent unlock of a locked encrypted pool via recovery key or passphrase.
pub struct PoolUnlock {
    pub state: StateFiles,
    pub apps: crate::apps::Apps,
}

impl Query for PoolUnlock {
    fn name(&self) -> &'static str {
        "pool-unlock"
    }

    fn run(&self, params: &Value) -> Result<Value, Refusal> {
        let name = super::param_str(params, "name")?;
        let secret = super::param_str(params, "secret")?;
        let durable = self.state.durable_checked()?;
        let pool = durable
            .pools
            .iter()
            .find(|p| p.name == name)
            .ok_or_else(|| Refusal("not-found", format!("pool {name} not found")))?;
        if !pool.encrypted {
            return Err(Refusal(
                "not-encrypted",
                format!("pool {name} is not encrypted"),
            ));
        }
        if params["readOnly"] == true {
            let secret = pool_crypto::key_or_passphrase(secret)?;
            super::mirror::open_read_only(&self.state, pool, Some(&secret))?;
            return Ok(json!({ "unlocked": true, "name": name }));
        }
        match pool.kind {
            PoolKind::Zfs => {
                let _ = pool_crypto::unlock_zfs_pool_secret(&self.state, pool, secret)?;
            }
            PoolKind::Btrfs => {
                unlock_btrfs(&self.state, pool, secret)?;
                if pool.is_adopted_cache() {
                    super::unraid::open_others(&self.state, name, secret);
                }
                crate::config_backup::pool_unlocked(&self.state, &self.apps, name);
                return Ok(json!({ "unlocked": true, "name": name }));
            }
            PoolKind::Array => {
                return Err(Refusal(
                    "not-supported",
                    "encrypted array pools are not supported".into(),
                ));
            }
        }
        let _ = self.state.update_runtime(|r| {
            r.locked_pools.remove(name);
            Ok(())
        });
        shares::sync_runtime_exports(&self.state)?;
        crate::config_backup::pool_unlocked(&self.state, &self.apps, name);
        Ok(json!({ "unlocked": true, "name": name }))
    }
}

/// Opens an encrypted Btrfs pool and what uses it.
pub(super) fn unlock_btrfs(
    state: &StateFiles,
    pool: &super::state::ManagedPool,
    secret: &str,
) -> Result<(), Refusal> {
    let name = &pool.name;
    let key = format!("{name}/unlock");
    if super::health::pool_busy(name) || !super::health::claim(&key) {
        return Err(Refusal("operation-running", format!("{name} is busy")));
    }
    let opened = pool_crypto::unlock_btrfs_pool_secret(state, pool, secret);
    super::health::release(&key);
    opened?;
    let _ = state.update_runtime(|r| {
        r.locked_pools.remove(name);
        Ok(())
    });
    super::mirror::check(state);
    shares::sync_runtime_exports(state)
}

/// Non-persistent TPM2 reseal for an encrypted pool after firmware/PCR change.
pub struct PoolResealTpm {
    pub state: StateFiles,
}

impl Query for PoolResealTpm {
    fn name(&self) -> &'static str {
        "pool-reseal-tpm"
    }

    fn run(&self, params: &Value) -> Result<Value, Refusal> {
        let name = super::param_str(params, "name")?;
        let recovery_key = super::param_str(params, "recoveryKey")?;
        let durable = self.state.durable_checked()?;
        let pool = durable
            .pools
            .iter()
            .find(|p| p.name == name)
            .ok_or_else(|| Refusal("not-found", format!("pool {name} not found")))?;
        if !pool.encrypted {
            return Err(Refusal(
                "not-encrypted",
                format!("pool {name} is not encrypted"),
            ));
        }
        match pool.kind {
            PoolKind::Zfs => pool_crypto::reseal_zfs_tpm(&self.state, pool, recovery_key)?,
            PoolKind::Btrfs => pool_crypto::reseal_btrfs_tpm(&self.state, pool, recovery_key)?,
            PoolKind::Array => {
                return Err(Refusal(
                    "not-supported",
                    "encrypted array pools are not supported".into(),
                ));
            }
        }
        Ok(json!({ "resealed": true, "name": name }))
    }
}

/// Sets a passphrase for an encrypted ZFS pool, with its recovery key.
pub struct PoolSetPassphrase {
    pub state: StateFiles,
}

impl Query for PoolSetPassphrase {
    fn name(&self) -> &'static str {
        "pool-set-passphrase"
    }

    fn run(&self, params: &Value) -> Result<Value, Refusal> {
        let name = super::param_str(params, "name")?;
        let recovery_key = super::param_str(params, "recoveryKey")?;
        let passphrase = super::param_str(params, "passphrase")?;
        let durable = self.state.durable_checked()?;
        let pool = (durable.pools.iter().find(|p| p.name == name))
            .ok_or_else(|| Refusal("not-found", format!("pool {name} not found")))?;
        if !pool.encrypted || pool.kind != PoolKind::Zfs {
            return Err(Refusal(
                "not-encrypted",
                format!("{name} is not an encrypted ZFS pool"),
            ));
        }
        pool_crypto::set_zfs_passphrase(pool, recovery_key, passphrase)?;
        Ok(json!({ "name": name }))
    }
}

/// Checks the recovery key for replacing a disk of an encrypted btrfs mirror,
/// and holds it in memory for that one operation.
pub struct PoolReplaceKey {
    pub state: StateFiles,
}

impl Query for PoolReplaceKey {
    fn name(&self) -> &'static str {
        "pool-replace-key"
    }

    fn run(&self, params: &Value) -> Result<Value, Refusal> {
        let name = super::param_str(params, "name")?;
        let old = super::param_str(params, "old")?;
        let recovery_key = super::param_str(params, "recoveryKey")?;
        let actor = super::param_str(params, "actor")?;
        let session_id = super::param_str(params, "sessionId")?;
        let passphrase = params["passphrase"].as_str().filter(|p| !p.is_empty());
        let durable = self.state.durable_checked()?;
        let pool = durable
            .pools
            .iter()
            .find(|p| p.name == name)
            .ok_or_else(|| Refusal("not-found", format!("pool {name} not found")))?;
        if !pool.encrypted || pool.kind != PoolKind::Btrfs {
            return Err(Refusal(
                "request-invalid",
                format!("{name} needs no key to replace a disk"),
            ));
        }
        let (recovery, passphrase) =
            pool_crypto::check_replace_keys(pool, old, recovery_key, passphrase)?;
        let prep_id = PENDING_SECRETS.hold(actor, session_id, recovery, passphrase)?;
        Ok(json!({ "prepId": prep_id }))
    }
}

/// Checks an encrypted array's passphrase, and holds it in memory for one
/// operation that adds a disk with the same passphrase.
pub struct ArrayKey {
    pub state: StateFiles,
}

impl Query for ArrayKey {
    fn name(&self) -> &'static str {
        "array-key"
    }

    fn run(&self, params: &Value) -> Result<Value, Refusal> {
        let name = super::param_str(params, "name")?;
        let passphrase = super::param_str(params, "passphrase")?;
        let actor = super::param_str(params, "actor")?;
        let session_id = super::param_str(params, "sessionId")?;
        let durable = self.state.durable_checked()?;
        let array = durable
            .pools
            .iter()
            .find(|p| p.name == name)
            .and_then(|p| p.array.as_ref())
            .filter(|a| super::array::encrypted(a))
            .ok_or_else(|| Refusal("request-invalid", format!("{name} is not encrypted")))?;
        super::array::check_passphrase(array, passphrase)?;
        let held = super::encryption::LockedString::from_str_secret(passphrase)?;
        let prep_id = PENDING_SECRETS.hold(actor, session_id, held, None)?;
        Ok(json!({ "prepId": prep_id }))
    }
}

/// Non-persistent two-phase key rotation for an encrypted ZFS pool.
pub struct PoolRotateKey {
    pub state: StateFiles,
}

impl Query for PoolRotateKey {
    fn name(&self) -> &'static str {
        "pool-rotate-key"
    }

    fn run(&self, params: &Value) -> Result<Value, Refusal> {
        let name = super::param_str(params, "name")?;
        let current_recovery = super::param_str(params, "recoveryKey")?;
        let prep_id = params
            .get("prepId")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty());
        let prep_actor = super::param_str(params, "prepActor")?;
        let prep_session = super::param_str(params, "prepSession")?;
        let rotate_wrapping_key = params
            .get("rotateWrappingKey")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let retire_passphrase = params
            .get("retirePassphrase")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let retire_tpm = params
            .get("retireTpm")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let current_passphrase = params
            .get("currentPassphrase")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty());
        #[cfg(feature = "test-failpoints")]
        let failpoint = params.get("failpoint").and_then(Value::as_str);
        #[cfg(not(feature = "test-failpoints"))]
        let failpoint: Option<&str> = None;
        let durable = self.state.durable_checked()?;
        let pool = durable
            .pools
            .iter()
            .find(|p| p.name == name)
            .ok_or_else(|| Refusal("not-found", format!("pool {name} not found")))?;
        if !pool.encrypted {
            return Err(Refusal(
                "not-encrypted",
                format!("pool {name} is not encrypted"),
            ));
        }
        // Require a prepared & confirmed replacement recovery key BEFORE touching storage
        // for any new rotation (prepId may be omitted only to resume a pending ZFS rotation).
        let pending = match prep_id {
            Some(id) => Some(PENDING_SECRETS.consume(id, prep_actor, prep_session)?),
            None => None,
        };
        let key_gen = match pool.kind {
            PoolKind::Zfs => {
                let req = pool_crypto::RotateZfsRequest {
                    current_recovery,
                    new_recovery: pending.as_ref().map(|p| p.recovery_key.as_str()),
                    rotate_wrapping_key,
                    new_passphrase: pending.as_ref().and_then(|p| p.passphrase.as_deref()),
                    retire_passphrase,
                    retire_tpm,
                    failpoint,
                };
                pool_crypto::two_phase_rotate_zfs(&self.state, pool, &req)?
            }
            PoolKind::Btrfs => {
                let pending = pending.ok_or_else(|| {
                    Refusal(
                        "request-invalid",
                        "missing prepId for Btrfs key rotation".into(),
                    )
                })?;
                let req = pool_crypto::RotateBtrfsRequest {
                    current_recovery,
                    new_recovery: pending.recovery_key.as_str(),
                    new_passphrase: pending.passphrase.as_deref(),
                    current_passphrase,
                    retire_passphrase,
                    retire_tpm,
                };
                // A disk that is being replaced meanwhile would get the old key.
                let key = format!("{name}/keys");
                if super::health::pool_busy(name) || !super::health::claim(&key) {
                    return Err(Refusal("operation-running", format!("{name} is busy")));
                }
                // One may just have been replaced.
                let durable = self.state.durable();
                let now = durable.pools.iter().find(|p| p.name == name);
                let rotated =
                    pool_crypto::two_phase_rotate_btrfs(&self.state, now.unwrap_or(pool), &req);
                super::health::release(&key);
                rotated?
            }
            PoolKind::Array => {
                return Err(Refusal(
                    "not-supported",
                    "key rotation is not supported for array pools".into(),
                ));
            }
        };
        Ok(json!({
            "rotated": true,
            "name": name,
            "keyGeneration": key_gen,
        }))
    }
}

/// Isolated raw-send restore of an encrypted replicated snapshot into an
/// independent recovery root using the owner's recovery key.
pub struct ReplicationRestoreEncrypted {
    pub state: StateFiles,
}

impl Query for ReplicationRestoreEncrypted {
    fn name(&self) -> &'static str {
        "replication-restore-encrypted"
    }

    fn run(&self, params: &Value) -> Result<Value, Refusal> {
        let replica_dataset = super::param_str(params, "replicaDataset")?;
        let snapshot = super::param_str(params, "snapshot")?;
        let dest_pool = super::param_str(params, "destPool")?;
        let restore_name = super::param_str(params, "restoreName")?;
        let recovery_key = super::param_str(params, "recoveryKey")?;
        crate::replication::native::restore_encrypted_replica(
            &self.state,
            replica_dataset,
            snapshot,
            dest_pool,
            restore_name,
            recovery_key,
        )
    }
}
