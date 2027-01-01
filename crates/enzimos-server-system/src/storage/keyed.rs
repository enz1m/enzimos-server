//! Encrypted pools of a server like this one that this server doesn't know, such as after its
//! system disk was replaced. Their recovery key opens them. Until the import is confirmed they are
//! only opened read-only.

use enzimos_server_protocol::{DiskRole, ImportCandidate, ImportKind, StorageDisk};
use serde_json::{Value, json};

use super::adopt::{self, FoundBtrfs, ZfsMembers};
use super::encryption::{LockedString, PENDING_SECRETS};
use super::pool_crypto::{self, PendingMappings};
use super::state::{Durable, LuksMember, Runtime, StateFiles};
use super::{import, inventory, param_str, run, try_run};
use crate::operation::Refusal;
use crate::query::Query;

/// The import candidate for encrypted disks: which pools are on them is only known with the key.
const DISKS: &str = "encrypted-disks";

/// The encrypted whole disks that nothing here uses. This server encrypts whole disks.
pub fn unknown_disks(inventory: &[StorageDisk]) -> Vec<String> {
    let encrypted = |d: &&StorageDisk| matches!(&d.role, DiskRole::Unknown { reason } if reason == inventory::ENCRYPTED);
    if !inventory.iter().any(|d| encrypted(&d)) {
        return Vec::new();
    }
    let kinds = inventory::devices();
    inventory
        .iter()
        .filter(encrypted)
        .filter(|d| kinds.get(&d.disk.name).is_some_and(|k| k == "crypto_LUKS"))
        .map(|d| d.disk.id.clone())
        .collect()
}

pub fn candidate(unknown: &[String], runtime: &Runtime) -> Option<ImportCandidate> {
    let used = |id: &String| members(runtime).any(|m| m.id == *id);
    let disks: Vec<String> = unknown.iter().filter(|id| !used(id)).cloned().collect();
    (!disks.is_empty()).then(|| ImportCandidate {
        id: DISKS.into(),
        kind: ImportKind::EncryptedDisks,
        name: String::new(),
        import_name: String::new(),
        disks,
        untouched_disks: Vec::new(),
        importable: false,
        notes: Vec::new(),
        imported: false,
        shares: Vec::new(),
        missing: Vec::new(),
        encrypted: false,
        unlocked: String::new(),
        locked_datasets: Vec::new(),
        adoptable: false,
        adopt_refused: String::new(),
        other_system: None,
        recovery_key: true,
    })
}

fn members(runtime: &Runtime) -> impl Iterator<Item = &LuksMember> {
    let unlocked = runtime.imports.iter().filter_map(|i| i.unlocked.as_ref());
    unlocked.flat_map(|f| &f.luks)
}

/// A Btrfs file system on unlocked disks. Those opened for it are locked again when this goes.
pub struct Unlocked {
    pub found: FoundBtrfs,
    opened: PendingMappings,
}

impl Unlocked {
    pub fn keep_open(mut self) -> FoundBtrfs {
        self.opened.0.clear();
        std::mem::take(&mut self.found)
    }
}

fn mapper(member: &LuksMember) -> String {
    format!("/dev/mapper/{}", member.mapper)
}

/// Unlocks the encrypted disks that `secret` opens, read-only, and finds the file system on them:
/// the one of the candidate `id` if it names one.
pub fn look(
    runtime: &Runtime,
    inventory: &[StorageDisk],
    id: &str,
    secret: &LockedString,
) -> Result<Unlocked, Refusal> {
    let active = runtime.imports.iter().find(|i| i.id == id);
    let known: Vec<LuksMember> = match active.and_then(|a| a.unlocked.as_ref()) {
        Some(found) => found.luks.clone(),
        None => {
            let unknown = unknown_disks(inventory);
            let used: Vec<&LuksMember> = members(runtime).collect();
            inventory
                .iter()
                .filter(|d| unknown.contains(&d.disk.id) && !d.by_id.is_empty())
                .filter(|d| !used.iter().any(|m| m.id == d.disk.id))
                .filter_map(|d| {
                    let uuid = try_run("cryptsetup", &["luksUUID", &d.by_id])?;
                    Some(LuksMember {
                        id: d.disk.id.clone(),
                        by_id: d.by_id.clone(),
                        luks_uuid: uuid.trim().to_owned(),
                        mapper: format!("enzimos-look-{}", d.disk.name),
                    })
                })
                .collect()
        }
    };
    let mut opened = PendingMappings::default();
    let mut unlocked = Vec::new();
    for member in known {
        let before = pool_crypto::is_open(&member);
        match pool_crypto::open_to_read(&member, secret) {
            Ok(()) => {
                if !before {
                    opened.0.push(member.mapper.clone());
                }
                unlocked.push(member);
            }
            Err(e) if e.0 == "authentication-failed" => {}
            Err(e) => return Err(e),
        }
    }
    if unlocked.is_empty() {
        return Err(Refusal(
            "authentication-failed",
            "the recovery key or passphrase opens none of these disks".into(),
        ));
    }
    // Those that the key also opens but are of another pool are locked again when this returns.
    let wanted = id.strip_prefix("btrfs-");
    let found = on(&unlocked)?
        .into_iter()
        .find(|f| wanted.is_none_or(|uuid| f.uuid == uuid));
    let found = found.ok_or_else(|| {
        Refusal(
            "import-refused-no-pool",
            "the disks that the key opens hold no Btrfs pool".into(),
        )
    })?;
    let mut own = PendingMappings::default();
    (own.0, opened.0) = std::mem::take(&mut opened.0)
        .into_iter()
        .partition(|mapper| found.luks.iter().any(|m| m.mapper == *mapper));
    Ok(Unlocked { found, opened: own })
}

/// The file systems on unlocked disks.
fn on(unlocked: &[LuksMember]) -> Result<Vec<FoundBtrfs>, Refusal> {
    let _ = try_run("udevadm", &["settle"]);
    let kernel = |device: &str| std::fs::canonicalize(device).ok();
    let shown = run("command-failed", "btrfs", &["filesystem", "show", "--raw"])?;
    let mut all = Vec::new();
    for (uuid, label, total, devices) in adopt::parse_show(&shown) {
        let luks: Option<Vec<LuksMember>> = devices
            .iter()
            .map(|device| {
                let same = |m: &&LuksMember| kernel(&mapper(m)) == kernel(device);
                unlocked.iter().find(same).cloned()
            })
            .collect();
        let Some(luks) = luks.filter(|l| !l.is_empty()) else {
            continue;
        };
        let mut found = FoundBtrfs {
            uuid,
            label,
            total,
            devices: luks.iter().map(|m| (m.id.clone(), mapper(m))).collect(),
            refused: String::new(),
            luks,
        };
        found.refused = adopt::why_not(&found).to_owned();
        all.push(found);
    }
    Ok(all)
}

/// Unlocks the disks of a pool that becomes one of this server, as `name`.
pub fn open_for_use(
    found: &FoundBtrfs,
    name: &str,
    secret: &LockedString,
) -> Result<Unlocked, Refusal> {
    let mut opened = PendingMappings::default();
    let mut found = found.clone();
    for member in &mut found.luks {
        member.mapper = pool_crypto::mapper_name(name, &member.luks_uuid);
        opened.attach(member, &|m| pool_crypto::open_member(m, secret))?;
    }
    let _ = try_run("udevadm", &["settle"]);
    found.devices = found
        .luks
        .iter()
        .map(|m| (m.id.clone(), mapper(m)))
        .collect();
    Ok(Unlocked { found, opened })
}

/// Checks the recovery key of a ZFS pool that isn't imported. Without a key: whether the pool can
/// be used without one.
pub(super) fn check_zfs(
    guid: &str,
    members: &ZfsMembers,
    secret: Option<&LockedString>,
) -> Result<(), Refusal> {
    let pool = adopt::Glimpse::of(guid, members)?;
    if let Some(secret) = secret {
        return pool_crypto::check_recovery_key(&pool.0, secret);
    }
    if pool_crypto::has_recovery_key(&pool.0)? {
        return Err(needs_key());
    }
    if adopt::has_locked(&pool.0)? {
        return Err(adopt::why(adopt::ENCRYPTED));
    }
    Ok(())
}

pub fn needs_key() -> Refusal {
    Refusal(
        "import-key-needed",
        "the pool is encrypted; enter its recovery key".into(),
    )
}

fn part<'a>(from: &'a Value, key: &str) -> &'a str {
    from[key].as_str().unwrap_or_default()
}

/// The key a request names, which stays held for the change itself.
pub fn peek(params: &Value) -> Result<Option<LockedString>, Refusal> {
    let Some(id) = params["prepId"].as_str() else {
        return Ok(None);
    };
    PENDING_SECRETS
        .peek(id, part(params, "prepActor"), part(params, "prepSession"))
        .map(Some)
}

pub fn take(plan: &Value) -> Result<Option<LockedString>, Refusal> {
    let Some(id) = plan["prepId"].as_str() else {
        return Ok(None);
    };
    PENDING_SECRETS
        .consume(id, part(plan, "prepActor"), part(plan, "prepSession"))
        .map(|held| Some(held.recovery_key))
}

/// What a plan keeps of the key: where it is held.
pub fn note(params: &Value, plan: &mut Value) {
    for key in ["prepId", "prepActor", "prepSession"] {
        plan[key] = params[key].clone();
    }
}

/// `import-key`: `{candidate, recoveryKey, actor, sessionId}`. Finds the pool that the key opens,
/// and holds the key in memory for its import.
pub struct ImportKey {
    pub state: StateFiles,
}

impl Query for ImportKey {
    fn name(&self) -> &'static str {
        "import-key"
    }

    fn run(&self, params: &Value) -> Result<Value, Refusal> {
        let id = param_str(params, "candidate")?;
        let actor = param_str(params, "actor")?;
        let session = param_str(params, "sessionId")?;
        let secret = pool_crypto::key_or_passphrase(param_str(params, "recoveryKey")?)?;
        let durable = self.state.durable_checked()?;
        let mut found = self.open(&durable, id, &secret)?;
        found.recovery_key = true;
        let prep = PENDING_SECRETS.hold(actor, session, secret, None)?;
        Ok(json!({ "prepId": prep, "candidate": found }))
    }
}

impl ImportKey {
    fn open(
        &self,
        durable: &Durable,
        id: &str,
        secret: &LockedString,
    ) -> Result<ImportCandidate, Refusal> {
        let runtime = self.state.runtime();
        let inventory = inventory::gather(durable)?;
        let mut scan = import::scan(durable, &inventory);
        let mut wanted = id.to_owned();
        let mut unlocked = None;
        if let Some(guid) = id.strip_prefix("zfs-") {
            match runtime.imports.iter().find(|i| i.id == id) {
                Some(active) => pool_crypto::check_recovery_key(&active.zfs_pool, secret)?,
                None => check_zfs(guid, &adopt::zfs_members(guid)?.0, Some(secret))?,
            }
        } else {
            let opened = look(&runtime, &inventory, id, secret)?;
            wanted = format!("btrfs-{}", opened.found.uuid);
            scan.btrfs.push(opened.found.clone());
            unlocked = Some(opened);
        }
        let all = import::candidates(&inventory, &runtime, &scan);
        drop(unlocked);
        all.into_iter()
            .find(|c| c.id == wanted)
            .ok_or_else(|| Refusal("not-found", format!("nothing to import named {id}")))
    }
}
