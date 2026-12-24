//! Local names and fixed ZFS operations. Peer-provided paths and argv are
//! never passed to ZFS. Errors deliberately exclude process output.
use super::{
    budget::{GIB, Limits, Space},
    journal::Transfer,
};
use crate::storage::{self, state::StateFiles};
use enzimos_server_protocol::PoolKind;
use serde::{Deserialize, Serialize};
use std::io;
use std::process::{Command, Stdio};
pub type Result<T> = io::Result<T>;
fn invalid() -> io::Error {
    io::Error::other("Replication storage or identity unavailable")
}
fn number(s: &str) -> Result<u64> {
    s.parse().map_err(|_| invalid())
}
fn guid(s: &str) -> Result<u64> {
    number(s).ok().filter(|n| *n != 0).ok_or_else(invalid)
}
fn query(program: &str, args: &[&str]) -> Result<String> {
    let out = Command::new("/usr/bin/timeout")
        .env_clear()
        .env("PATH", "/usr/bin")
        .args(["--foreground", "-k", "2", "15", program])
        .args(args)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()?;
    if !out.status.success() || out.stdout.len() > 1024 * 1024 {
        return Err(invalid());
    }
    Ok(String::from_utf8(out.stdout)
        .map_err(|_| invalid())?
        .trim()
        .to_owned())
}
pub(super) fn zfs(args: &[&str]) -> Result<String> {
    query("/usr/bin/zfs", args)
}
pub fn opaque(s: &str) -> bool {
    s.len() == 32
        && s.bytes()
            .all(|c| c.is_ascii_digit() || matches!(c, b'a'..=b'f'))
}
pub fn source_pool(dataset: &str) -> Result<&str> {
    let (pool, name) = dataset.split_once('/').ok_or_else(invalid)?;
    if !storage::valid_name(pool)
        || !storage::valid_name(name)
        || name == "backups"
        || crate::apps::boundary::reserved(dataset)
    {
        return Err(invalid());
    }
    Ok(pool)
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Source {
    pub dataset: String,
    pub pool_guid: u64,
    pub dataset_guid: u64,
    pub raw: bool,
    /// Its size limit when the plan was made. That can change later.
    pub quota: u64,
}
pub(super) fn pool_info(pool: &str) -> Result<(u64, u64, u64)> {
    if !storage::valid_name(pool)
        || !StateFiles::system()
            .durable_checked()
            .map_err(|_| invalid())?
            .pools
            .iter()
            .any(|p| p.name == pool && p.kind == PoolKind::Zfs)
    {
        return Err(invalid());
    }
    let list = query(
        "/usr/bin/zpool",
        &["list", "-Hp", "-o", "guid,size,free,health", pool],
    )?;
    let fields = list.split_whitespace().collect::<Vec<_>>();
    let [id, size, free, "ONLINE" | "DEGRADED"] = fields.as_slice() else {
        return Err(invalid());
    };
    Ok((guid(id)?, number(size)?, number(free)?))
}
impl Source {
    pub fn inspect(dataset: &str) -> Result<(Self, Space)> {
        let pool = source_pool(dataset)?;
        let (pool_guid, size, free) = pool_info(pool)?;
        let path = format!("{}/{dataset}", storage::POOL_ROOT);
        let state = StateFiles::system();
        let db = state.durable_checked().map_err(|_| invalid())?;
        if !db
            .pools
            .iter()
            .any(|p| p.name == pool && p.datasets.iter().any(|d| d == dataset))
            || db.backups.as_deref() == Some(dataset)
            || !storage::mounted_exactly(&state, dataset, &path)
        {
            return Err(invalid());
        }
        crate::apps::boundary::check_share(&state, std::path::Path::new(&path))
            .map_err(|_| invalid())?;
        let row = zfs(&[
            "list",
            "-Hp",
            "-r",
            "-t",
            "filesystem,volume",
            "-o",
            "name,type,guid,origin,encryption,quota,used,available",
            dataset,
        ])?;
        let fields = row.split_whitespace().collect::<Vec<_>>();
        let [
            name,
            "filesystem",
            id,
            "-",
            encryption,
            quota,
            used,
            avail,
        ] = fields.as_slice()
        else {
            return Err(invalid());
        };
        if *name != dataset {
            return Err(invalid());
        }
        let raw = match *encryption {
            "off" => false,
            "aes-128-ccm" | "aes-192-ccm" | "aes-256-ccm" | "aes-128-gcm" | "aes-192-gcm"
            | "aes-256-gcm" => true,
            _ => return Err(invalid()),
        };
        let quota = number(quota)?;
        let source = Self {
            dataset: dataset.into(),
            pool_guid,
            dataset_guid: guid(id)?,
            raw,
            quota,
        };
        Ok((
            source,
            Space {
                size,
                free,
                quota,
                used: number(used)?,
                available: number(avail)?,
            },
        ))
    }
    /// `progress` is when a copy last got further: a large one may take longer
    /// than its snapshot may otherwise be kept.
    pub fn check(
        &self,
        limits: &Limits,
        pins: &[Transfer],
        progress: i64,
        creating: bool,
    ) -> Result<()> {
        if self.has_room(limits, pins, progress, creating)? {
            Ok(())
        } else {
            Err(io::Error::other(
                "Source retention or free space limit reached",
            ))
        }
    }
    /// Whether its snapshots can't be kept any longer, or it is another folder
    /// by now. A pool that is closed or can't be read for a while says nothing
    /// about that.
    pub fn is_over(&self, limits: &Limits, pins: &[Transfer], progress: i64) -> bool {
        matches!(self.has_room(limits, pins, progress, false), Ok(false))
    }
    fn has_room(
        &self,
        limits: &Limits,
        pins: &[Transfer],
        progress: i64,
        creating: bool,
    ) -> Result<bool> {
        let (live, space) = Self::inspect(&self.dataset)?;
        let Some(space) = self.still(live, space) else {
            return Ok(false);
        };
        let progress = u64::try_from(progress).unwrap_or(0);
        let dates = pins
            .iter()
            .map(|t| t.created.max(progress))
            .collect::<Vec<_>>();
        let now = storage::now().try_into().unwrap_or_default();
        Ok(limits.check(space, now, &dates, creating).is_ok())
    }
    /// The space for a plan's folder, unless `live` is another one. Its limit
    /// may have been changed, or removed: only a new plan needs one.
    fn still(&self, live: Self, mut space: Space) -> Option<Space> {
        let quota = self.quota;
        if (Self { quota, ..live }) != *self {
            return None;
        }
        if space.quota == 0 && quota != 0 {
            space.quota = space.used.saturating_add(space.available);
        }
        Some(space)
    }
    pub fn snapshot(&self, tx: &str) -> Result<String> {
        source_pool(&self.dataset)?;
        if !opaque(tx) {
            return Err(invalid());
        }
        Ok(format!("{}@replica-{tx}", self.dataset))
    }
    pub fn create_pin(&self, tx: &str) -> Result<u64> {
        let name = self.snapshot(tx)?;
        zfs(&["snapshot", "-o", &format!("dev.enzim:transfer={tx}"), &name])?;
        let id = snapshot_guid(&name)?;
        zfs(&["hold", &format!("enzimos-{tx}"), &name])?;
        Ok(id)
    }
    // A missing snapshot is idempotent only after the parent GUID and a
    // successful complete snapshot listing prove its absence.
    pub fn owned_snapshot(&self, key: &str) -> Result<Option<u64>> {
        let name = self.snapshot(key)?;
        if snapshot_guid(&self.dataset)? != self.dataset_guid {
            return Err(invalid());
        }
        let list = zfs(&[
            "list",
            "-H",
            "-d",
            "1",
            "-t",
            "snapshot",
            "-o",
            "name",
            &self.dataset,
        ])?;
        if !list.lines().any(|n| n == name) {
            return Ok(None);
        }
        if zfs(&[
            "get",
            "-H",
            "-o",
            "value",
            "-s",
            "local",
            "dev.enzim:transfer",
            &name,
        ])? != key
        {
            return Err(invalid());
        }
        snapshot_guid(&name).map(Some)
    }
    pub fn release(&self, tx: &Transfer) -> Result<()> {
        let name = self.snapshot(&tx.id)?;
        let Some(live) = self.owned_snapshot(&tx.id)? else {
            return Ok(());
        };
        if live != tx.end {
            return Err(invalid());
        }
        let tag = format!("enzimos-{}", tx.id);
        let holds = zfs(&["holds", "-H", &name])?;
        if holds
            .lines()
            .any(|l| l.split_whitespace().nth(1) == Some(tag.as_str()))
        {
            zfs(&["release", &tag, &name])?;
        }
        // Never recurse, destroy clones or release foreign holds.
        if snapshot_guid(&name)? != tx.end {
            return Err(invalid());
        }
        zfs(&["destroy", &name])?;
        Ok(())
    }
}
pub fn snapshot_guid(name: &str) -> Result<u64> {
    guid(&zfs(&["get", "-Hp", "-o", "value", "guid", name])?)
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Destination {
    pub pool: String,
    pub pool_guid: u64,
    pub target: String,
    pub parent_guid: u64,
    pub quota: u64,
}
pub(super) const SAFE: [&str; 8] = [
    "canmount=off",
    "mountpoint=none",
    "readonly=on",
    "sharenfs=off",
    "sharesmb=off",
    "exec=off",
    "devices=off",
    "setuid=off",
];
impl Destination {
    pub fn parent(&self) -> Result<String> {
        if !storage::valid_name(&self.pool) || !opaque(&self.target) {
            return Err(invalid());
        }
        Ok(format!("{}/.enzimos-replica-{}", self.pool, self.target))
    }
    pub fn child(&self) -> Result<String> {
        Ok(format!("{}/history", self.parent()?))
    }
    pub fn provision(pool: &str, target: String, quota: u64) -> Result<Self> {
        let (pool_guid, size, free) = pool_info(pool)?;
        if quota < GIB || free.saturating_sub(quota) <= (10 * GIB).max(size / 6) {
            return Err(invalid());
        }
        let mut dest = Self {
            pool: pool.into(),
            pool_guid,
            target,
            parent_guid: 0,
            quota,
        };
        let name = dest.parent()?;
        let size = format!("quota={quota}");
        let mut args = vec!["create", "-o", &size];
        for property in SAFE {
            args.extend(["-o", property]);
        }
        args.push(&name);
        zfs(&args)?;
        dest.parent_guid = snapshot_guid(&name)?;
        dest.verify(None)?;
        Ok(dest)
    }
    pub fn verify(&self, child_raw: Option<bool>) -> Result<()> {
        let (pool_guid, size, free) = pool_info(&self.pool)?;
        let parent = self.parent()?;
        if pool_guid != self.pool_guid
            || snapshot_guid(&parent)? != self.parent_guid
            || free <= (10 * GIB).max(size / 6)
            || number(&zfs(&["get", "-Hp", "-o", "value", "quota", &parent])?)? != self.quota
        {
            return Err(invalid());
        }
        let path = if child_raw.is_some() {
            self.child()?
        } else {
            parent
        };
        let flags = zfs(&[
            "get",
            "-Hp",
            "-o",
            "property,value",
            "type,canmount,mountpoint,readonly,sharenfs,sharesmb,exec,devices,setuid,mounted,keylocation,encryption,keystatus",
            &path,
        ])?;
        check_properties(&flags, child_raw)
    }
}
fn check_properties(flags: &str, child_raw: Option<bool>) -> Result<()> {
    let actual = flags
        .lines()
        .filter_map(|line| line.split_once('\t'))
        .collect::<std::collections::BTreeMap<_, _>>();
    for required in SAFE.into_iter().chain(["type=filesystem", "mounted=no"]) {
        let (k, v) = required.split_once('=').ok_or_else(invalid)?;
        if actual.get(k).copied() != Some(v) {
            return Err(invalid());
        }
    }
    if let Some(raw) = child_raw {
        let expected = if raw { "prompt" } else { "none" };
        if actual.get("keylocation").copied() != Some(expected) {
            return Err(invalid());
        }
        if raw {
            match actual.get("encryption").copied() {
                Some(
                    "aes-128-ccm" | "aes-192-ccm" | "aes-256-ccm" | "aes-128-gcm" | "aes-192-gcm"
                    | "aes-256-gcm",
                ) => {}
                _ => return Err(invalid()),
            }
            if actual.get("keystatus").copied() != Some("unavailable") {
                return Err(invalid());
            }
        }
    }
    Ok(())
}
pub(super) fn receive_args(path: &str, raw: bool) -> Vec<String> {
    let mut args = vec!["receive".to_string(), "-u".into(), "-s".into()];
    for p in SAFE {
        args.extend(["-o".into(), p.into()]);
    }
    if raw {
        args.extend(["-o".into(), "keylocation=prompt".into()]);
    }
    args.push(path.into());
    args
}
fn token_fields(decoded: &str, name: &str, tx: &Transfer, raw: bool) -> Result<()> {
    let mut fields = std::collections::BTreeMap::new();
    // OpenZFS 2.4 zstream token uses dump_nvlist: decimal uint64s,
    // single-quoted strings and bare presence flags. Reject extra records.
    for line in decoded.lines().map(str::trim) {
        let (key, value) = match line.split_once(": ") {
            Some(("toname", value)) => (
                "toname",
                value
                    .strip_prefix('\'')
                    .and_then(|v| v.strip_suffix('\''))
                    .ok_or_else(invalid)?,
            ),
            Some((k @ ("object" | "offset" | "bytes" | "toguid" | "fromguid"), v))
                if v.bytes().all(|b| b.is_ascii_digit()) =>
            {
                (k, v)
            }
            None if matches!(line, "rawok" | "compressok" | "largeblockok") => (line, ""),
            _ => return Err(invalid()),
        };
        if fields.insert(key, value).is_some() {
            return Err(invalid());
        }
    }
    let numeric = |key: &str| number(fields.get(key).ok_or_else(invalid)?);
    if fields.get("toname").copied() != Some(name)
        || numeric("toguid")? != tx.end
        || (if fields.contains_key("fromguid") {
            numeric("fromguid")?
        } else {
            0
        }) != tx.base.unwrap_or_default()
        || fields.contains_key("rawok") != raw
        || numeric("object")? == 0
        || numeric("bytes")? == 0
        || numeric("offset")? > i64::MAX as u64
    {
        return Err(invalid());
    }
    Ok(())
}
// zstream allocates the decoded nvlist size in the header before
// decompressing it. Bound both representations before invoking it.
fn bounded_token(token: &str) -> bool {
    if token.len() > 8192 {
        return false;
    }
    let mut parts = token.split('-');
    let (Some("1"), Some(sum), Some(length), Some(payload), None) = (
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
    ) else {
        return false;
    };
    !payload.is_empty()
        && payload.len().is_multiple_of(2)
        && sum.len() <= 16
        && length.len() <= 16
        && [sum, length, payload]
            .iter()
            .all(|v| !v.is_empty() && v.bytes().all(|c| c.is_ascii_hexdigit()))
        && matches!(u64::from_str_radix(length, 16), Ok(1..=65536))
}
pub(super) fn verify_resume(token: &str, name: &str, tx: &Transfer, raw: bool) -> Result<()> {
    if !bounded_token(token) {
        return Err(invalid());
    }
    let decoded = query("/usr/bin/zstream", &["token", token])?;
    token_fields(&decoded, name, tx, raw)
}

impl Destination {
    // All snapshots remain under a reserved, unmounted, receiver-owned
    // namespace. Only the exact transfer's snapshot may be removed.
    pub fn discard(&self, tx: &Transfer, partial: bool, raw: bool) -> Result<()> {
        self.verify(None)?;
        if !opaque(&tx.id) {
            return Err(invalid());
        }
        let parent = self.parent()?;
        let path = self.child()?;
        let list = zfs(&[
            "list",
            "-H",
            "-r",
            "-t",
            "filesystem",
            "-o",
            "name",
            &parent,
        ])?;
        if !list.lines().any(|d| d == path) {
            return Ok(());
        }
        if partial && zfs(&["get", "-H", "-o", "value", "receive_resume_token", &path])? != "-" {
            zfs(&["receive", "-A", &path])?;
            return self.discard(tx, false, raw);
        }
        self.verify(Some(raw))?;
        let snap = format!("{path}@replica-{}", tx.id);
        let all = zfs(&[
            "list", "-H", "-d", "1", "-t", "snapshot", "-o", "name", &path,
        ])?;
        if !all.lines().any(|s| s == snap) {
            return Ok(());
        }
        if snapshot_guid(&snap)? != tx.end
            || zfs(&["get", "-H", "-o", "value", "clones", &snap])? != "-"
        {
            return Err(invalid());
        }
        let tag = format!("enzimos-{}", tx.id);
        if zfs(&["holds", "-H", &snap])?
            .lines()
            .any(|s| s.split_whitespace().nth(1) == Some(tag.as_str()))
        {
            zfs(&["release", &tag, &snap])?;
        }
        if snapshot_guid(&snap)? != tx.end {
            return Err(invalid());
        }
        zfs(&["destroy", &snap])?;
        Ok(())
    }
    pub fn isolate_clone(&self, tx: &Transfer, clone: &str, raw: bool) -> Result<()> {
        if !opaque(clone) || !opaque(&tx.id) {
            return Err(invalid());
        }
        self.verify(Some(raw))?;
        let snap = format!("{}@replica-{}", self.child()?, tx.id);
        if snapshot_guid(&snap)? != tx.end {
            return Err(invalid());
        }
        let name = format!("{}/restore-{clone}", self.parent()?);
        let mut args = vec!["clone"];
        for p in SAFE {
            args.extend(["-o", p]);
        }
        args.extend([snap.as_str(), name.as_str()]);
        zfs(&args)?;
        if zfs(&["get", "-H", "-o", "value", "mounted", &name])? != "no"
            || zfs(&["get", "-H", "-o", "value", "origin", &name])? != snap
        {
            return Err(invalid());
        }
        Ok(())
    }
}

static RESTORE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Unwraps the 32-byte raw ZFS wrapping key for `(replica_dataset, snapshot_name, snap_guid)`.
/// In OpenZFS, an incremental raw receive after `zfs change-key` propagates the new
/// wrapping key to the entire `history` dataset (including older retained snapshots),
/// whereas a recovery-key-only rotation or pre-incremental state matches the snapshot's
/// own pinned ledger/property envelope. Try the dataset's live envelope first (matching
/// OpenZFS's current `dsl_crypto_key_t`), then the snapshot's pinned generation envelope.
fn unwrap_snapshot_key(
    replica_dataset: &str,
    snapshot_name: &str,
    snap_guid: u64,
    recovery_key: &str,
) -> std::result::Result<crate::storage::encryption::LockedKey32, crate::operation::Refusal> {
    use crate::operation::Refusal;
    use crate::storage::encryption::{RecoveryEnvelope, ZFS_ENVELOPE_PROP};
    use crate::storage::pool_crypto::read_zfs_envelope_prop;

    let mut candidates: Vec<RecoveryEnvelope> = Vec::new();
    // 1. Live dataset envelope (reflects latest propagated `zfs change-key` wrapping key).
    if let Ok(live_env) = read_zfs_envelope_prop(replica_dataset, ZFS_ENVELOPE_PROP) {
        candidates.push(live_env);
    }
    // 2. Snapshot's pinned ledger record (by exact snapshot GUID).
    let transfer_id = snapshot_name.strip_prefix("replica-");
    let ledger_encoded: Option<String> = super::journal::transaction(|db| {
        for r in db.receivers.values() {
            for t in &r.history {
                if t.end == snap_guid && transfer_id.is_none_or(|id| t.id == id) {
                    return Ok(t.recovery_envelope.clone());
                }
            }
        }
        Ok(None)
    })
    .ok()
    .flatten();
    if let Some(encoded) = ledger_encoded
        && let Ok(env) = RecoveryEnvelope::decode_property(&encoded)
        && !candidates.iter().any(|c| c == &env)
    {
        candidates.push(env);
    }
    // 3. Snapshot-local property.
    let source_snap = format!("{replica_dataset}@{snapshot_name}");
    if let Ok(snap_env) = read_zfs_envelope_prop(&source_snap, ZFS_ENVELOPE_PROP)
        && !candidates.iter().any(|c| c == &snap_env)
    {
        candidates.push(snap_env);
    }

    if candidates.is_empty() {
        return Err(Refusal(
            "envelope-missing",
            format!("no recovery envelope recorded for snapshot {source_snap} (guid {snap_guid})"),
        ));
    }
    let mut last_err = Refusal(
        "authentication-failed",
        "recovery key incorrect or envelope damaged".into(),
    );
    for env in &candidates {
        match env.unwrap(
            recovery_key,
            Some(&env.source_pool_guid),
            Some(&env.encryption_root_guid),
        ) {
            Ok(raw) => return Ok(raw),
            Err(e) if e.0 == "memory-lock-failed" => return Err(e),
            Err(e) => last_err = e,
        }
    }
    Err(last_err)
}

/// Pure verification helper: confirms `findmnt -rn -o SOURCE --target <path>`
/// matches the exact expected ZFS dataset name.
pub(crate) fn check_mount_source_output(
    stdout: &str,
    expected_dataset: &str,
) -> std::result::Result<(), crate::operation::Refusal> {
    let actual = stdout.lines().next().unwrap_or("").trim();
    if actual != expected_dataset {
        return Err(crate::operation::Refusal(
            "mount-failed",
            format!("mount target source mismatch: expected {expected_dataset}, got '{actual}'"),
        ));
    }
    Ok(())
}

fn verify_mount_source(
    target_path: &str,
    expected_dataset: &str,
) -> std::result::Result<(), crate::operation::Refusal> {
    let out = storage::run(
        "mount-failed",
        "findmnt",
        &["-rn", "-o", "SOURCE", "--target", target_path],
    )?;
    check_mount_source_output(&out, expected_dataset)
}

/// Classifies `zfs list -H -o name <ds>` exit status + stderr into `Ok(true)`
/// (exists), `Ok(false)` (authoritatively absent), or `Err` (fail closed on
/// transient/unexpected ZFS error).
pub(crate) fn classify_zfs_exists(
    success: bool,
    stderr: &str,
    dataset: &str,
) -> std::result::Result<bool, crate::operation::Refusal> {
    if success {
        return Ok(true);
    }
    if stderr.contains("does not exist") {
        return Ok(false);
    }
    Err(crate::operation::Refusal(
        "command-failed",
        format!(
            "unable to inspect ZFS dataset {dataset}: {}",
            stderr.lines().last().unwrap_or("zfs list failed").trim()
        ),
    ))
}

fn zfs_dataset_exists(dataset: &str) -> std::result::Result<bool, crate::operation::Refusal> {
    let out = Command::new("/usr/bin/zfs")
        .args(["list", "-H", "-o", "name", dataset])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .output()
        .map_err(|e| crate::operation::Refusal("command-failed", format!("zfs list: {e}")))?;
    let stderr = String::from_utf8_lossy(&out.stderr);
    classify_zfs_exists(out.status.success(), &stderr, dataset)
}

const RESTORE_DATASET_GUID_PROP: &str = "dev.enzim.server:restore-dataset-guid";
const RESTORE_TARGET_PROP: &str = "dev.enzim.server:restore-target";
const RESTORE_OWNER_PROP: &str = "dev.enzim.server:restore-owner";
const RESTORE_POOL_GUID_PROP: &str = "dev.enzim.server:restore-pool-guid";
const RESTORE_SNAP_GUID_PROP: &str = "dev.enzim.server:restore-snap-guid";

fn read_local_zfs_prop(dataset: &str, prop: &str) -> Option<String> {
    let out = storage::try_run("zfs", &["get", "-H", "-o", "value,source", prop, dataset])?;
    local_restore_property(&out).map(str::to_owned)
}

fn local_restore_property(out: &str) -> Option<&str> {
    let (value, source) = out.trim_end_matches('\n').split_once('\t')?;
    (source == "local" && !value.is_empty() && value != "-").then_some(value)
}

/// Verifies that `dataset` is live-encrypted with an available wrapping key
/// under a valid encryption root (never permitting plaintext restore).
pub(crate) fn check_live_encrypted_destination(
    encryption: &str,
    encryptionroot: &str,
    keystatus: &str,
) -> std::result::Result<(), crate::operation::Refusal> {
    let enc = encryption.trim();
    let root = encryptionroot.trim();
    let ks = keystatus.trim();
    if enc.is_empty() || enc == "off" || root.is_empty() || root == "-" {
        return Err(crate::operation::Refusal(
            "encryption-required",
            "restore destination dataset is not encrypted".into(),
        ));
    }
    if ks != "available" {
        return Err(crate::operation::Refusal(
            "pool-locked",
            format!("restore destination encryption root {root} key is not available"),
        ));
    }
    Ok(())
}

fn verify_live_encrypted_destination(
    dataset: &str,
    expected_root: &str,
) -> std::result::Result<(), crate::operation::Refusal> {
    let out = storage::run(
        "command-failed",
        "zfs",
        &[
            "get",
            "-H",
            "-o",
            "value",
            "encryption,encryptionroot,keystatus",
            dataset,
        ],
    )?;
    let mut lines = out.lines();
    let enc = lines.next().unwrap_or("");
    let root = lines.next().unwrap_or("");
    let ks = lines.next().unwrap_or("");
    check_live_encrypted_destination(enc, root, ks)?;
    if root.trim() != expected_root {
        return Err(crate::operation::Refusal(
            "pool-mismatch",
            "unexpected restore encryption root".into(),
        ));
    }
    Ok(())
}

/// Copies a locked replica through private staging into a managed encrypted root.
/// Local identity properties allow a retry to register a published dataset after a crash.
pub fn restore_encrypted_replica(
    state: &StateFiles,
    replica_dataset: &str,
    snapshot_name: &str,
    dest_pool: &str,
    restore_name: &str,
    recovery_key: &str,
) -> std::result::Result<serde_json::Value, crate::operation::Refusal> {
    use crate::operation::Refusal;
    use crate::storage::encryption::{check_secret_environment, run_with_raw_key};
    use enzimos_server_protocol::PoolKind;

    check_secret_environment()?;
    if !storage::valid_name(dest_pool) || !storage::valid_name(restore_name) {
        return Err(Refusal(
            "invalid-name",
            "destination pool or restore dataset name is invalid".into(),
        ));
    }
    if !replica_dataset.contains("/.enzimos-replica-")
        || snapshot_name.contains('/')
        || snapshot_name.contains('@')
        || snapshot_name.is_empty()
    {
        return Err(Refusal(
            "invalid-replica",
            "source must be a managed replicated dataset and snapshot name".into(),
        ));
    }

    let _guard = RESTORE_LOCK
        .lock()
        .map_err(|_| Refusal("internal", "restore lock poisoned".into()))?;
    let durable = state.durable_checked()?;
    let dest_pool_record = durable
        .pools
        .iter()
        .find(|p| p.name == dest_pool && p.kind == PoolKind::Zfs)
        .ok_or_else(|| {
            Refusal(
                "not-found",
                format!("destination pool {dest_pool} is not a managed ZFS pool"),
            )
        })?;
    if !dest_pool_record.encrypted {
        return Err(Refusal(
            "encryption-required",
            format!(
                "destination pool {dest_pool} is not encrypted; encrypted replicas must be restored onto an encrypted ZFS pool"
            ),
        ));
    }
    let dest_pool_guid = storage::pool_crypto::zfs_pool_guid(dest_pool)?;
    if dest_pool_guid.parse::<u64>().unwrap_or_default() == 0
        || dest_pool_record.pool_guid != dest_pool_guid
    {
        return Err(Refusal(
            "pool-mismatch",
            format!("destination pool {dest_pool} GUID does not match managed state"),
        ));
    }

    let source_snap = format!("{replica_dataset}@{snapshot_name}");
    let snap_guid = snapshot_guid(&source_snap)
        .map_err(|_| Refusal("not-found", format!("snapshot {source_snap} not found")))?;
    let raw_key = unwrap_snapshot_key(replica_dataset, snapshot_name, snap_guid, recovery_key)?;

    verify_live_encrypted_destination(dest_pool, dest_pool)?;
    let target_ds = format!("{dest_pool}/{restore_name}");
    let mountpoint = format!("{}/{target_ds}", storage::POOL_ROOT);

    let identity_matches = || {
        let Ok(dataset_guid) = snapshot_guid(&target_ds) else {
            return false;
        };
        read_local_zfs_prop(&target_ds, RESTORE_DATASET_GUID_PROP).as_deref()
            == Some(&dataset_guid.to_string())
            && read_local_zfs_prop(&target_ds, RESTORE_POOL_GUID_PROP).as_deref()
                == Some(&dest_pool_guid)
            && read_local_zfs_prop(&target_ds, RESTORE_SNAP_GUID_PROP).as_deref()
                == Some(&snap_guid.to_string())
            && read_local_zfs_prop(&target_ds, RESTORE_TARGET_PROP).as_deref() == Some(&target_ds)
    };
    let register = || -> std::result::Result<(), Refusal> {
        verify_live_encrypted_destination(&target_ds, dest_pool)?;
        let mounted = storage::run(
            "mount-failed",
            "zfs",
            &["get", "-H", "-o", "value", "mounted", &target_ds],
        )?;
        if mounted.trim() != "yes" {
            storage::run("mount-failed", "zfs", &["mount", &target_ds])?;
        }
        verify_mount_source(&mountpoint, &target_ds)?;
        state.update_durable(|d| {
            let pool = d
                .pools
                .iter_mut()
                .find(|p| {
                    p.name == dest_pool
                        && p.kind == PoolKind::Zfs
                        && p.encrypted
                        && p.pool_guid == dest_pool_guid
                })
                .ok_or_else(|| Refusal("pool-mismatch", "managed restore pool changed".into()))?;
            if storage::pool_crypto::zfs_pool_guid(dest_pool)? != dest_pool_guid
                || !identity_matches()
            {
                return Err(Refusal(
                    "pool-mismatch",
                    "published restore identity changed".into(),
                ));
            }
            if !pool.datasets.contains(&target_ds) {
                pool.datasets.push(target_ds.clone());
            }
            Ok(())
        })
    };

    // Authoritative listing: fail closed on lookup error, never treat error as absence.
    let existing = zfs(&["list", "-H", "-r", "-o", "name", dest_pool]).map_err(|_| {
        Refusal(
            "command-failed",
            format!("unable to list datasets on destination pool {dest_pool}"),
        )
    })?;
    if existing.lines().any(|l| l.trim() == target_ds) {
        if !dest_pool_record.datasets.contains(&target_ds) && identity_matches() {
            register()?;
            let backup_ks = zfs(&["get", "-H", "-o", "value", "keystatus", replica_dataset])
                .unwrap_or_default();
            let backup_mounted =
                zfs(&["get", "-H", "-o", "value", "mounted", replica_dataset]).unwrap_or_default();
            return Ok(serde_json::json!({
                "restored": true,
                "reconciled": true,
                "dataset": target_ds,
                "mountpoint": mountpoint,
                "snapshotGuid": snap_guid,
                "backupKeystatus": backup_ks,
                "backupMounted": backup_mounted,
            }));
        }
        return Err(Refusal(
            "already-exists",
            format!("{target_ds} already exists"),
        ));
    }

    let mut nonce_bytes = [0u8; 12];
    getrandom::fill(&mut nonce_bytes).map_err(|e| Refusal("internal", e.to_string()))?;
    let nonce: String = nonce_bytes.iter().map(|b| format!("{b:02x}")).collect();
    let staging_ds = format!("{dest_pool}/.enzimos-restore-{nonce}");
    let staging_snap = format!("{staging_ds}@{snapshot_name}");
    let staging_mnt = format!("/run/enzimos-server/restore-{nonce}");
    let temp_dest_ds = format!("{dest_pool}/.enzimos-dest-{nonce}");
    let temp_dest_mnt = format!("/run/enzimos-server/dest-{nonce}");

    // Prove staging_ds does not exist BEFORE spawning receive.
    if zfs_dataset_exists(&staging_ds)? {
        return Err(Refusal(
            "already-exists",
            format!("staging dataset {staging_ds} already exists"),
        ));
    }

    let cleanup_staging = |attempted_receive: bool| -> std::result::Result<(), Refusal> {
        if !attempted_receive {
            let _ = std::fs::remove_dir(&staging_mnt);
            return Ok(());
        }
        // Fail closed on inspection errors: never treat a failed probe as absence.
        if !zfs_dataset_exists(&staging_ds)? {
            let _ = std::fs::remove_dir(&staging_mnt);
            return Ok(());
        }
        // Verify explicit ownership property stamped by THIS receive before destroying.
        if read_local_zfs_prop(&staging_ds, RESTORE_OWNER_PROP).as_deref() != Some(nonce.as_str()) {
            return Err(Refusal(
                "restore-failed",
                format!("refusing to destroy staging dataset {staging_ds}: ownership tag mismatch"),
            ));
        }
        let mut first_err: Option<Refusal> = None;
        match storage::run(
            "restore-failed",
            "zfs",
            &["get", "-H", "-o", "value", "mounted", &staging_ds],
        ) {
            Ok(v) if v.trim() == "yes" => {
                if let Err(e) = storage::run("restore-failed", "zfs", &["unmount", &staging_ds]) {
                    first_err.get_or_insert(e);
                }
            }
            Ok(_) => {}
            Err(e) => {
                first_err.get_or_insert(e);
            }
        }
        match storage::run(
            "restore-failed",
            "zfs",
            &["get", "-H", "-o", "value", "keystatus", &staging_ds],
        ) {
            Ok(v) if v.trim() == "available" => {
                if let Err(e) = storage::run("restore-failed", "zfs", &["unload-key", &staging_ds])
                {
                    first_err.get_or_insert(e);
                }
            }
            Ok(_) => {}
            Err(e) => {
                first_err.get_or_insert(e);
            }
        }
        // Destroy strictly the owned snapshot and owned staging dataset (never recursive).
        match zfs_dataset_exists(&staging_snap) {
            Ok(true) => {
                if let Err(e) = storage::run("restore-failed", "zfs", &["destroy", &staging_snap]) {
                    first_err.get_or_insert(e);
                }
            }
            Ok(false) => {}
            Err(e) => {
                first_err.get_or_insert(e);
            }
        }
        if let Err(e) = storage::run("restore-failed", "zfs", &["destroy", &staging_ds]) {
            first_err.get_or_insert(e);
        }
        let _ = std::fs::remove_dir(&staging_mnt);
        if let Some(e) = first_err {
            return Err(e);
        }
        // Authoritatively verify staging absence before allowing promotion.
        if zfs_dataset_exists(&staging_ds)? {
            return Err(Refusal(
                "restore-failed",
                format!("staging dataset {staging_ds} still exists after cleanup"),
            ));
        }
        Ok(())
    };

    let cleanup_temp_dest = || {
        if read_local_zfs_prop(&temp_dest_ds, RESTORE_OWNER_PROP).as_deref() != Some(&nonce) {
            return;
        }
        let _ = storage::try_run("zfs", &["unmount", &temp_dest_ds]);
        let _ = storage::try_run("zfs", &["destroy", &temp_dest_ds]);
        let _ = std::fs::remove_dir(&temp_dest_mnt);
    };

    // Create private temporary destination dataset (inherits dest_pool's encryption),
    // stamp reconciliation identity properties, verify its live encryption root,
    // and mount it under a private nonce path until copy and staging cleanup succeed.
    std::fs::create_dir_all(&temp_dest_mnt).map_err(|e| Refusal("internal", e.to_string()))?;
    storage::run(
        "command-failed",
        "zfs",
        &[
            "create",
            "-o",
            "canmount=noauto",
            "-o",
            &format!("mountpoint={temp_dest_mnt}"),
            "-o",
            &format!("{RESTORE_OWNER_PROP}={nonce}"),
            "-o",
            &format!("{RESTORE_TARGET_PROP}={target_ds}"),
            "-o",
            &format!("{RESTORE_POOL_GUID_PROP}={dest_pool_guid}"),
            "-o",
            &format!("{RESTORE_SNAP_GUID_PROP}={snap_guid}"),
            &temp_dest_ds,
        ],
    )?;
    if let Err(e) = verify_live_encrypted_destination(&temp_dest_ds, dest_pool)
        .and_then(|()| storage::run("mount-failed", "zfs", &["mount", &temp_dest_ds]).map(|_| ()))
        .and_then(|()| verify_mount_source(&temp_dest_mnt, &temp_dest_ds))
    {
        cleanup_temp_dest();
        return Err(e);
    }

    let mut attempted_receive = false;
    let copy_res = (|| -> std::result::Result<(), Refusal> {
        std::fs::create_dir_all(&staging_mnt).map_err(|e| Refusal("internal", e.to_string()))?;
        let mut send = Command::new("/usr/bin/zfs")
            .args(["send", "-w", &source_snap])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| Refusal("command-failed", e.to_string()))?;
        let send_out = send
            .stdout
            .take()
            .ok_or_else(|| Refusal("command-failed", "zfs send stdout missing".into()))?;
        attempted_receive = true;
        let recv = Command::new("/usr/bin/zfs")
            .args([
                "receive",
                "-u",
                "-o",
                "keylocation=prompt",
                "-o",
                "canmount=noauto",
                "-o",
                &format!("mountpoint={staging_mnt}"),
                "-o",
                "readonly=on",
                "-o",
                "exec=off",
                "-o",
                "devices=off",
                "-o",
                "setuid=off",
                "-o",
                &format!("{RESTORE_OWNER_PROP}={nonce}"),
                &staging_ds,
            ])
            .stdin(Stdio::from(send_out))
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .output()
            .map_err(|e| Refusal("command-failed", e.to_string()))?;
        let send_status = send
            .wait_with_output()
            .map_err(|e| Refusal("command-failed", e.to_string()))?;
        if !send_status.status.success() || !recv.status.success() {
            return Err(Refusal(
                "restore-failed",
                "isolated raw send/receive into read-only staging failed".into(),
            ));
        }

        // Verify the received snapshot GUID matches the pinned source snapshot GUID.
        let received_guid = snapshot_guid(&staging_snap).map_err(|_| {
            Refusal(
                "restore-failed",
                "unable to read received staging snapshot GUID".into(),
            )
        })?;
        if received_guid != snap_guid {
            return Err(Refusal(
                "restore-failed",
                format!("received snapshot GUID {received_guid} != expected {snap_guid}"),
            ));
        }

        // Load key ONLY into the nonce-owned read-only staging dataset and verify mount source.
        run_with_raw_key("zfs", &["load-key", &staging_ds], &raw_key)?;
        storage::run("mount-failed", "zfs", &["mount", &staging_ds])?;
        verify_mount_source(&staging_mnt, &staging_ds)?;

        verify_live_encrypted_destination(&temp_dest_ds, dest_pool)?;
        verify_mount_source(&temp_dest_mnt, &temp_dest_ds)?;
        storage::run(
            "restore-failed",
            "rsync",
            &[
                "-aHAX",
                "--numeric-ids",
                &format!("{staging_mnt}/"),
                &format!("{temp_dest_mnt}/"),
            ],
        )?;
        let _ = storage::try_run("sync", &[]);
        Ok(())
    })();

    let cleanup_res = cleanup_staging(attempted_receive);

    match (copy_res, cleanup_res) {
        (Err(copy_err), Err(clean_err)) => {
            cleanup_temp_dest();
            return Err(Refusal(
                copy_err.0,
                format!(
                    "{}; staging cleanup also failed: {}",
                    copy_err.1, clean_err.1
                ),
            ));
        }
        (Err(e), Ok(())) => {
            cleanup_temp_dest();
            return Err(e);
        }
        (Ok(()), Err(e)) => {
            cleanup_temp_dest();
            return Err(e);
        }
        (Ok(()), Ok(())) => {}
    }

    // Configure the final mountpoint BEFORE atomic `zfs rename` so even a power
    // loss immediately after rename never leaves `<target_ds>` with a `/run` mountpoint.
    if let Err(e) = (|| -> std::result::Result<(), Refusal> {
        storage::run("mount-failed", "zfs", &["unmount", &temp_dest_ds])?;
        let _ = std::fs::remove_dir(&temp_dest_mnt);
        // A rename preserves the dataset GUID, while a replacement at the same path does not.
        let dataset_guid = snapshot_guid(&temp_dest_ds)
            .map_err(|_| Refusal("restore-failed", "missing destination dataset GUID".into()))?;
        storage::run(
            "restore-failed",
            "zfs",
            &[
                "set",
                &format!("{RESTORE_DATASET_GUID_PROP}={dataset_guid}"),
                &temp_dest_ds,
            ],
        )?;
        storage::run(
            "mount-failed",
            "zfs",
            &["set", &format!("mountpoint={mountpoint}"), &temp_dest_ds],
        )?;
        storage::run(
            "restore-failed",
            "zfs",
            &["rename", &temp_dest_ds, &target_ds],
        )?;
        Ok(())
    })() {
        cleanup_temp_dest();
        return Err(e);
    }
    #[cfg(feature = "test-failpoints")]
    if std::fs::remove_file("/run/enzimos-server/exit-after-restore-rename").is_ok() {
        std::process::exit(75);
    }
    register()?;

    // Verify backup dataset remains untouched (keystatus=unavailable, mounted=no).
    let backup_ks =
        zfs(&["get", "-H", "-o", "value", "keystatus", replica_dataset]).unwrap_or_default();
    let backup_mounted =
        zfs(&["get", "-H", "-o", "value", "mounted", replica_dataset]).unwrap_or_default();
    if backup_ks != "unavailable" || backup_mounted != "no" {
        return Err(Refusal(
            "isolation-violated",
            "backup dataset keystatus or mount state changed unexpectedly".into(),
        ));
    }

    Ok(serde_json::json!({
        "restored": true,
        "dataset": target_ds,
        "mountpoint": mountpoint,
        "snapshotGuid": snap_guid,
        "backupKeystatus": backup_ks,
        "backupMounted": backup_mounted,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_plan_goes_on_when_the_size_limit_changes() {
        let plan = Source {
            dataset: "tank/docs".into(),
            pool_guid: 1,
            dataset_guid: 2,
            raw: true,
            quota: 8 * GIB,
        };
        let runs = |live: Source, creating| {
            let space = Space {
                size: 100 * GIB,
                free: 60 * GIB,
                available: 50 * GIB,
                quota: live.quota,
                used: 5 * GIB,
            };
            plan.still(live, space)
                .is_some_and(|s| Limits::default().check(s, 9, &[], creating).is_ok())
        };
        let with = |quota| Source {
            quota,
            ..plan.clone()
        };
        for limit in [8 * GIB, 20 * GIB, 0] {
            assert!(runs(with(limit), true));
        }
        // It is nearly full.
        assert!(!runs(with(6 * GIB), true));
        let other = Source {
            dataset_guid: 3,
            ..plan.clone()
        };
        assert!(!runs(other, false));
        let plain = Source {
            raw: false,
            ..plan.clone()
        };
        assert!(!runs(plain, false));
    }
    #[test]
    fn resume_is_scoped_to_the_pinned_lineage_and_mode() {
        let t = Transfer {
            id: "a".repeat(32),
            generation: "b".repeat(32),
            base: Some(10),
            end: 15,
            created: 9,
            recovery_envelope: None,
        };
        let name = "tank/data@replica-a";
        let decoded = "     fromguid: 10
     toguid: 15
     object: 1
     offset: 0
     bytes: 131072
     toname: 'tank/data@replica-a'
     rawok";
        assert!(token_fields(decoded, name, &t, true).is_ok());
        let plain = decoded.strip_suffix("     rawok").unwrap();
        assert!(token_fields(plain, name, &t, false).is_ok());
        assert!(token_fields(decoded, name, &t, false).is_err());
        assert!(token_fields(decoded, "other/data@replica-a", &t, true).is_err());
        for invalid in [
            decoded.replace(": 15", ": 16"),
            decoded.replace(": 10", ": 11"),
            decoded.replace("'", ""),
            decoded.replace("bytes: 131072", "bytes: 0"),
            format!("{decoded}\ntoguid: 15"),
            format!("{decoded}\nrawok"),
            format!("{decoded}\nsavedok"),
            format!("{decoded}\nembedok"),
            format!("{decoded}\nunknown: 1"),
        ] {
            assert!(token_fields(&invalid, name, &t, true).is_err());
        }
    }
    #[test]
    fn raw_receives_pin_and_verify_keylocation() {
        let raw_args = receive_args("tank/.enzimos-replica-a/history", true);
        assert!(
            raw_args
                .windows(2)
                .any(|w| w == ["-o", "keylocation=prompt"])
        );
        let plain_args = receive_args("tank/.enzimos-replica-a/history", false);
        assert!(!plain_args.iter().any(|a| a.starts_with("keylocation=")));

        let base = "type\tfilesystem\ncanmount\toff\nmountpoint\tnone\nreadonly\ton\nsharenfs\toff\nsharesmb\toff\nexec\toff\ndevices\toff\nsetuid\toff\nmounted\tno\n";
        let prompt =
            format!("{base}keylocation\tprompt\nencryption\taes-256-gcm\nkeystatus\tunavailable\n");
        let prompt_available =
            format!("{base}keylocation\tprompt\nencryption\taes-256-gcm\nkeystatus\tavailable\n");
        let prompt_plain = format!("{base}keylocation\tprompt\nencryption\toff\nkeystatus\tnone\n");
        let none = format!("{base}keylocation\tnone\nencryption\toff\nkeystatus\tnone\n");
        let file = format!(
            "{base}keylocation\tfile:///etc/key\nencryption\taes-256-gcm\nkeystatus\tunavailable\n"
        );
        assert!(check_properties(&prompt, Some(true)).is_ok());
        assert!(check_properties(&prompt_available, Some(true)).is_err());
        assert!(check_properties(&prompt_plain, Some(true)).is_err());
        assert!(check_properties(&none, Some(true)).is_err());
        assert!(check_properties(&file, Some(true)).is_err());
        assert!(check_properties(&none, Some(false)).is_ok());
        assert!(check_properties(&prompt, Some(false)).is_err());
        assert!(check_properties(&none, None).is_ok());
    }

    #[test]
    fn only_a_local_property_can_prove_staging_ownership() {
        assert_eq!(local_restore_property("nonce\tlocal\n"), Some("nonce"));
        for output in [
            "nonce\treceived",
            "nonce\tinherited from tank",
            "-\t-",
            "-\tlocal",
            "nonce",
            "nonce\tlocal\nother\tlocal",
        ] {
            assert_eq!(local_restore_property(output), None);
        }
    }

    #[test]
    fn live_encrypted_destination_refuses_plaintext_and_locked_roots() {
        assert!(check_live_encrypted_destination("aes-256-gcm", "enctank", "available").is_ok());
        assert_eq!(
            check_live_encrypted_destination("off", "-", "none")
                .unwrap_err()
                .0,
            "encryption-required"
        );
        assert_eq!(
            check_live_encrypted_destination("aes-256-gcm", "enctank", "unavailable")
                .unwrap_err()
                .0,
            "pool-locked"
        );
    }
}
