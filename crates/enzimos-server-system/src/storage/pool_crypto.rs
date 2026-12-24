//! Encrypted ZFS native and Btrfs LUKS2 pool lifecycle:
//! - Creation with on-pool ZFS recovery envelope / per-member independent LUKS2 volume keys
//! - Boot-time TPM2 unlock with bounded retries, full unwind, and runtime export fencing
//! - Manual recovery-key / passphrase unlock and TPM2 reseal
//! - Two-phase crash-recoverable key rotation (with optional test failpoints)
//! - Fresh-install portable ZFS recovery using only the recovery key

use std::collections::BTreeSet;
use std::path::Path;
use std::sync::{LazyLock, Mutex};

use enzimos_server_protocol::{PoolKind, PoolLayout};
use serde_json::{Value, json};

use super::encryption::{
    LocalPassphraseSlot, LocalZfsKeyState, LockedKey32, LockedString, PCR_PUBLIC_KEY,
    RecoveryEnvelope, ZFS_ENVELOPE_PROP, ZFS_PENDING_ENVELOPE_PROP, check_secret_environment,
    format_recovery_key, generate_raw_key, load_local_zfs_state, normalize_recovery_key,
    run_with_memfd_key, run_with_raw_key, run_with_secret_bytes, save_local_zfs_state,
    seal_zfs_key_tpm, tpm_seal_preconditions, try_normalize_recovery_key, unseal_zfs_key_tpm,
};
use super::pools::PlannedDisk;
use super::state::{LuksMember, ManagedPool, StateFiles};
use super::{POOL_ROOT, run, try_run};
use crate::operation::Refusal;

/// Serializes key rotation, TPM reseal, and pending-envelope promotion so
/// concurrent requests can never race over ZFS properties or LUKS keyslots.
static ROTATION_LOCK: LazyLock<Mutex<()>> = LazyLock::new(|| Mutex::new(()));

/// Reads a local (non-inherited) ZFS user property on `dataset`.
pub fn read_zfs_envelope_prop(dataset: &str, prop: &str) -> Result<RecoveryEnvelope, Refusal> {
    match read_zfs_envelope_prop_optional(dataset, prop)? {
        Some(env) => Ok(env),
        None => Err(Refusal(
            "envelope-missing",
            format!("{dataset} has no local {prop} property"),
        )),
    }
}

/// Reads an optional local (non-inherited) ZFS user property on `dataset`,
/// distinguishing absence (`source == "-"` / not local) from ZFS command or
/// decode failures (which fail closed).
pub fn read_zfs_envelope_prop_optional(
    dataset: &str,
    prop: &str,
) -> Result<Option<RecoveryEnvelope>, Refusal> {
    let out = run(
        "command-failed",
        "zfs",
        &["get", "-H", "-o", "value,source", prop, dataset],
    )?;
    let line = out.lines().next().unwrap_or("");
    let mut parts = line.split('\t');
    let val = parts.next().unwrap_or("").trim();
    let src = parts.next().unwrap_or("").trim();
    if src != "local" && src != "received" {
        return Ok(None);
    }
    Ok(Some(RecoveryEnvelope::decode_property(val)?))
}

/// Loads host-local ZFS key state, returning `Ok(None)` ONLY when the state
/// file does not exist and failing closed on I/O or JSON corruption.
fn load_local_zfs_state_optional(pool_guid: &str) -> Result<Option<LocalZfsKeyState>, Refusal> {
    match load_local_zfs_state(pool_guid) {
        Ok(s) => Ok(Some(s)),
        Err(r) if r.0 == "envelope-missing" => Ok(None),
        Err(r) => Err(r),
    }
}

/// Finds the encryption root of `dataset` and reads its local recovery envelope,
/// serialized under `ROTATION_LOCK` and refusing if a key rotation is pending so
/// a raw replication transfer can never pin a stale envelope during a switch window.
pub fn read_encryption_root_envelope(dataset: &str) -> Result<(String, RecoveryEnvelope), Refusal> {
    let _guard = ROTATION_LOCK
        .lock()
        .map_err(|_| Refusal("internal", "rotation lock poisoned".into()))?;
    read_encryption_root_envelope_locked(dataset)
}

fn read_encryption_root_envelope_locked(
    dataset: &str,
) -> Result<(String, RecoveryEnvelope), Refusal> {
    let root = run(
        "command-failed",
        "zfs",
        &["get", "-H", "-o", "value", "encryptionroot", dataset],
    )?
    .trim()
    .to_owned();
    if root.is_empty() || root == "-" {
        return Err(Refusal(
            "not-encrypted",
            format!("{dataset} is not encrypted"),
        ));
    }
    if read_zfs_envelope_prop_optional(&root, ZFS_PENDING_ENVELOPE_PROP)?.is_some() {
        return Err(Refusal(
            "rotation-pending",
            format!(
                "key rotation is pending on encryption root {root}; complete rotation before replicating"
            ),
        ));
    }
    let env = read_zfs_envelope_prop(&root, ZFS_ENVELOPE_PROP)?;
    let pool = root.split('/').next().unwrap_or_default();
    if env.source_pool_guid != zfs_pool_guid(pool)?
        || env.encryption_root_guid != zfs_dataset_guid(&root)?
    {
        return Err(Refusal(
            "pool-mismatch",
            "recovery envelope belongs to a different encryption root".into(),
        ));
    }
    Ok((root, env))
}

/// Verifies under `ROTATION_LOCK` that `dataset`'s encryption root has no pending
/// rotation and that its live active envelope still exactly matches `expected_encoded`
/// (binding raw send, resume, and commit permit to the pinned wrapping generation).
pub fn verify_encryption_root_envelope_for_send(
    dataset: &str,
    expected_encoded: &str,
) -> Result<(), Refusal> {
    let _guard = ROTATION_LOCK
        .lock()
        .map_err(|_| Refusal("internal", "rotation lock poisoned".into()))?;
    let (_root, env) = read_encryption_root_envelope_locked(dataset)?;
    let actual = env.encode_property()?;
    if actual != expected_encoded {
        return Err(Refusal(
            "rotation-pending",
            "encryption root recovery envelope changed since transfer was pinned".into(),
        ));
    }
    Ok(())
}

/// Returns true ONLY when the local state's recorded `pending_envelope` matches
/// the exact on-pool `ZFS_PENDING_ENVELOPE_PROP`. Unmatched local phase/flags
/// must be treated as unknown (`None`).
pub fn local_matches_pending(
    local_pending: Option<&RecoveryEnvelope>,
    on_pool_pending: Option<&RecoveryEnvelope>,
) -> bool {
    on_pool_pending.is_some() && local_pending == on_pool_pending
}

fn unwrap_propagating_lock_error(
    env: &RecoveryEnvelope,
    secret: &str,
    pool_guid: &str,
    root_guid: &str,
) -> Result<Option<LockedKey32>, Refusal> {
    match env.unwrap(secret, Some(pool_guid), Some(root_guid)) {
        Ok(k) => Ok(Some(k)),
        Err(r) if r.0 == "memory-lock-failed" => Err(r),
        Err(_) => Ok(None),
    }
}

pub(crate) fn zfs_pool_guid(pool: &str) -> Result<String, Refusal> {
    Ok(run(
        "command-failed",
        "zpool",
        &["get", "-H", "-p", "-o", "value", "guid", pool],
    )?
    .trim()
    .to_owned())
}

fn zfs_dataset_guid(dataset: &str) -> Result<String, Refusal> {
    Ok(run(
        "command-failed",
        "zfs",
        &["get", "-H", "-p", "-o", "value", "guid", dataset],
    )?
    .trim()
    .to_owned())
}

/// Mounts the root dataset and every explicitly allowlisted child dataset of an
/// unlocked encrypted ZFS pool. Unwinds on failure.
pub fn mount_zfs_pool_datasets(pool: &str, children: &[String]) -> Result<(), Refusal> {
    let mut mounted: Vec<String> = Vec::new();
    let mut targets = vec![pool.to_owned()];
    for child in children {
        if child.starts_with(&format!("{pool}/")) {
            targets.push(child.clone());
        }
    }
    // Also discover any child filesystems on the pool that belong to this pool's
    // encryption root (never mounting reserved replica/restore namespaces or
    // independent encryption roots whose keys are not loaded by this pool).
    if let Some(list) = try_run(
        "zfs",
        &[
            "list",
            "-H",
            "-r",
            "-t",
            "filesystem",
            "-o",
            "name,encryptionroot",
            pool,
        ],
    ) {
        for line in list.lines() {
            let mut parts = line.split('\t');
            let ds = parts.next().unwrap_or("").trim();
            let root = parts.next().unwrap_or("").trim();
            if ds.is_empty() || ds == pool {
                continue;
            }
            if super::replication_dataset(ds) {
                continue;
            }
            if root != "-" && root != pool {
                continue;
            }
            if !targets.iter().any(|t| t == ds) {
                targets.push(ds.to_owned());
            }
        }
    }
    for ds in &targets {
        let already = try_run("zfs", &["get", "-H", "-o", "value", "mounted", ds])
            .is_some_and(|v| v.trim() == "yes");
        if already {
            continue;
        }
        let canmount =
            try_run("zfs", &["get", "-H", "-o", "value", "canmount", ds]).unwrap_or_default();
        if canmount.trim() == "off" {
            continue;
        }
        if let Err(e) = run("mount-failed", "zfs", &["mount", ds]) {
            for m in mounted.iter().rev() {
                let _ = try_run("zfs", &["unmount", m]);
            }
            return Err(e);
        }
        mounted.push(ds.clone());
    }
    Ok(())
}

/// Creates a ZFS natively encrypted pool (`aes-256-gcm`, `keyformat=raw`,
/// `keylocation=prompt`, `canmount=noauto`), writes & verifies the on-pool
/// recovery envelope, optionally seals to TPM2, and mounts the pool.
pub fn create_encrypted_zfs(
    name: &str,
    layout: PoolLayout,
    disks: &[PlannedDisk],
    recovery_key: &str,
    passphrase: Option<&str>,
    tpm_auto_unlock: bool,
) -> Result<(String, LocalZfsKeyState), Refusal> {
    check_secret_environment()?;
    if tpm_auto_unlock {
        tpm_seal_preconditions()?;
    }
    let raw_key = generate_raw_key()?;
    let mountpoint = format!("{POOL_ROOT}/{name}");
    let mut args: Vec<String> = [
        "create",
        "-f",
        "-o",
        "ashift=12",
        "-o",
        "autoexpand=on",
        "-o",
        super::pools::ZFS_FEATURES,
        "-O",
        "compression=lz4",
        "-O",
        "atime=off",
        "-O",
        "xattr=sa",
        "-O",
        "acltype=posixacl",
        "-O",
        "dnodesize=auto",
        "-O",
        "encryption=aes-256-gcm",
        "-O",
        "keyformat=raw",
        "-O",
        "keylocation=prompt",
        "-O",
        "canmount=noauto",
        "-m",
        &mountpoint,
        name,
    ]
    .into_iter()
    .map(String::from)
    .collect();
    match layout {
        PoolLayout::Single => {}
        PoolLayout::Mirror => args.push("mirror".into()),
        PoolLayout::Raidz1 => args.push("raidz1".into()),
        PoolLayout::Raidz2 => args.push("raidz2".into()),
        PoolLayout::Independent | PoolLayout::Snapraid => {}
    }
    args.extend(disks.iter().map(|d| d.by_id.clone()));
    let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
    run_with_raw_key("zpool", &arg_refs, &raw_key)?;

    let setup = (|| -> Result<(String, LocalZfsKeyState), Refusal> {
        let pool_guid = zfs_pool_guid(name)?;
        let root_guid = zfs_dataset_guid(name)?;
        let envelope = RecoveryEnvelope::wrap(&raw_key, recovery_key, &pool_guid, &root_guid, 1)?;
        let encoded = envelope.encode_property()?;
        let prop_arg = format!("{ZFS_ENVELOPE_PROP}={encoded}");
        run("command-failed", "zfs", &["set", &prop_arg, name])?;

        // Read back from ZFS and prove decryption before allowing any data writes.
        let readback = read_zfs_envelope_prop(name, ZFS_ENVELOPE_PROP)?;
        let check_key = readback.unwrap(recovery_key, Some(&pool_guid), Some(&root_guid))?;
        if *check_key != *raw_key {
            return Err(Refusal(
                "envelope-corrupt",
                "read-back envelope key mismatch".into(),
            ));
        }

        let tpm_cred_b64 = if tpm_auto_unlock {
            Some(seal_zfs_key_tpm(&pool_guid, &raw_key)?)
        } else {
            None
        };
        let passphrase_slot = match passphrase {
            Some(p) if !p.is_empty() => Some(LocalPassphraseSlot::wrap(
                &raw_key, p, &pool_guid, &root_guid, 1,
            )?),
            _ => None,
        };
        let local = LocalZfsKeyState {
            pool_name: name.to_owned(),
            source_pool_guid: pool_guid.clone(),
            encryption_root_guid: root_guid,
            active_envelope: envelope,
            pending_envelope: None,
            rotation_phase: None,
            pending_rotate_wrapping: None,
            pending_retire_passphrase: None,
            pending_retire_tpm: None,
            tpm_cred_b64,
            passphrase_slot,
        };
        save_local_zfs_state(&local)?;
        mount_zfs_pool_datasets(name, &[])?;
        Ok((pool_guid, local))
    })();

    if let Err(e) = setup {
        let _ = try_run("zpool", &["destroy", "-f", name]);
        return Err(e);
    }
    setup
}

fn import_args<'a>(from: &'a [String], rest: &[&'a str]) -> Vec<&'a str> {
    let from = from.iter().map(String::as_str);
    std::iter::once("import")
        .chain(from)
        .chain(rest.iter().copied())
        .collect()
}

/// Unlocks an encrypted ZFS pool at boot using its TPM2-sealed credential.
pub fn unlock_zfs_pool_tpm(state: &StateFiles, pool: &ManagedPool) -> Result<(), Refusal> {
    check_secret_environment()?;
    if !pool.tpm_auto_unlock {
        return Err(Refusal(
            "manual-unlock-required",
            "TPM automatic unlock is disabled for this pool".into(),
        ));
    }
    // Import by GUID if not yet imported.
    let imported = try_run("zpool", &["list", "-H", "-o", "name"])
        .is_some_and(|l| l.lines().any(|n| n.trim() == pool.name));
    if !imported {
        let target = if pool.pool_guid.is_empty() {
            pool.name.as_str()
        } else {
            pool.pool_guid.as_str()
        };
        super::zfs_older::open_or(state, pool, |from| {
            run(
                "missing-member",
                "zpool",
                &import_args(from, &["-N", target]),
            )
            .map(drop)
        })?;
    }
    let local = load_local_zfs_state(&pool.pool_guid)?;
    let cred = local.tpm_cred_b64.as_deref().ok_or_else(|| {
        Refusal(
            "tpm-refused",
            "no TPM2 credential sealed for this pool".into(),
        )
    })?;
    let raw_key = unseal_zfs_key_tpm(&pool.pool_guid, cred)?;
    let keystatus = try_run(
        "zfs",
        &["get", "-H", "-o", "value", "keystatus", &pool.name],
    )
    .unwrap_or_default();
    if keystatus.trim() != "available" {
        run_with_raw_key("zfs", &["load-key", &pool.name], &raw_key)?;
    }
    if let Err(e) = mount_zfs_pool_datasets(&pool.name, &pool.datasets) {
        let _ = try_run("zfs", &["unload-key", &pool.name]);
        return Err(e);
    }
    Ok(())
}

/// Unlocks an encrypted ZFS pool using a recovery key or local passphrase.
/// Serialized under `ROTATION_LOCK` from first property read through promotion
/// so a concurrent rotation can never race and overwrite a newer generation.
/// If `ZFS_PENDING_ENVELOPE_PROP` unlocks the pool (proving `pending` is the
/// live ZFS wrapping key), delegates promotion to `complete_pending_promotion_locked`
/// ONLY when every retained unlock method can be verified or retired cleanly;
/// otherwise leaves `ZFS_PENDING_ENVELOPE_PROP` intact so `rotate-key` can finish.
pub fn unlock_zfs_pool_secret(
    state: &StateFiles,
    pool: &ManagedPool,
    secret: &str,
) -> Result<LockedKey32, Refusal> {
    check_secret_environment()?;
    let _guard = ROTATION_LOCK
        .lock()
        .map_err(|_| Refusal("internal", "rotation lock poisoned".into()))?;
    let imported = try_run("zpool", &["list", "-H", "-o", "name"])
        .is_some_and(|l| l.lines().any(|n| n.trim() == pool.name));
    if super::mirror::is_read_only(state, pool) {
        return Err(Refusal(
            "pool-read-only",
            format!("{} is open read-only. Close it first", pool.name),
        ));
    }
    if !imported {
        let target = if pool.pool_guid.is_empty() {
            pool.name.as_str()
        } else {
            pool.pool_guid.as_str()
        };
        super::zfs_older::open_or(state, pool, |from| {
            run(
                "missing-member",
                "zpool",
                &import_args(from, &["-N", target]),
            )
            .map(drop)
        })?;
    }
    let pool_guid = zfs_pool_guid(&pool.name)?;
    let root_guid = zfs_dataset_guid(&pool.name)?;

    let was_available = has_zfs_key(&pool.name);
    let (raw_key, promoted_env) = load_zfs_key(pool, secret, &pool_guid, &root_guid)?;
    if let Err(e) = mount_zfs_pool_datasets(&pool.name, &pool.datasets) {
        if !was_available {
            let _ = try_run("zfs", &["unload-key", &pool.name]);
        }
        return Err(e);
    }
    if let Some(pend) = promoted_env
        && let Some(mut local) = load_local_zfs_state_optional(&pool_guid)?
    {
        promote_after_load(
            state, pool, &pool_guid, &root_guid, pend, &raw_key, &mut local,
        )?;
    }
    Ok(raw_key)
}

fn has_zfs_key(pool: &str) -> bool {
    try_run("zfs", &["get", "-H", "-o", "value", "keystatus", pool])
        .is_some_and(|v| v.trim() == "available")
}

/// Loads the key of an imported pool with a recovery key or passphrase.
/// Returns the pending envelope too when that was the one that worked.
fn load_zfs_key(
    pool: &ManagedPool,
    secret: &str,
    pool_guid: &str,
    root_guid: &str,
) -> Result<(LockedKey32, Option<RecoveryEnvelope>), Refusal> {
    // Try recovery key against active & pending on-pool envelopes first.
    let mut candidate_keys: Vec<(LockedKey32, Option<RecoveryEnvelope>)> = Vec::new();
    let mut last_err = Refusal("envelope-missing", "no recovery envelope found".into());
    if try_normalize_recovery_key(secret)?.is_some() {
        for prop in [ZFS_ENVELOPE_PROP, ZFS_PENDING_ENVELOPE_PROP] {
            match read_zfs_envelope_prop_optional(&pool.name, prop) {
                Ok(Some(env)) => match env.unwrap(secret, Some(pool_guid), Some(root_guid)) {
                    Ok(k) => {
                        let promoted = (prop == ZFS_PENDING_ENVELOPE_PROP).then_some(env);
                        candidate_keys.push((k, promoted));
                    }
                    Err(e) if e.0 == "memory-lock-failed" => return Err(e),
                    Err(e) => last_err = e,
                },
                Ok(None) if prop == ZFS_ENVELOPE_PROP => {
                    last_err = Refusal(
                        "envelope-missing",
                        format!("{} has no local {prop} property", pool.name),
                    );
                }
                Ok(None) => {}
                Err(e) => last_err = e,
            }
        }
    } else if let Some(local) = load_local_zfs_state_optional(pool_guid)?
        && let Some(slot) = &local.passphrase_slot
    {
        match slot.unwrap(secret, pool_guid, root_guid) {
            Ok(k) => candidate_keys.push((k, None)),
            Err(e) if e.0 == "memory-lock-failed" => return Err(e),
            Err(e) => last_err = e,
        }
    } else {
        last_err = Refusal(
            "authentication-failed",
            "enter the 8-group recovery key or configured passphrase".into(),
        );
    }

    if candidate_keys.is_empty() {
        return Err(last_err);
    }

    let mut loaded: Option<(LockedKey32, Option<RecoveryEnvelope>)> = None;
    let was_available = has_zfs_key(&pool.name);
    for (k, promoted_env) in candidate_keys {
        if was_available {
            if run_with_raw_key("zfs", &["load-key", "-n", &pool.name], &k).is_ok() {
                loaded = Some((k, None));
                break;
            }
            continue;
        }
        if run_with_raw_key("zfs", &["load-key", &pool.name], &k).is_ok() {
            loaded = Some((k, promoted_env));
            break;
        }
    }
    loaded.ok_or_else(|| {
        Refusal(
            "authentication-failed",
            "unwrapped key was rejected by ZFS".into(),
        )
    })
}

/// Shows the files of an encrypted pool that was imported read-only.
pub fn open_zfs_to_read(pool: &ManagedPool, secret: &str) -> Result<(), Refusal> {
    check_secret_environment()?;
    let _guard = ROTATION_LOCK
        .lock()
        .map_err(|_| Refusal("internal", "rotation lock poisoned".into()))?;
    let pool_guid = zfs_pool_guid(&pool.name)?;
    let root_guid = zfs_dataset_guid(&pool.name)?;
    load_zfs_key(pool, secret, &pool_guid, &root_guid)?;
    mount_zfs_pool_datasets(&pool.name, &pool.datasets)
}

fn promote_after_load(
    state: &StateFiles,
    pool: &ManagedPool,
    pool_guid: &str,
    root_guid: &str,
    pend: RecoveryEnvelope,
    raw_key: &LockedKey32,
    local: &mut LocalZfsKeyState,
) -> Result<(), Refusal> {
    let matched = local_matches_pending(local.pending_envelope.as_ref(), Some(&pend));
    let eff_wrap = effective_pending_rotate_wrapping(
        if matched {
            local.pending_rotate_wrapping
        } else {
            None
        },
        false,
    );
    let eff_retire_pass = matched && local.pending_retire_passphrase.unwrap_or(false);
    let eff_retire_tpm = matched && local.pending_retire_tpm.unwrap_or(false);
    // A successful load can unlock data while a retained method still needs input.
    if validate_retained_unlock_methods(
        eff_wrap,
        pool.tpm_auto_unlock,
        eff_retire_tpm,
        local.passphrase_slot.is_some(),
        eff_retire_pass,
        None,
    )
    .is_err()
    {
        return Ok(());
    }
    complete_pending_promotion_locked(
        state,
        pool,
        pool_guid,
        root_guid,
        pend,
        raw_key,
        local,
        eff_retire_tpm,
        eff_retire_pass,
        None,
    )
}

/// Decision for reconciling an existing pending envelope before accepting a
/// new rotation. Pure helper so every crash-recovery transition is unit-tested.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PendingReconcile {
    /// No pending envelope exists; proceed with normal two-phase rotation.
    None,
    /// Caller supplied the pending envelope's key: finish promoting `pending -> active`
    /// without overwriting `pending` with a fresh generation.
    PromotePending,
    /// Crash occurred strictly before `zfs change-key` (`phase == "staged"`), and
    /// caller supplied the active key: roll back `pending` and proceed cleanly.
    RollbackStaged,
    /// `zfs change-key` may have switched ZFS to `pending` (`switching`, `switched`,
    /// or unknown phase), and caller supplied only the old active key: refuse so we
    /// never overwrite the only working pending generation.
    RefusePendingLive,
}

pub fn plan_pending_reconciliation(
    has_pending: bool,
    caller_unwrapped_pending: bool,
    caller_unwrapped_active: bool,
    rotation_phase: Option<&str>,
) -> PendingReconcile {
    if !has_pending {
        return PendingReconcile::None;
    }
    if caller_unwrapped_pending {
        return PendingReconcile::PromotePending;
    }
    if caller_unwrapped_active && rotation_phase == Some("staged") {
        return PendingReconcile::RollbackStaged;
    }
    PendingReconcile::RefusePendingLive
}

/// Checks upfront that every retained unlock method has its required inputs and
/// preconditions BEFORE mutating ZFS during a wrapping-key rotation.
pub fn validate_retained_unlock_methods(
    rotate_wrapping_key: bool,
    tpm_enabled: bool,
    retire_tpm: bool,
    has_passphrase_slot: bool,
    retire_passphrase: bool,
    new_passphrase: Option<&str>,
) -> Result<(), Refusal> {
    if !rotate_wrapping_key {
        return Ok(());
    }
    if tpm_enabled && !retire_tpm {
        tpm_seal_preconditions()?;
    }
    if has_passphrase_slot && !retire_passphrase && new_passphrase.is_none_or(|p| p.is_empty()) {
        return Err(Refusal(
            "passphrase-required",
            "provide a replacement passphrase or explicitly retire the passphrase slot before rotating the wrapping key"
                .into(),
        ));
    }
    Ok(())
}

/// Parameters for two-phase crash-recoverable ZFS key rotation.
pub struct RotateZfsRequest<'a> {
    pub current_recovery: &'a str,
    /// Replacement recovery key prepared & confirmed via `PENDING_SECRETS`.
    /// May be `None` ONLY when explicitly resuming a pending interrupted rotation.
    pub new_recovery: Option<&'a str>,
    pub rotate_wrapping_key: bool,
    pub new_passphrase: Option<&'a str>,
    pub retire_passphrase: bool,
    pub retire_tpm: bool,
    pub failpoint: Option<&'a str>,
}

/// Computes the effective `rotate_wrapping_key` flag for a resumed pending
/// rotation so a caller passing `rotateWrappingKey = false` can NEVER promote
/// an unswitched wrapping-key envelope without running `zfs change-key`.
pub fn effective_pending_rotate_wrapping(
    persisted_pending_rotate_wrapping: Option<bool>,
    requested_rotate_wrapping: bool,
) -> bool {
    // If local state recorded false (recovery-only), honor false; if true or
    // unknown (None, e.g. crash before local state write), run `zfs change-key`
    // (which is idempotent if pending_raw is already live on ZFS).
    persisted_pending_rotate_wrapping.unwrap_or(true) || requested_rotate_wrapping
}

/// Shared completion routine for promoting a verified pending ZFS envelope to
/// active (caller must hold `ROTATION_LOCK`): refreshes or retires every
/// retained unlock method, promotes `ZFS_ENVELOPE_PROP`, persists local state
/// with directory `fsync`, and requires `ZFS_PENDING_ENVELOPE_PROP` removal to
/// succeed and verify absent.
#[allow(clippy::too_many_arguments)]
fn complete_pending_promotion_locked(
    state: &StateFiles,
    pool: &ManagedPool,
    pool_guid: &str,
    root_guid: &str,
    pending_env: RecoveryEnvelope,
    next_raw: &LockedKey32,
    local: &mut LocalZfsKeyState,
    effective_retire_tpm: bool,
    effective_retire_passphrase: bool,
    new_passphrase: Option<&str>,
) -> Result<(), Refusal> {
    let next_gen = pending_env.key_generation;
    let pending_encoded = pending_env.encode_property()?;

    // Refresh & verify every retained unlock method before reporting completion.
    if pool.tpm_auto_unlock {
        if effective_retire_tpm {
            local.tpm_cred_b64 = None;
            state.update_durable(|d| {
                if let Some(p) = d.pools.iter_mut().find(|p| p.name == pool.name) {
                    p.tpm_auto_unlock = false;
                }
                Ok(())
            })?;
        } else {
            let cred = seal_zfs_key_tpm(pool_guid, next_raw)?;
            let check = unseal_zfs_key_tpm(pool_guid, &cred)?;
            if *check != **next_raw {
                return Err(Refusal(
                    "tpm-failed",
                    "TPM2 reseal verification mismatch after key rotation".into(),
                ));
            }
            local.tpm_cred_b64 = Some(cred);
        }
    }
    if effective_retire_passphrase {
        local.passphrase_slot = None;
    } else if let Some(p) = new_passphrase
        && !p.is_empty()
    {
        let slot = LocalPassphraseSlot::wrap(next_raw, p, pool_guid, root_guid, next_gen)?;
        let check = slot.unwrap(p, pool_guid, root_guid)?;
        if *check != **next_raw {
            return Err(Refusal(
                "envelope-corrupt",
                "passphrase slot verification mismatch after key rotation".into(),
            ));
        }
        local.passphrase_slot = Some(slot);
    }

    let active_arg = format!("{ZFS_ENVELOPE_PROP}={pending_encoded}");
    run("command-failed", "zfs", &["set", &active_arg, &pool.name])?;
    local.active_envelope = pending_env;
    local.pending_envelope = None;
    local.rotation_phase = None;
    local.pending_rotate_wrapping = None;
    local.pending_retire_passphrase = None;
    local.pending_retire_tpm = None;
    save_local_zfs_state(local)?;
    run(
        "command-failed",
        "zfs",
        &["inherit", ZFS_PENDING_ENVELOPE_PROP, &pool.name],
    )?;
    if read_zfs_envelope_prop_optional(&pool.name, ZFS_PENDING_ENVELOPE_PROP)?.is_some() {
        return Err(Refusal(
            "command-failed",
            "pending recovery envelope property remained present after inherit".into(),
        ));
    }
    Ok(())
}

pub fn two_phase_rotate_zfs(
    state: &StateFiles,
    pool: &ManagedPool,
    req: &RotateZfsRequest<'_>,
) -> Result<u64, Refusal> {
    check_secret_environment()?;
    let _guard = ROTATION_LOCK
        .lock()
        .map_err(|_| Refusal("internal", "rotation lock poisoned".into()))?;
    crate::replication::ensure_no_raw_send(&pool.name)?;
    two_phase_rotate_zfs_locked(state, pool, req, true)
}

fn two_phase_rotate_zfs_locked(
    state: &StateFiles,
    pool: &ManagedPool,
    req: &RotateZfsRequest<'_>,
    allow_chain: bool,
) -> Result<u64, Refusal> {
    let pool_guid = zfs_pool_guid(&pool.name)?;
    let root_guid = zfs_dataset_guid(&pool.name)?;

    if let Some(pass) = req.new_passphrase
        && let Some(candidate) = try_normalize_recovery_key(pass)?
        && (candidate.as_str() == normalize_recovery_key(req.current_recovery)?.as_str()
            || req
                .new_recovery
                .map(normalize_recovery_key)
                .transpose()?
                .as_deref()
                == Some(candidate.as_str()))
    {
        return Err(Refusal(
            "request-invalid",
            "replacement passphrase cannot be a recovery key".into(),
        ));
    }
    let active_env = read_zfs_envelope_prop(&pool.name, ZFS_ENVELOPE_PROP)?;
    let existing_pending = read_zfs_envelope_prop_optional(&pool.name, ZFS_PENDING_ENVELOPE_PROP)?;
    let mut local =
        load_local_zfs_state_optional(&pool_guid)?.unwrap_or_else(|| LocalZfsKeyState {
            pool_name: pool.name.clone(),
            source_pool_guid: pool_guid.clone(),
            encryption_root_guid: root_guid.clone(),
            active_envelope: active_env.clone(),
            pending_envelope: existing_pending.clone(),
            rotation_phase: None,
            pending_rotate_wrapping: None,
            pending_retire_passphrase: None,
            pending_retire_tpm: None,
            tpm_cred_b64: None,
            passphrase_slot: None,
        });

    let pending_raw = match existing_pending.as_ref() {
        Some(p) => unwrap_propagating_lock_error(p, req.current_recovery, &pool_guid, &root_guid)?,
        None => None,
    };
    let active_raw =
        unwrap_propagating_lock_error(&active_env, req.current_recovery, &pool_guid, &root_guid)?;

    // Only trust local rotation_phase and intent flags when local pending_envelope
    // matches the exact on-pool pending envelope; otherwise treat as unknown.
    let local_matched =
        local_matches_pending(local.pending_envelope.as_ref(), existing_pending.as_ref());
    let trusted_phase = if local_matched {
        local.rotation_phase.as_deref()
    } else {
        None
    };

    let reconcile = plan_pending_reconciliation(
        existing_pending.is_some(),
        pending_raw.is_some(),
        active_raw.is_some(),
        trusted_phase,
    );

    if reconcile == PendingReconcile::RefusePendingLive {
        return Err(Refusal(
            "rotation-pending",
            "a previous key rotation was interrupted after key switch; supply the replacement recovery key to finish promotion"
                .into(),
        ));
    }

    let (
        pending_env,
        pending_encoded,
        next_raw,
        next_gen,
        effective_rotate_wrapping,
        effective_retire_passphrase,
        effective_retire_tpm,
        skip_change_key,
        chain_new_recovery,
    ) = match reconcile {
        PendingReconcile::RefusePendingLive => unreachable!(),
        PendingReconcile::PromotePending => {
            // Never overwrite the live pending generation: complete its promotion idempotently.
            let pend = existing_pending.ok_or_else(|| {
                Refusal("envelope-missing", "pending envelope disappeared".into())
            })?;
            let raw = pending_raw.ok_or_else(|| {
                Refusal(
                    "authentication-failed",
                    "pending recovery key mismatch".into(),
                )
            })?;
            let eff_wrap = effective_pending_rotate_wrapping(
                if local_matched {
                    local.pending_rotate_wrapping
                } else {
                    None
                },
                req.rotate_wrapping_key,
            );
            let eff_retire_pass = req.retire_passphrase
                || (local_matched && local.pending_retire_passphrase.unwrap_or(false));
            let eff_retire_tpm =
                req.retire_tpm || (local_matched && local.pending_retire_tpm.unwrap_or(false));
            // Validate retained unlock methods for the promoted key upfront!
            validate_retained_unlock_methods(
                eff_wrap,
                pool.tpm_auto_unlock,
                eff_retire_tpm,
                local.passphrase_slot.is_some(),
                eff_retire_pass,
                req.new_passphrase,
            )?;
            let encoded = pend.encode_property()?;
            let key_gen = pend.key_generation;
            let already_switched =
                local_matched && local.rotation_phase.as_deref() == Some("switched");
            (
                pend,
                encoded,
                raw,
                key_gen,
                eff_wrap,
                eff_retire_pass,
                eff_retire_tpm,
                already_switched,
                req.new_recovery,
            )
        }
        PendingReconcile::RollbackStaged | PendingReconcile::None => {
            let new_recovery = req.new_recovery.ok_or_else(|| {
                Refusal(
                    "request-invalid",
                    "missing prepId for key rotation (no pending rotation to resume)".into(),
                )
            })?;
            // Validate retained unlock methods upfront before touching ZFS or local state.
            validate_retained_unlock_methods(
                req.rotate_wrapping_key,
                pool.tpm_auto_unlock,
                req.retire_tpm,
                local.passphrase_slot.is_some(),
                req.retire_passphrase,
                req.new_passphrase,
            )?;
            if reconcile == PendingReconcile::RollbackStaged {
                // Even an exact staged mirror can predate a completed switch.
                let key = active_raw.as_ref().ok_or_else(|| {
                    Refusal("authentication-failed", "active key required".into())
                })?;
                run_with_raw_key("zfs", &["load-key", "-n", &pool.name], key).map_err(|_| {
                    Refusal(
                        "rotation-pending",
                        "cannot prove active key for rollback".into(),
                    )
                })?;
                run(
                    "command-failed",
                    "zfs",
                    &["inherit", ZFS_PENDING_ENVELOPE_PROP, &pool.name],
                )?;
                if read_zfs_envelope_prop_optional(&pool.name, ZFS_PENDING_ENVELOPE_PROP)?.is_some()
                {
                    return Err(Refusal(
                        "command-failed",
                        "pending recovery envelope remained present after staged rollback".into(),
                    ));
                }
                local.pending_envelope = None;
                local.rotation_phase = None;
                local.pending_rotate_wrapping = None;
                local.pending_retire_passphrase = None;
                local.pending_retire_tpm = None;
                save_local_zfs_state(&local)?;
            }
            let current_raw = active_raw.ok_or_else(|| {
                Refusal(
                    "authentication-failed",
                    "recovery key rejected by active envelope".into(),
                )
            })?;
            let next_gen = active_env.key_generation + 1;
            let next_raw = if req.rotate_wrapping_key {
                generate_raw_key()?
            } else {
                current_raw
            };
            // Phase 1: Stage next-generation envelope BEFORE mutating ZFS wrapping key.
            let pending_env =
                RecoveryEnvelope::wrap(&next_raw, new_recovery, &pool_guid, &root_guid, next_gen)?;
            let pending_encoded = pending_env.encode_property()?;
            let prop_arg = format!("{ZFS_PENDING_ENVELOPE_PROP}={pending_encoded}");
            run("command-failed", "zfs", &["set", &prop_arg, &pool.name])?;
            let readback = read_zfs_envelope_prop(&pool.name, ZFS_PENDING_ENVELOPE_PROP)?;
            let verified = readback.unwrap(new_recovery, Some(&pool_guid), Some(&root_guid))?;
            if *verified != *next_raw {
                return Err(Refusal(
                    "envelope-corrupt",
                    "staged pending envelope verification failed".into(),
                ));
            }
            local.pending_envelope = Some(pending_env.clone());
            local.rotation_phase = Some("staged".into());
            local.pending_rotate_wrapping = Some(req.rotate_wrapping_key);
            local.pending_retire_passphrase = Some(req.retire_passphrase);
            local.pending_retire_tpm = Some(req.retire_tpm);
            save_local_zfs_state(&local)?;

            #[cfg(feature = "test-failpoints")]
            if req.failpoint == Some("after-stage") {
                return Err(Refusal(
                    "failpoint",
                    "simulated crash after Phase 1 staging (before key switch)".into(),
                ));
            }
            (
                pending_env,
                pending_encoded,
                next_raw,
                next_gen,
                req.rotate_wrapping_key,
                req.retire_passphrase,
                req.retire_tpm,
                false,
                None,
            )
        }
    };

    // Phase 2: Switch ZFS wrapping key (if needed), refresh & verify retained methods, promote.
    if effective_rotate_wrapping && !skip_change_key {
        local.rotation_phase = Some("switching".into());
        save_local_zfs_state(&local)?;
        run_with_raw_key(
            "zfs",
            &[
                "change-key",
                "-o",
                "keyformat=raw",
                "-o",
                "keylocation=prompt",
                &pool.name,
            ],
            &next_raw,
        )?;
        local.rotation_phase = Some("switched".into());
        save_local_zfs_state(&local)?;
    }

    #[cfg(feature = "test-failpoints")]
    if req.failpoint == Some("after-change-key") {
        return Err(Refusal(
            "failpoint",
            "simulated crash after zfs change-key (pending envelope still valid)".into(),
        ));
    }

    let _ = pending_encoded;
    complete_pending_promotion_locked(
        state,
        pool,
        &pool_guid,
        &root_guid,
        pending_env,
        &next_raw,
        &mut local,
        effective_retire_tpm,
        effective_retire_passphrase,
        req.new_passphrase,
    )?;

    // If the operator supplied a fresh confirmed `prepId` (`C`) while resuming
    // `B`, chain `B -> C` once (bounded depth = 1) so `C` is installed rather
    // than silently discarded.
    if allow_chain && let Some(next_c) = chain_new_recovery {
        let mut updated_pool = pool.clone();
        if effective_retire_tpm {
            updated_pool.tpm_auto_unlock = false;
        }
        let follow_up = RotateZfsRequest {
            current_recovery: req.current_recovery,
            new_recovery: Some(next_c),
            rotate_wrapping_key: req.rotate_wrapping_key,
            new_passphrase: req.new_passphrase,
            retire_passphrase: req.retire_passphrase,
            retire_tpm: req.retire_tpm,
            failpoint: req.failpoint,
        };
        return two_phase_rotate_zfs_locked(state, &updated_pool, &follow_up, false);
    }

    Ok(next_gen)
}

/// Fresh-install portable recovery of an encrypted ZFS pool using ONLY the
/// owner's recovery key (no prior system disk or local key state required).
///
/// Safety invariant: NEVER promotes `ZFS_PENDING_ENVELOPE_PROP -> ZFS_ENVELOPE_PROP`
/// without ZFS proof via `zfs load-key`. If the root is already loaded and the
/// supplied key matches only the pending envelope, refuses with `rotation-pending`
/// and leaves both properties untouched so explicit `rotate-key` can finish safely.
pub fn recover_zfs_pool_with_key_only(
    state: &StateFiles,
    pool_name: &str,
    recovery_key: &str,
) -> Result<Value, Refusal> {
    check_secret_environment()?;
    let _guard = ROTATION_LOCK
        .lock()
        .map_err(|_| Refusal("internal", "rotation lock poisoned".into()))?;
    let durable = state.durable_checked()?;
    // Import without mounting so we can inspect the on-pool envelope safely.
    let imported = try_run("zpool", &["list", "-H", "-o", "name"])
        .is_some_and(|l| l.lines().any(|n| n.trim() == pool_name));
    if !imported {
        let import = |from: &[String]| {
            let args = import_args(from, &["-N", "-f", pool_name]);
            run("import-failed", "zpool", &args).map(drop)
        };
        match durable.pools.iter().find(|p| p.name == pool_name) {
            Some(pool) => super::zfs_older::open_or(state, pool, import)?,
            None => {
                super::silent::hide();
                let silent = super::silent::disks();
                if silent.is_empty() {
                    import(&[])?;
                } else {
                    import(&super::silent::import_from(&silent))?;
                }
            }
        }
    }
    let pool_guid = zfs_pool_guid(pool_name)?;
    let root_guid = zfs_dataset_guid(pool_name)?;
    let tracked_pool = durable
        .pools
        .iter()
        .find(|p| p.name == pool_name || p.pool_guid == pool_guid);
    if tracked_pool.is_some_and(|p| {
        p.name != pool_name || p.kind != PoolKind::Zfs || !p.encrypted || p.pool_guid != pool_guid
    }) {
        return Err(Refusal(
            "pool-mismatch",
            "recovery pool identity differs from managed state".into(),
        ));
    }
    let existing_local = load_local_zfs_state_optional(&pool_guid)?;
    if existing_local
        .as_ref()
        .is_some_and(|l| l.source_pool_guid != pool_guid || l.encryption_root_guid != root_guid)
    {
        return Err(Refusal(
            "pool-mismatch",
            "local recovery state belongs to another root".into(),
        ));
    }
    let mut unwrapped: Option<(RecoveryEnvelope, LockedKey32, bool)> = None;
    let mut last_err = Refusal("envelope-missing", "no recovery envelope on pool".into());
    for prop in [ZFS_ENVELOPE_PROP, ZFS_PENDING_ENVELOPE_PROP] {
        match read_zfs_envelope_prop_optional(pool_name, prop) {
            Ok(Some(env)) => match env.unwrap(recovery_key, Some(&pool_guid), Some(&root_guid)) {
                Ok(raw) => {
                    unwrapped = Some((env, raw, prop == ZFS_PENDING_ENVELOPE_PROP));
                    break;
                }
                Err(e) if e.0 == "memory-lock-failed" => return Err(e),
                Err(e) => last_err = e,
            },
            Ok(None) if prop == ZFS_ENVELOPE_PROP => {
                last_err = Refusal("envelope-missing", "no recovery envelope on pool".into());
            }
            Ok(None) => {}
            Err(e) => last_err = e,
        }
    }
    let (env, raw_key, from_pending) = unwrapped.ok_or(last_err)?;
    let keystatus =
        try_run("zfs", &["get", "-H", "-o", "value", "keystatus", pool_name]).unwrap_or_default();
    let already_loaded = keystatus.trim() == "available";
    if from_pending && already_loaded {
        // Without `zfs load-key`, we cannot prove whether ZFS holds the active or
        // pending wrapping key; leave both properties untouched and defer to rotate-key.
        return Err(Refusal(
            "rotation-pending",
            "pool key is already loaded while a key rotation is pending; complete or resume rotation via rotate-key"
                .into(),
        ));
    }
    if already_loaded {
        run_with_raw_key("zfs", &["load-key", "-n", pool_name], &raw_key)?;
    } else {
        run_with_raw_key("zfs", &["load-key", pool_name], &raw_key)?;
    }
    mount_zfs_pool_datasets(pool_name, &[])?;

    // Adopt into durable state if not already tracked.
    let datasets: Vec<String> = try_run(
        "zfs",
        &[
            "list",
            "-H",
            "-r",
            "-t",
            "filesystem",
            "-o",
            "name",
            pool_name,
        ],
    )
    .unwrap_or_default()
    .lines()
    .map(str::trim)
    .filter(|s| !s.is_empty() && *s != pool_name)
    .map(str::to_owned)
    .collect();
    let adopted = ManagedPool {
        name: pool_name.to_owned(),
        kind: PoolKind::Zfs,
        layout: PoolLayout::Single,
        disks: Vec::new(),
        uuid: String::new(),
        datasets: datasets.clone(),
        array: None,
        encrypted: true,
        tpm_auto_unlock: false,
        pool_guid: pool_guid.clone(),
        luks_members: Vec::new(),
    };
    let pool = tracked_pool.unwrap_or(&adopted);
    let missing = existing_local.is_none();
    let mut local = existing_local.unwrap_or_else(|| LocalZfsKeyState {
        pool_name: pool_name.to_owned(),
        source_pool_guid: pool_guid.clone(),
        encryption_root_guid: root_guid.clone(),
        active_envelope: env.clone(),
        pending_envelope: None,
        rotation_phase: None,
        pending_rotate_wrapping: None,
        pending_retire_passphrase: None,
        pending_retire_tpm: None,
        tpm_cred_b64: None,
        passphrase_slot: None,
    });
    if from_pending {
        promote_after_load(
            state, pool, &pool_guid, &root_guid, env, &raw_key, &mut local,
        )?;
    } else if missing {
        save_local_zfs_state(&local)?;
    }
    if tracked_pool.is_none() {
        state.update_durable(|d| {
            if d.pools
                .iter()
                .any(|p| p.name == pool_name || p.pool_guid == pool_guid)
            {
                return Err(Refusal(
                    "pool-mismatch",
                    "pool registration changed during recovery".into(),
                ));
            }
            d.pools.push(adopted);
            Ok(())
        })?;
    }
    let _ = state.update_runtime(|r| {
        r.locked_pools.remove(pool_name);
        Ok(())
    });
    Ok(json!({
        "pool": pool_name,
        "poolGuid": pool_guid,
        "datasets": datasets,
        "recovered": true,
    }))
}

/// Reseals TPM2 for an unlocked/recoverable encrypted ZFS pool.
/// Refuses while a pending key rotation exists so a stale active key can never
/// be sealed while a pending wrapping key is live.
pub fn reseal_zfs_tpm(
    state: &StateFiles,
    pool: &ManagedPool,
    recovery_key: &str,
) -> Result<(), Refusal> {
    check_secret_environment()?;
    tpm_seal_preconditions()?;
    let _guard = ROTATION_LOCK
        .lock()
        .map_err(|_| Refusal("internal", "rotation lock poisoned".into()))?;
    if read_zfs_envelope_prop_optional(&pool.name, ZFS_PENDING_ENVELOPE_PROP)?.is_some() {
        return Err(Refusal(
            "rotation-pending",
            "a key rotation is pending on this pool; complete rotation before resealing TPM2"
                .into(),
        ));
    }
    let pool_guid = zfs_pool_guid(&pool.name)?;
    let root_guid = zfs_dataset_guid(&pool.name)?;
    let env = read_zfs_envelope_prop(&pool.name, ZFS_ENVELOPE_PROP)?;
    let raw_key = env.unwrap(recovery_key, Some(&pool_guid), Some(&root_guid))?;
    let cred = seal_zfs_key_tpm(&pool_guid, &raw_key)?;
    // Non-destructive reseal: prove the new TPM2 blob unseals to the exact raw key
    // BEFORE overwriting the previously stored credential.
    let verified = unseal_zfs_key_tpm(&pool_guid, &cred)?;
    if *verified != *raw_key {
        return Err(Refusal(
            "tpm-failed",
            "new TPM2 credential failed unseal verification".into(),
        ));
    }
    let mut local =
        load_local_zfs_state_optional(&pool_guid)?.unwrap_or_else(|| LocalZfsKeyState {
            pool_name: pool.name.clone(),
            source_pool_guid: pool_guid.clone(),
            encryption_root_guid: root_guid,
            active_envelope: env,
            pending_envelope: None,
            rotation_phase: None,
            pending_rotate_wrapping: None,
            pending_retire_passphrase: None,
            pending_retire_tpm: None,
            tpm_cred_b64: None,
            passphrase_slot: None,
        });
    local.tpm_cred_b64 = Some(cred);
    save_local_zfs_state(&local)?;
    state.update_durable(|d| {
        if let Some(p) = d.pools.iter_mut().find(|p| p.name == pool.name) {
            p.tpm_auto_unlock = true;
        }
        Ok(())
    })
}

/// Arguments to open a disk as `mapper` with the key on standard input only.
/// Without `--disable-external-tokens`, the TPM opens it whatever the key is.
fn with_typed_key<'a>(by_id: &'a str, mapper: &'a str) -> [&'a str; 6] {
    [
        "open",
        "--disable-external-tokens",
        "--key-file",
        "-",
        by_id,
        mapper,
    ]
}

/// Verifies a supplied credential against an existing LUKS2 member before
/// enrolling any new/replacement Btrfs disk.
pub fn luks_verify_existing_member(by_id: &str, secret: &str) -> Result<(), Refusal> {
    run_with_secret_bytes(
        "cryptsetup",
        &with_typed_key(by_id, "--test-passphrase"),
        secret.as_bytes(),
    )
    .map(|_| ())
    .map_err(|_| {
        Refusal(
            "authentication-failed",
            "credential did not match existing encrypted pool member".into(),
        )
    })
}

/// Parses existing `systemd-tpm2` token IDs and keyslot IDs from
/// `cryptsetup luksDump --dump-json-metadata`. Fails closed on invalid JSON.
pub fn parse_tpm2_tokens_and_slots(
    metadata_json: &str,
) -> Result<(BTreeSet<String>, Vec<String>), Refusal> {
    let v = serde_json::from_str::<Value>(metadata_json)
        .map_err(|_| Refusal("command-failed", "invalid LUKS2 JSON metadata".into()))?;
    let mut token_ids = BTreeSet::new();
    let mut slots = Vec::new();
    if let Some(tokens) = v.get("tokens").and_then(Value::as_object) {
        for (id, tok) in tokens {
            if tok.get("type").and_then(Value::as_str) == Some("systemd-tpm2") {
                token_ids.insert(id.clone());
                if let Some(arr) = tok.get("keyslots").and_then(Value::as_array) {
                    for s in arr.iter().filter_map(Value::as_str) {
                        if !slots.iter().any(|existing| existing == s) {
                            slots.push(s.to_owned());
                        }
                    }
                }
            }
        }
    }
    Ok((token_ids, slots))
}

/// Parses all active keyslot IDs from `cryptsetup luksDump --dump-json-metadata`.
pub fn parse_active_keyslots(metadata_json: &str) -> Result<BTreeSet<String>, Refusal> {
    let v = serde_json::from_str::<Value>(metadata_json)
        .map_err(|_| Refusal("command-failed", "invalid LUKS2 JSON metadata".into()))?;
    let mut out = BTreeSet::new();
    if let Some(ks) = v.get("keyslots").and_then(Value::as_object) {
        for id in ks.keys() {
            out.insert(id.clone());
        }
    }
    Ok(out)
}

/// Parses existing `systemd-tpm2` keyslot IDs from `cryptsetup luksDump --dump-json-metadata`.
pub fn parse_tpm2_keyslots(metadata_json: &str) -> Vec<String> {
    parse_tpm2_tokens_and_slots(metadata_json)
        .map(|(_, slots)| slots)
        .unwrap_or_default()
}

impl LuksMember {
    /// A disk that is about to be encrypted for a pool.
    pub(super) fn new(pool: &str, disk: &PlannedDisk) -> Self {
        let luks_uuid = enzimos_server_vms::names::new_uuid();
        Self {
            id: disk.id.clone(),
            by_id: disk.by_id.clone(),
            mapper: mapper_name(pool, &luks_uuid),
            luks_uuid,
        }
    }
}

/// Formats one Btrfs member disk with an independent 512-bit LUKS2 XTS volume
/// key, enrolls the pool's single 8×8 modhex recovery key (+ optional passphrase
/// and TPM2 token), verifies recovery unlock, wipes the temporary format slot,
/// and opens the mapper. Passes all key material through pipes or anonymous
/// `memfd_create` descriptors (never writing any file under `/run`).
pub(super) fn format_and_open_luks_member(
    disk: &PlannedDisk,
    member: &LuksMember,
    recovery_key: &str,
    passphrase: Option<&str>,
    tpm_auto_unlock: bool,
) -> Result<(), Refusal> {
    let norm_rec = normalize_recovery_key(recovery_key)?;
    let formatted_rec = format_recovery_key(&norm_rec)?;
    let temp_key = generate_raw_key()?;
    // Larger sectors are faster, but must fill the disk exactly.
    let sector_size = if disk.size_bytes.is_multiple_of(4096) {
        "4096"
    } else {
        "512"
    };

    run_with_secret_bytes(
        "cryptsetup",
        &[
            "luksFormat",
            "--type",
            "luks2",
            "--uuid",
            &member.luks_uuid,
            "--sector-size",
            sector_size,
            "--cipher",
            "aes-xts-plain64",
            "--key-size",
            "512",
            "--hash",
            "sha256",
            "--pbkdf",
            "argon2id",
            "--batch-mode",
            "--key-file",
            "-",
            &disk.by_id,
        ],
        &*temp_key,
    )?;
    // Enroll the pool's single 8×8 modhex recovery key via memfd + stdin pipe.
    run_with_memfd_key(
        "cryptsetup",
        &["luksAddKey", "--batch-mode"],
        "--key-file",
        &[&disk.by_id, "-"],
        &*temp_key,
        Some(formatted_rec.as_bytes()),
    )?;
    // Optional passphrase slot.
    if let Some(p) = passphrase
        && !p.is_empty()
    {
        run_with_memfd_key(
            "cryptsetup",
            &["luksAddKey", "--batch-mode"],
            "--key-file",
            &[&disk.by_id, "-"],
            &*temp_key,
            Some(p.as_bytes()),
        )?;
    }
    // Optional TPM2 token bound to PCR 7 + signed PCR 11.
    if tpm_auto_unlock {
        run_with_memfd_key(
            "systemd-cryptenroll",
            &[],
            "--unlock-key-file",
            &[
                "--tpm2-device=auto",
                "--tpm2-pcrs=7",
                &format!("--tpm2-public-key={PCR_PUBLIC_KEY}"),
                "--tpm2-public-key-pcrs=11",
                &disk.by_id,
            ],
            &*temp_key,
            None,
        )?;
    }
    // Verify recovery key unlocks before wiping the temporary format slot 0.
    luks_verify_existing_member(&disk.by_id, &formatted_rec)?;
    run_with_secret_bytes(
        "cryptsetup",
        &[
            "luksKillSlot",
            "--batch-mode",
            "--key-file",
            "-",
            &disk.by_id,
            "0",
        ],
        formatted_rec.as_bytes(),
    )?;
    run_with_secret_bytes(
        "cryptsetup",
        &with_typed_key(&disk.by_id, &member.mapper),
        formatted_rec.as_bytes(),
    )?;
    Ok(())
}

// Keep pre-existing mappings open and unwind only members opened by this attempt.
#[derive(Default)]
pub(super) struct PendingMappings(pub(super) Vec<String>);

impl PendingMappings {
    /// Unlocks a member with `open`, which checks the key if it is open.
    pub(super) fn attach(
        &mut self,
        member: &LuksMember,
        open: &dyn Fn(&LuksMember) -> Result<(), Refusal>,
    ) -> Result<(), Refusal> {
        let was_open = is_open(member);
        if !Path::new(&member.by_id).exists() {
            if was_open {
                return Ok(());
            }
            return Err(Refusal(
                "missing-member",
                format!("member disk {} is not present", member.id),
            ));
        }
        open(member)?;
        if !was_open {
            self.0.push(member.mapper.clone());
        }
        Ok(())
    }
}

impl Drop for PendingMappings {
    fn drop(&mut self) {
        for mapper in self.0.iter().rev() {
            super::mirror::close_mapper(mapper);
        }
    }
}

/// The name under which a pool's disk with this LUKS UUID is opened.
pub fn mapper_name(pool: &str, luks_uuid: &str) -> String {
    let short: String = luks_uuid.chars().filter(|c| *c != '-').take(12).collect();
    format!("enzimos-pool-{pool}-{short}")
}

pub fn is_open(member: &LuksMember) -> bool {
    Path::new(&format!("/dev/mapper/{}", member.mapper)).exists()
}

/// Unlocks a member with a recovery key as [`format_recovery_key`] writes it,
/// or a passphrase. One that is open must match it too.
pub fn open_member(member: &LuksMember, secret: &LockedString) -> Result<(), Refusal> {
    let mapper = if is_open(member) {
        "--test-passphrase"
    } else {
        &member.mapper
    };
    run_with_secret_bytes(
        "cryptsetup",
        &with_typed_key(&member.by_id, mapper),
        secret.as_bytes(),
    )
    .map(|_| ())
    .map_err(|_| {
        Refusal(
            "authentication-failed",
            "recovery key or passphrase rejected".into(),
        )
    })
}

/// Checks the recovery key, and the passphrase if the pool has one, against
/// every disk that stays when `old` is replaced. Returns both ready for use.
pub fn check_replace_keys(
    pool: &ManagedPool,
    old: &str,
    recovery_key: &str,
    passphrase: Option<&str>,
) -> Result<(LockedString, Option<LockedString>), Refusal> {
    check_secret_environment()?;
    let recovery = format_recovery_key(&normalize_recovery_key(recovery_key)?)?;
    if let Some(p) = passphrase
        && try_normalize_recovery_key(p)?.is_some()
    {
        return Err(Refusal(
            "request-invalid",
            "that is a recovery key, not a passphrase".into(),
        ));
    }
    let left: Vec<&LuksMember> = pool.luks_members.iter().filter(|m| m.id != old).collect();
    if left.is_empty() || left.len() == pool.luks_members.len() {
        return Err(Refusal(
            "missing-member",
            format!("no encrypted disk of {} is left", pool.name),
        ));
    }
    for m in left {
        if !Path::new(&m.by_id).exists() {
            return Err(Refusal(
                "missing-member",
                format!("member disk {} is not present", m.id),
            ));
        }
        let wrong = |what: &str| {
            Refusal(
                "authentication-failed",
                format!("this isn't the {what} of {}", pool.name),
            )
        };
        luks_verify_existing_member(&m.by_id, &recovery).map_err(|_| wrong("recovery key"))?;
        if let Some(p) = passphrase {
            luks_verify_existing_member(&m.by_id, p).map_err(|_| wrong("passphrase"))?;
            continue;
        }
        let metadata = run(
            "command-failed",
            "cryptsetup",
            &["luksDump", "--dump-json-metadata", &m.by_id],
        )?;
        let (_, tpm) = parse_tpm2_tokens_and_slots(&metadata)?;
        // One of the others is the recovery key.
        if parse_active_keyslots(&metadata)?.len() > tpm.len() + 1 {
            return Err(Refusal(
                "passphrase-required",
                format!(
                    "{} also has a passphrase; enter it too, so that the new disk gets it",
                    pool.name
                ),
            ));
        }
    }
    let passphrase = passphrase.map(LockedString::from_str_secret).transpose()?;
    Ok((recovery, passphrase))
}

/// Creates a LUKS2-encrypted ordinary Btrfs pool with independent 512-bit XTS
/// volume keys per member and one shared pool recovery credential.
pub fn create_encrypted_btrfs(
    name: &str,
    layout: PoolLayout,
    disks: &[PlannedDisk],
    recovery_key: &str,
    passphrase: Option<&str>,
    tpm_auto_unlock: bool,
) -> Result<(String, Vec<LuksMember>), Refusal> {
    check_secret_environment()?;
    if tpm_auto_unlock {
        tpm_seal_preconditions()?;
    }
    let mut mappings = PendingMappings::default();
    let mut opened = Vec::new();
    for disk in disks {
        let member = LuksMember::new(name, disk);
        format_and_open_luks_member(disk, &member, recovery_key, passphrase, tpm_auto_unlock)?;
        mappings.0.push(member.mapper.clone());
        opened.push(member);
    }
    let profile = if layout == PoolLayout::Mirror {
        ["raid1", "raid1"]
    } else {
        ["single", "dup"]
    };
    let mapper_paths: Vec<String> = opened
        .iter()
        .map(|m| format!("/dev/mapper/{}", m.mapper))
        .collect();
    let mut mkfs: Vec<&str> = vec![
        "-q",
        "-O",
        super::pools::BTRFS_FEATURES,
        "-L",
        name,
        "-d",
        profile[0],
        "-m",
        profile[1],
    ];
    mkfs.extend(mapper_paths.iter().map(String::as_str));
    run("command-failed", "mkfs.btrfs", &mkfs)?;
    let _ = try_run("udevadm", &["settle"]);
    let uuid = run(
        "command-failed",
        "blkid",
        &["-s", "UUID", "-o", "value", &mapper_paths[0]],
    )?
    .trim()
    .to_owned();
    let mount_path = format!("{POOL_ROOT}/{name}");
    std::fs::create_dir_all(&mount_path).map_err(|e| Refusal("mount-failed", e.to_string()))?;
    run(
        "mount-failed",
        "mount",
        &[
            "-t",
            "btrfs",
            "-o",
            "noatime,compress=zstd:1",
            &mapper_paths[0],
            &mount_path,
        ],
    )?;
    mappings.0.clear();
    Ok((uuid, opened))
}

/// Unlocks an encrypted Btrfs LUKS2 pool at boot using TPM2 tokens only.
/// Unwinds all partial mappings if any member fails.
pub fn unlock_btrfs_pool_tpm(state: &StateFiles, pool: &ManagedPool) -> Result<(), Refusal> {
    check_secret_environment()?;
    if !pool.tpm_auto_unlock {
        return Err(Refusal(
            "manual-unlock-required",
            "TPM automatic unlock is disabled for this pool".into(),
        ));
    }
    let open = |m: &LuksMember| {
        if is_open(m) {
            return Ok(());
        }
        run(
            "tpm-refused",
            "systemd-cryptsetup",
            &[
                "attach",
                &m.mapper,
                &m.by_id,
                "none",
                // Otherwise it waits for a passphrase on the console.
                "tpm2-device=auto,headless=true",
            ],
        )
        .map(|_| ())
        .map_err(|_| {
            Refusal(
                "tpm-refused",
                format!("TPM2 refused to unlock member {}", m.id),
            )
        })
    };
    super::mirror::open_encrypted(state, pool, &open, true)
}

pub fn key_or_passphrase(secret: &str) -> Result<LockedString, Refusal> {
    check_secret_environment()?;
    match try_normalize_recovery_key(secret)? {
        Some(norm) => format_recovery_key(&norm),
        None => LockedString::from_str_secret(secret),
    }
}

/// Unlocks an encrypted Btrfs LUKS2 pool using recovery key or passphrase.
pub fn unlock_btrfs_pool_secret(
    state: &StateFiles,
    pool: &ManagedPool,
    secret: &str,
) -> Result<(), Refusal> {
    let effective = key_or_passphrase(secret)?;
    super::mirror::open_encrypted(state, pool, &|m| open_member(m, &effective), false)
}

/// Outcome of inspecting `systemd-tpm2` token IDs before and after `systemd-cryptenroll`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BtrfsTpmResealAction {
    /// A genuinely new token was enrolled: verify THAT token ID, then wipe `old_slots`.
    VerifyNewAndWipeOld { new_token_id: String },
    /// `systemd-cryptenroll` executed a no-op because this exact PCR set is already
    /// enrolled: verify the existing token ID and do NOT wipe `old_slots`.
    VerifyExistingNoWipe { existing_token_id: String },
}

pub fn select_btrfs_tpm_reseal_action(
    old_tokens: &BTreeSet<String>,
    new_tokens: &BTreeSet<String>,
    member_id: &str,
) -> Result<BtrfsTpmResealAction, Refusal> {
    if let Some(new_id) = new_tokens.difference(old_tokens).next() {
        return Ok(BtrfsTpmResealAction::VerifyNewAndWipeOld {
            new_token_id: new_id.clone(),
        });
    }
    if let Some(existing_id) = new_tokens.iter().next() {
        return Ok(BtrfsTpmResealAction::VerifyExistingNoWipe {
            existing_token_id: existing_id.clone(),
        });
    }
    Err(Refusal(
        "tpm-failed",
        format!("TPM2 enrollment did not produce a token on member {member_id}"),
    ))
}

/// Non-destructive TPM2 reseal across all members of an encrypted Btrfs pool:
/// 1. Captures existing `systemd-tpm2` token IDs and keyslot IDs per member.
/// 2. Stages the new TPM2 token via anonymous memfd (never writing `/run` files).
/// 3. Identifies the exact newly enrolled `systemd-tpm2` token ID from fresh JSON
///    metadata and verifies THAT SPECIFIC token via `--token-id <id>`.
/// 4. Wipes ONLY the previously identified old TPM2 slot IDs when a new token was
///    enrolled; if `systemd-cryptenroll` was a no-op (same PCR set already enrolled),
///    verifies the existing token and keeps it intact without wiping.
pub fn reseal_btrfs_tpm(
    state: &StateFiles,
    pool: &ManagedPool,
    recovery_key: &str,
) -> Result<(), Refusal> {
    check_secret_environment()?;
    tpm_seal_preconditions()?;
    let _guard = ROTATION_LOCK
        .lock()
        .map_err(|_| Refusal("internal", "rotation lock poisoned".into()))?;
    let norm = normalize_recovery_key(recovery_key)?;
    let formatted = format_recovery_key(&norm)?;
    for m in &pool.luks_members {
        luks_verify_existing_member(&m.by_id, &formatted)?;
    }
    for m in &pool.luks_members {
        let meta_before = run(
            "command-failed",
            "cryptsetup",
            &["luksDump", "--dump-json-metadata", &m.by_id],
        )?;
        let (old_tokens, old_slots) = parse_tpm2_tokens_and_slots(&meta_before)?;
        run_with_memfd_key(
            "systemd-cryptenroll",
            &[],
            "--unlock-key-file",
            &[
                "--tpm2-device=auto",
                "--tpm2-pcrs=7",
                &format!("--tpm2-public-key={PCR_PUBLIC_KEY}"),
                "--tpm2-public-key-pcrs=11",
                &m.by_id,
            ],
            formatted.as_bytes(),
            None,
        )?;
        let meta_after = run(
            "command-failed",
            "cryptsetup",
            &["luksDump", "--dump-json-metadata", &m.by_id],
        )?;
        let (new_tokens, _) = parse_tpm2_tokens_and_slots(&meta_after)?;
        match select_btrfs_tpm_reseal_action(&old_tokens, &new_tokens, &m.id)? {
            BtrfsTpmResealAction::VerifyNewAndWipeOld { new_token_id } => {
                // Verify the SPECIFIC newly enrolled TPM2 token unseals before wiping old slots.
                run(
                    "tpm-failed",
                    "cryptsetup",
                    &[
                        "open",
                        "--test-passphrase",
                        "--token-only",
                        "--token-id",
                        &new_token_id,
                        &m.by_id,
                    ],
                )?;
                for old_slot in &old_slots {
                    run(
                        "tpm-failed",
                        "systemd-cryptenroll",
                        &[&format!("--wipe-slot={old_slot}"), &m.by_id],
                    )?;
                }
            }
            BtrfsTpmResealAction::VerifyExistingNoWipe { existing_token_id } => {
                // Same PCR set already enrolled: verify existing token and do NOT wipe it.
                run(
                    "tpm-failed",
                    "cryptsetup",
                    &[
                        "open",
                        "--test-passphrase",
                        "--token-only",
                        "--token-id",
                        &existing_token_id,
                        &m.by_id,
                    ],
                )?;
            }
        }
    }
    state.update_durable(|d| {
        if let Some(p) = d.pools.iter_mut().find(|p| p.name == pool.name) {
            p.tpm_auto_unlock = true;
        }
        Ok(())
    })
}

/// Parameters for two-phase LUKS2 key rotation on an encrypted Btrfs pool.
pub struct RotateBtrfsRequest<'a> {
    pub current_recovery: &'a str,
    pub new_recovery: &'a str,
    pub new_passphrase: Option<&'a str>,
    pub current_passphrase: Option<&'a str>,
    pub retire_passphrase: bool,
    pub retire_tpm: bool,
}

/// Parses the unlocked LUKS2 keyslot ID from `cryptsetup open --test-passphrase --verbose`
/// output (e.g. `"Key slot 1 unlocked."`).
pub fn parse_unlocked_keyslot_id(output: &str) -> Result<String, Refusal> {
    for line in output.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("Key slot ")
            && let Some(id) = rest.strip_suffix(" unlocked.")
            && !id.is_empty()
            && id.bytes().all(|b| b.is_ascii_digit())
        {
            return Ok(id.to_owned());
        }
    }
    Err(Refusal(
        "command-failed",
        "could not identify unlocked LUKS2 keyslot ID".into(),
    ))
}

fn identify_luks_keyslot(by_id: &str, secret: &[u8]) -> Result<String, Refusal> {
    let out = run_with_secret_bytes(
        "cryptsetup",
        &[
            "open",
            "--test-passphrase",
            "--verbose",
            "--disable-external-tokens",
            "--key-file",
            "-",
            by_id,
        ],
        secret,
    )
    .map_err(|_| {
        Refusal(
            "authentication-failed",
            "credential did not match existing encrypted pool member".into(),
        )
    })?;
    parse_unlocked_keyslot_id(&out)
}

/// Validates that neither `current_passphrase` nor `new_passphrase` collides
/// with the old or new recovery key (formatted or unformatted) or with each other,
/// preventing passphrase retirement from wiping a recovery slot or re-enrolling
/// a retired recovery key as a passphrase.
pub fn validate_btrfs_retire_credentials(
    cur_rec_norm: &str,
    new_rec_norm: &str,
    current_passphrase: Option<&str>,
    new_passphrase: Option<&str>,
) -> Result<(), Refusal> {
    if let Some(cur_pass) = current_passphrase.filter(|p| !p.is_empty()) {
        if let Some(pass_norm) = try_normalize_recovery_key(cur_pass)?
            && (pass_norm.as_str() == cur_rec_norm || pass_norm.as_str() == new_rec_norm)
        {
            return Err(Refusal(
                "request-invalid",
                "currentPassphrase cannot be a recovery key".into(),
            ));
        }
        if let Some(new_p) = new_passphrase.filter(|p| !p.is_empty())
            && cur_pass == new_p
        {
            return Err(Refusal(
                "request-invalid",
                "currentPassphrase cannot equal newPassphrase".into(),
            ));
        }
    }
    if let Some(new_p) = new_passphrase.filter(|p| !p.is_empty())
        && let Some(new_p_norm) = try_normalize_recovery_key(new_p)?
        && (new_p_norm.as_str() == cur_rec_norm || new_p_norm.as_str() == new_rec_norm)
    {
        return Err(Refusal(
            "request-invalid",
            "replacement passphrase cannot equal the old or new recovery key".into(),
        ));
    }
    Ok(())
}

/// Two-phase recovery-key (and optional passphrase / TPM2 retirement) rotation
/// across all LUKS2 members of an encrypted Btrfs pool:
/// Phase 0: Reject conflicting credentials, verify every member is present,
///          record the exact old recovery slot ID, optional verified old
///          passphrase slot ID (distinct from recovery and TPM slots), and TPM2
///          slot IDs BEFORE enrollment.
/// Phase 1: Add `new_recovery` (+ optional `new_passphrase`) to EVERY member
///          and record the exact newly added recovery slot ID.
/// Phase 2: Wipe ONLY the exact recorded old slot IDs via `cryptsetup luksKillSlot`
///          (never wiping `new_rec_slot`), then re-verify `new_recovery` (and
///          optional `new_passphrase`) unlocks EVERY member after retirement.
pub fn two_phase_rotate_btrfs(
    state: &StateFiles,
    pool: &ManagedPool,
    req: &RotateBtrfsRequest<'_>,
) -> Result<u64, Refusal> {
    check_secret_environment()?;
    let _guard = ROTATION_LOCK
        .lock()
        .map_err(|_| Refusal("internal", "rotation lock poisoned".into()))?;
    if pool.luks_members.is_empty() {
        return Err(Refusal("missing-member", "no LUKS members recorded".into()));
    }
    let cur_norm = normalize_recovery_key(req.current_recovery)?;
    let cur_fmt = format_recovery_key(&cur_norm)?;
    let new_norm = normalize_recovery_key(req.new_recovery)?;
    let new_fmt = format_recovery_key(&new_norm)?;
    validate_btrfs_retire_credentials(
        cur_norm.as_str(),
        new_norm.as_str(),
        req.current_passphrase,
        req.new_passphrase,
    )?;

    struct MemberPlan {
        old_rec_slot: String,
        old_pass_slot: Option<String>,
        tpm_slots: Vec<String>,
        new_rec_slot: String,
    }

    let mut plans: Vec<MemberPlan> = Vec::with_capacity(pool.luks_members.len());
    for m in &pool.luks_members {
        if !Path::new(&m.by_id).exists() {
            return Err(Refusal(
                "missing-member",
                format!("member disk {} is not present", m.id),
            ));
        }
        let old_rec_slot = identify_luks_keyslot(&m.by_id, cur_fmt.as_bytes())?;
        let meta = run(
            "command-failed",
            "cryptsetup",
            &["luksDump", "--dump-json-metadata", &m.by_id],
        )?;
        let (_, tpm_slots) = parse_tpm2_tokens_and_slots(&meta)?;
        let active_slots = parse_active_keyslots(&meta)?;
        let has_extra_passphrase_slot = active_slots.len() > 1 + tpm_slots.len();

        let old_pass_slot = if req.retire_passphrase {
            if let Some(cur_pass) = req.current_passphrase.filter(|p| !p.is_empty()) {
                let slot = identify_luks_keyslot(&m.by_id, cur_pass.as_bytes())?;
                if slot == old_rec_slot || tpm_slots.iter().any(|t| t == &slot) {
                    return Err(Refusal(
                        "request-invalid",
                        "currentPassphrase matched recovery or TPM2 keyslot".into(),
                    ));
                }
                Some(slot)
            } else if has_extra_passphrase_slot {
                return Err(Refusal(
                    "passphrase-required",
                    "provide currentPassphrase to retire the existing passphrase slot".into(),
                ));
            } else {
                None
            }
        } else {
            if req.new_passphrase.is_some_and(|p| !p.is_empty()) && has_extra_passphrase_slot {
                return Err(Refusal(
                    "passphrase-required",
                    "provide currentPassphrase with retirePassphrase=true to replace the existing passphrase slot"
                        .into(),
                ));
            }
            None
        };

        plans.push(MemberPlan {
            old_rec_slot,
            old_pass_slot,
            tpm_slots,
            new_rec_slot: String::new(),
        });
    }

    // Phase 1: Stage & verify replacement credentials across every member.
    for (m, plan) in pool.luks_members.iter().zip(plans.iter_mut()) {
        run_with_memfd_key(
            "cryptsetup",
            &["luksAddKey", "--batch-mode"],
            "--key-file",
            &[&m.by_id, "-"],
            cur_fmt.as_bytes(),
            Some(new_fmt.as_bytes()),
        )?;
        let new_rec_slot = identify_luks_keyslot(&m.by_id, new_fmt.as_bytes())?;
        if new_rec_slot == plan.old_rec_slot || plan.old_pass_slot.as_deref() == Some(&new_rec_slot)
        {
            return Err(Refusal(
                "command-failed",
                "new recovery keyslot collided with an existing slot slated for retirement".into(),
            ));
        }
        plan.new_rec_slot = new_rec_slot;
        if let Some(p) = req.new_passphrase
            && !p.is_empty()
        {
            run_with_memfd_key(
                "cryptsetup",
                &["luksAddKey", "--batch-mode"],
                "--key-file",
                &[&m.by_id, "-"],
                new_fmt.as_bytes(),
                Some(p.as_bytes()),
            )?;
            luks_verify_existing_member(&m.by_id, p)?;
        }
    }

    // Phase 2: Retire ONLY the exact recorded old slot IDs (never wiping `new_rec_slot`),
    // then verify `new_recovery` (and optional `new_passphrase`) still unlocks every member.
    for (m, plan) in pool.luks_members.iter().zip(plans.iter()) {
        run_with_secret_bytes(
            "cryptsetup",
            &[
                "luksKillSlot",
                "--batch-mode",
                "--key-file",
                "-",
                &m.by_id,
                &plan.old_rec_slot,
            ],
            new_fmt.as_bytes(),
        )?;
        if let Some(ref pass_slot) = plan.old_pass_slot
            && pass_slot != &plan.new_rec_slot
        {
            run_with_secret_bytes(
                "cryptsetup",
                &[
                    "luksKillSlot",
                    "--batch-mode",
                    "--key-file",
                    "-",
                    &m.by_id,
                    pass_slot,
                ],
                new_fmt.as_bytes(),
            )?;
        }
        if req.retire_tpm {
            for slot in &plan.tpm_slots {
                if slot != &plan.new_rec_slot {
                    run(
                        "tpm-failed",
                        "systemd-cryptenroll",
                        &[&format!("--wipe-slot={slot}"), &m.by_id],
                    )?;
                }
            }
        }
        // Final proof: the replacement recovery credential (and optional new passphrase)
        // unlocks this member after all retirements.
        luks_verify_existing_member(&m.by_id, &new_fmt)?;
        if let Some(p) = req.new_passphrase
            && !p.is_empty()
        {
            luks_verify_existing_member(&m.by_id, p)?;
        }
    }
    if req.retire_tpm {
        state.update_durable(|d| {
            if let Some(p) = d.pools.iter_mut().find(|p| p.name == pool.name) {
                p.tpm_auto_unlock = false;
            }
            Ok(())
        })?;
    }
    Ok(1)
}

/// Boot-time unlock orchestrator (`enzimos-server-pool-unlock.service`).
/// Attempts TPM2 auto-unlock for every managed encrypted pool, records any
/// locked pool + reason in `Runtime.locked_pools`, and publishes runtime SMB/NFS
/// exports ONLY for verified unlocked pools whose exact paths are mounted.
pub fn unlock_all_at_boot(state: &StateFiles) -> Result<(), Refusal> {
    // Fence NFS exports into tmpfs BEFORE reading durable state or looking up
    // groups so a first upgrade can never expose stale `/etc/exports.d` files.
    super::nfs::ensure_runtime_exports_symlink()?;
    let durable = state.durable_checked()?;
    // Still open read-only when only the services restarted.
    let mut locked = state.runtime().locked_pools;
    locked.retain(|_, reason| reason == super::mirror::READ_ONLY);
    let mut older = Vec::new();
    for pool in &durable.pools {
        if super::mirror::is_read_only(state, pool) {
            continue;
        }
        if !super::zfs_older::is_open(&pool.name)
            && let Some(found) = super::zfs_older::check(&durable, pool)
        {
            older.push((pool, found));
            continue;
        }
        if !pool.encrypted {
            continue;
        }
        let res = match pool.kind {
            PoolKind::Zfs => unlock_zfs_pool_tpm(state, pool),
            PoolKind::Btrfs => unlock_btrfs_pool_tpm(state, pool),
            PoolKind::Array => continue,
        };
        if let Err(refusal) = res {
            tracing::warn!(pool = %pool.name, code = refusal.0, "encrypted pool remains locked at boot");
            let reason = super::mirror::old_data(state, &pool.name);
            locked.insert(pool.name.clone(), reason.unwrap_or(refusal.0.to_owned()));
        }
    }
    let _ = state.update_runtime(|r| {
        r.locked_pools = locked;
        Ok(())
    });
    for (pool, found) in &older {
        super::zfs_older::hold(state, pool, found);
    }
    super::mirror::check_at_boot(state);
    // Publish runtime SMB & NFS exports into tmpfs without calling systemctl
    // (ordered Before=smb.service nfsv4-server.service nfs-server.service).
    super::shares::sync_runtime_exports_at_boot(state)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wrong_typed_key_is_not_made_good_by_the_tpm() {
        for mapper in ["enzimos-pool-tank-1", "--test-passphrase"] {
            assert!(
                with_typed_key("/dev/disk/by-id/a", mapper).contains(&"--disable-external-tokens")
            );
        }
    }

    #[test]
    fn pending_reconciliation_protects_live_pending_generation() {
        // Normal case: no pending envelope.
        assert_eq!(
            plan_pending_reconciliation(false, false, true, None),
            PendingReconcile::None
        );
        // Crash after staging (before change-key): old key rolls back staged pending cleanly.
        assert_eq!(
            plan_pending_reconciliation(true, false, true, Some("staged")),
            PendingReconcile::RollbackStaged
        );
        // Crash during/after change-key: old key MUST NOT overwrite pending!
        for phase in [Some("switching"), Some("switched"), None] {
            assert_eq!(
                plan_pending_reconciliation(true, false, true, phase),
                PendingReconcile::RefusePendingLive
            );
        }
        // Supplying the pending key ALWAYS promotes pending without overwriting it.
        for phase in [Some("staged"), Some("switching"), Some("switched"), None] {
            assert_eq!(
                plan_pending_reconciliation(true, true, false, phase),
                PendingReconcile::PromotePending
            );
        }
    }

    #[test]
    fn retained_passphrase_requires_input_or_explicit_retirement() {
        assert_eq!(
            validate_retained_unlock_methods(true, false, false, true, false, None)
                .unwrap_err()
                .0,
            "passphrase-required"
        );
        assert!(validate_retained_unlock_methods(true, false, false, true, true, None).is_ok());
        assert!(
            validate_retained_unlock_methods(true, false, false, true, false, Some("new-pass"))
                .is_ok()
        );
        // Recovery-only rotation (no wrapping key change) keeps existing passphrase slot valid.
        assert!(validate_retained_unlock_methods(false, false, false, true, false, None).is_ok());
    }

    #[test]
    fn effective_pending_rotate_wrapping_prevents_staged_lockout() {
        // Staged wrapping-key rotation (true) or unknown (None) MUST still run change-key
        // even if the resume caller passes rotateWrappingKey=false!
        assert!(effective_pending_rotate_wrapping(Some(true), false));
        assert!(effective_pending_rotate_wrapping(None, false));
        assert!(effective_pending_rotate_wrapping(Some(true), true));
        // Recovery-only staged rotation (Some(false)) stays recovery-only unless caller upgrades.
        assert!(!effective_pending_rotate_wrapping(Some(false), false));
        assert!(effective_pending_rotate_wrapping(Some(false), true));
    }

    #[test]
    fn parses_cryptsetup_unlocked_keyslot_id_and_rejects_conflicting_btrfs_retire_creds() {
        let out = "No usable token is available.\nKey slot 3 unlocked.\nCommand successful.\n";
        assert_eq!(parse_unlocked_keyslot_id(out).unwrap(), "3");
        assert!(parse_unlocked_keyslot_id("Command successful.\n").is_err());

        let k1 = super::super::encryption::generate_recovery_key().unwrap();
        let k2 = super::super::encryption::generate_recovery_key().unwrap();
        let n1 = normalize_recovery_key(&k1).unwrap();
        let n2 = normalize_recovery_key(&k2).unwrap();
        // Pasting the new recovery key B (formatted or unformatted) into currentPassphrase MUST be refused!
        assert_eq!(
            validate_btrfs_retire_credentials(&n1, &n2, Some(&k2), None)
                .unwrap_err()
                .0,
            "request-invalid"
        );
        assert_eq!(
            validate_btrfs_retire_credentials(&n1, &n2, Some(&n2), None)
                .unwrap_err()
                .0,
            "request-invalid"
        );
        // Pasting old recovery key A or newPassphrase into currentPassphrase MUST also be refused!
        assert_eq!(
            validate_btrfs_retire_credentials(&n1, &n2, Some(&k1), None)
                .unwrap_err()
                .0,
            "request-invalid"
        );
        assert_eq!(
            validate_btrfs_retire_credentials(&n1, &n2, Some("same-pass"), Some("same-pass"))
                .unwrap_err()
                .0,
            "request-invalid"
        );
        // Replacement passphrase equal to old or new recovery key MUST be refused!
        assert_eq!(
            validate_btrfs_retire_credentials(&n1, &n2, None, Some(&k1))
                .unwrap_err()
                .0,
            "request-invalid"
        );
        assert_eq!(
            validate_btrfs_retire_credentials(&n1, &n2, None, Some(&k2))
                .unwrap_err()
                .0,
            "request-invalid"
        );
        // Distinct passphrase succeeds.
        assert!(
            validate_btrfs_retire_credentials(&n1, &n2, Some("old-passphrase"), Some("new-pass"))
                .is_ok()
        );
    }
}
