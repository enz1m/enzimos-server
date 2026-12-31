//! Member encryption sits below every Smart PV, including cache and parity legs.
//! Only wrapped keys cross the intent boundary. A rotation changes LUKS slots,
//! never the volume keys or any of the higher-level filesystem identities.
use super::{
    Member, Result, Store, invalid, journal::Journal, kept_key, linux::command, require,
    unavailable,
};
use crate::storage::silent::gone;
use crate::storage::{
    encryption::{self as b18, LockedKey32, RecoveryEnvelope},
    erase,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
    sync::{LazyLock, Mutex},
};

const OFFSET: u64 = 16 << 20;
const TOKEN: &str = "enzimos-smart-v1";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Container {
    pub uuid: String,
    pub offset_bytes: u64,
}

impl Container {
    pub(super) fn new() -> Result<Self> {
        Ok(Self {
            uuid: super::provision::guid()?,
            offset_bytes: OFFSET,
        })
    }
    pub(super) fn validate(&self) -> Result<()> {
        require(
            super::records::guid(&self.uuid) && self.offset_bytes == OFFSET,
            "invalid Smart LUKS2 geometry",
        )
    }
    fn name(&self) -> String {
        format!("ezcrypt-{}", self.uuid)
    }
    pub(super) fn path(&self) -> String {
        format!("/dev/mapper/{}", self.name())
    }
}

pub(super) fn raw(m: &Member) -> String {
    format!("/dev/disk/by-partuuid/{}", m.data_guid)
}
fn container(m: &Member) -> Result<&Container> {
    m.luks
        .as_ref()
        .ok_or_else(|| invalid("missing LUKS identity"))
}
fn header(m: &Member) -> Result<Value> {
    let c = container(m)?;
    c.validate()?;
    let dev = raw(m);
    erase::verify_partition(&dev, &m.connected_disk()?.by_id, 2)?;
    require(
        command("cryptsetup", &["luksUUID", &dev])?.trim() == c.uuid,
        "LUKS UUID changed",
    )?;
    let info: Value = serde_json::from_str(&command(
        "cryptsetup",
        &["luksDump", "--dump-json-metadata", &dev],
    )?)
    .map_err(invalid)?;
    let segment = &info["segments"]["0"];
    require(
        info["segments"].as_object().is_some_and(|s| s.len() == 1)
            && segment["type"] == "crypt"
            && segment["offset"]
                .as_str()
                .and_then(|n| n.parse::<u64>().ok())
                == Some(c.offset_bytes)
            && segment["encryption"] == "aes-xts-plain64"
            && segment["sector_size"] == 4096,
        "unexpected LUKS2 data geometry",
    )?;
    Ok(info)
}

pub(super) fn verify_mapper(m: &Member) -> Result<()> {
    let Some(c) = &m.luks else { return Ok(()) };
    let partition = erase::verify_partition(&raw(m), &m.connected_disk()?.by_id, 2)?;
    erase::verify_mapper(&c.path(), &partition)?;
    verify_name(c)
}

/// Whether the mapper with this container's name belongs to it.
fn verify_name(c: &Container) -> Result<()> {
    let uuid = command(
        "dmsetup",
        &["info", "-c", "--noheadings", "-o", "uuid", &c.path()],
    )?;
    require(
        uuid.trim() == format!("CRYPT-LUKS2-{}-{}", c.uuid.replace('-', ""), c.name()),
        "unexpected Smart crypt mapper",
    )
}
/// Whether the only device below this mapping no longer exists.
fn device_gone(sys: &Path, dm: &str) -> Result<bool> {
    let below = entries(&sys.join("block").join(dm).join("slaves"))?;
    Ok(below.len() == 1
        && !sys
            .join("class/block")
            .join(&below[0])
            .try_exists()
            .map_err(unavailable)?)
}
fn entries(dir: &Path) -> Result<Vec<String>> {
    std::fs::read_dir(dir)
        .map_err(unavailable)?
        .map(|e| Ok(e.map_err(unavailable)?.file_name().to_string_lossy().into()))
        .collect()
}
/// The kernel name of this disk's mapping if its device was pulled.
fn left_behind(m: &Member) -> Result<Option<String>> {
    let Some(c) = &m.luks else { return Ok(None) };
    if !Path::new(&c.path()).try_exists().map_err(unavailable)? {
        return Ok(None);
    }
    verify_name(c)?;
    let dm = std::fs::canonicalize(c.path()).map_err(unavailable)?;
    let dm = dm
        .file_name()
        .ok_or_else(|| invalid("unparseable crypt mapper"))?
        .to_string_lossy()
        .into_owned();
    Ok(device_gone(Path::new("/sys"), &dm)?.then_some(dm))
}
pub(super) fn is_left_behind(m: &Member) -> bool {
    left_behind(m).is_ok_and(|dm| dm.is_some())
}
/// Closes the mapping of a pulled disk once nothing uses it. The caller has
/// verified the header of the disk that is connected now.
fn close_left_behind(m: &Member) -> Result<()> {
    let Some(dm) = left_behind(m)? else {
        return Ok(());
    };
    let c = container(m)?;
    // Mounts, arrays and volumes on top all keep it open.
    let open = command(
        "dmsetup",
        &["info", "-c", "--noheadings", "-o", "open", &c.path()],
    )?;
    let holders = entries(&Path::new("/sys/block").join(dm).join("holders"))?;
    if open.trim() != "0" || !holders.is_empty() {
        return Err(unavailable(format!(
            "{} is still in use after its disk was pulled",
            c.path()
        )));
    }
    command("cryptsetup", &["close", &c.name()])?;
    tracing::info!(mapper = %c.name(), "closed the mapping of a pulled disk");
    Ok(())
}
/// Remove a mapper whose disk went away underneath it.
pub(super) fn discard_stale(m: &Member) -> Result<()> {
    if let Some(c) = &m.luks
        && Path::new(&c.path()).try_exists().map_err(unavailable)?
    {
        command("cryptsetup", &["close", &c.name()])?;
    }
    Ok(())
}
pub(super) fn close(m: &Member) -> Result<()> {
    close_mapper(m, true)
}
/// For a disk that was never joined. It may have been pulled and plugged in
/// again, and the mapper then still belongs to the device that is gone.
pub(super) fn close_cancelled(m: &Member) -> Result<()> {
    close_mapper(m, false)
}
fn close_mapper(m: &Member, same_disk: bool) -> Result<()> {
    if let Some(c) = &m.luks
        && Path::new(&c.path()).try_exists().map_err(unavailable)?
    {
        if same_disk && (!gone(&m.disk.by_id) || super::absence::attached(m)) {
            verify_mapper(m)?;
        } else {
            // Nothing can be read from a disk that was pulled.
            verify_name(c)?;
        }
        command("cryptsetup", &["close", &c.name()])?;
        require(
            !Path::new(&c.path()).try_exists().map_err(unavailable)?,
            "crypt mapper still open",
        )?;
    }
    Ok(())
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Generation {
    envelope: RecoveryEnvelope,
    sealed: Option<String>,
}

fn ids(pool: &str) -> Result<(String, String)> {
    require(crate::operation::valid_id(pool), "invalid Smart Pool ID")?;
    let (a, b) = pool.split_at(16);
    Ok((
        u64::from_str_radix(a, 16).map_err(invalid)?.to_string(),
        u64::from_str_radix(b, 16).map_err(invalid)?.to_string(),
    ))
}
fn credential_name(pool: &str, n: u64) -> String {
    format!("smart-{pool}-{n}")
}
impl Generation {
    fn number(&self) -> u64 {
        self.envelope.key_generation
    }
    fn slot(&self) -> &'static str {
        if self.number() % 2 == 1 { "0" } else { "1" }
    }
    fn create(pool: &str, n: u64, secret: &str, tpm: bool) -> Result<(Self, LockedKey32)> {
        let (a, b) = ids(pool)?;
        let key = b18::generate_raw_key()?;
        let envelope = RecoveryEnvelope::wrap(&key, secret, &a, &b, n)?;
        let sealed = tpm
            .then(|| b18::seal_zfs_key_tpm(&credential_name(pool, n), &key))
            .transpose()?;
        let g = Self { envelope, sealed };
        require(
            *g.recover(pool, secret)? == *key,
            "recovery envelope did not verify",
        )?;
        if tpm {
            require(*g.tpm(pool)? == *key, "TPM verification failed")?;
        }
        Ok((g, key))
    }
    fn recover(&self, pool: &str, secret: &str) -> Result<LockedKey32> {
        let (a, b) = ids(pool)?;
        self.envelope.unwrap(secret, Some(&a), Some(&b))
    }
    fn tpm(&self, pool: &str) -> Result<LockedKey32> {
        let blob = self
            .sealed
            .as_ref()
            .ok_or_else(|| invalid("Smart Pool locked. Supply its recovery key"))?;
        b18::unseal_zfs_key_tpm(&credential_name(pool, self.number()), blob)
    }
    fn token(&self) -> Value {
        json!({"type":TOKEN,"keyslots":[self.slot()],"envelope":self.envelope})
    }
    fn ensure_token(&self, m: &Member) -> Result<()> {
        let dev = raw(m);
        let token = self.token();
        let slot = self.slot();
        if header(m)?["tokens"][slot].is_null() {
            b18::run_with_secret_bytes(
                "cryptsetup",
                &[
                    "token",
                    "import",
                    "--token-id",
                    slot,
                    "--json-file",
                    "-",
                    &dev,
                ],
                &serde_json::to_vec(&token).map_err(invalid)?,
            )?;
        }
        require(
            header(m)?["tokens"][slot] == token,
            "unexpected recovery token",
        )
    }
    fn test(&self, m: &Member, key: &LockedKey32) -> Result<()> {
        b18::run_with_secret_bytes(
            "cryptsetup",
            &[
                "open",
                "--test-passphrase",
                "--key-slot",
                self.slot(),
                "--key-file",
                "-",
                &raw(m),
            ],
            key.as_slice(),
        )?;
        Ok(())
    }
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Keys {
    active: Generation,
    pending: Option<Generation>,
    retiring: bool,
}
fn path(pool: &str) -> String {
    format!("pools/{pool}/encryption")
}
impl Keys {
    fn current(&self) -> &Generation {
        if self.retiring
            && let Some(n) = &self.pending
        {
            n
        } else {
            &self.active
        }
    }
    fn renew_tpm(&mut self, j: &Journal, pool: &str, key: &LockedKey32) -> Result<()> {
        // Leave manual-only pools and in-progress key rotations alone.
        let g = &mut self.active;
        if self.pending.is_some() || g.sealed.is_none() || g.tpm(pool).is_ok_and(|k| *k == **key) {
            return Ok(());
        }
        g.sealed = Some(b18::seal_zfs_key_tpm(
            &credential_name(pool, g.number()),
            key,
        )?);
        require(*g.tpm(pool)? == **key, "TPM verification failed")?;
        self.save(j, pool)
    }
    fn save(&self, j: &Journal, pool: &str) -> Result<()> {
        j.replace(&path(pool), self)
    }
    fn load(j: &Journal, pool: &str) -> Result<Self> {
        let k: Self = j.single(&path(pool))?;
        let (a, b) = ids(pool)?;
        for g in std::iter::once(&k.active).chain(k.pending.iter()) {
            g.envelope.validate()?;
            require(
                g.envelope.source_pool_guid == a && g.envelope.encryption_root_guid == b,
                "wrong Smart Pool envelope",
            )?;
        }
        require(
            match &k.pending {
                None => !k.retiring,
                Some(n) => {
                    k.active.number().checked_add(1) == Some(n.number())
                        && n.sealed.is_some() == k.active.sealed.is_some()
                }
            },
            "invalid rotation state",
        )?;
        Ok(k)
    }
}

// A recovery-only pool can enroll another disk for ten minutes after
// confirmation. The watcher drops expired locked pages even on idle hosts.
// Its own disks open for as long as the pool is open, see `kept_key`.
struct Ticket {
    generation: u64,
    expires: std::time::Instant,
    key: LockedKey32,
}
static MANUAL: LazyLock<Mutex<BTreeMap<String, Ticket>>> = LazyLock::new(Default::default);
pub(super) fn expire() {
    let now = std::time::Instant::now();
    let mut tickets = MANUAL.lock().unwrap_or_else(|e| e.into_inner());
    tickets.retain(|_, t| t.expires > now);
    let again = to_remove().clone();
    again.iter().for_each(|pool| remove_kept(pool));
}
fn remember(pool: &str, g: &Generation, key: &LockedKey32) -> Result<()> {
    let ticket = Ticket {
        generation: g.number(),
        expires: std::time::Instant::now() + std::time::Duration::from_secs(600),
        key: LockedKey32::from_slice(key.as_slice())?,
    };
    MANUAL
        .lock()
        .map_err(unavailable)?
        .insert(pool.into(), ticket);
    Ok(())
}
/// Pools whose kept key could not be removed yet. This and the kept keys only
/// change while `MANUAL` is locked.
static TO_REMOVE: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());
fn to_remove() -> std::sync::MutexGuard<'static, BTreeSet<String>> {
    TO_REMOVE.lock().unwrap_or_else(|e| e.into_inner())
}
/// Removes the key of a pool. The watcher tries again if that fails.
pub(super) fn forget(pool: &str) {
    let mut tickets = MANUAL.lock().unwrap_or_else(|e| e.into_inner());
    tickets.remove(pool);
    remove_kept(pool);
}
fn remove_kept(pool: &str) {
    let removed = kept_key::forget(pool);
    if removed.is_ok() {
        to_remove().remove(pool);
    } else {
        to_remove().insert(pool.to_owned());
    }
    if let Some(e) = super::news(pool, "kept key", &removed) {
        tracing::warn!(pool, %e, "key not removed from memory, trying again");
    }
}
/// Keeps the key that was entered once the pool's disks are on record and open,
/// and removes it once none of them is open or the pool has another key.
pub(super) fn watch_key(j: &Journal, pool: &str) -> Result<()> {
    let tickets = MANUAL.lock().unwrap_or_else(|e| e.into_inner());
    let ticket = tickets
        .get(pool)
        .filter(|t| t.expires > std::time::Instant::now());
    let kept = kept_key::generation(pool)?;
    if ticket.is_none() && kept.is_none() {
        return Ok(());
    }
    let current = Keys::load(j, pool)?.current().number();
    let mut open = false;
    for m in &recorded(j, pool)? {
        open = open || is_open(m)?;
    }
    if kept.is_some_and(|g| g != current) || ticket.is_none() && !open {
        remove_kept(pool);
    }
    if let Some(t) = ticket.filter(|t| t.generation == current && open && kept != Some(current)) {
        let done = kept_key::keep(pool, current, &t.key);
        if done.is_ok() {
            to_remove().remove(pool);
        } else {
            remove_kept(pool);
        }
        if let Some(e) = super::news(pool, "keep key", &done) {
            tracing::warn!(pool, %e, "a disk that leaves later needs the recovery key again");
        }
    }
    Ok(())
}
fn recorded(j: &Journal, pool: &str) -> Result<Vec<Member>> {
    let head: Option<super::store::Decision> = j.single(&super::store::head(pool))?;
    Ok(head.map(|h| h.required).unwrap_or_default())
}
/// Whether the disk that is connected now is open. A mapping that a pulled disk
/// left behind doesn't count.
fn is_open(m: &Member) -> Result<bool> {
    let Some(c) = &m.luks else { return Ok(false) };
    if !Path::new(&c.path()).try_exists().map_err(unavailable)? || is_left_behind(m) {
        return Ok(false);
    }
    match verify_mapper(m) {
        Ok(()) => Ok(true),
        Err(e) if e.0 == "disk-changed" => Ok(false),
        Err(e) => Err(e),
    }
}
/// The kept key. It only opens a recorded disk while another one is open.
fn reopening_key(
    j: &Journal,
    pool: &str,
    g: &Generation,
    wanted: &[Member],
    m: &Member,
) -> Result<Option<LockedKey32>> {
    let recorded = recorded(j, pool)?;
    let mut others = recorded.iter().filter(|o| *o != m && o.luks.is_some());
    if !wanted.iter().all(|m| recorded.contains(m)) || !others.any(|o| verify_mapper(o).is_ok()) {
        return Ok(None);
    }
    kept_key::kept(pool, g.number())
}
fn credential(pool: &str, g: &Generation) -> Result<LockedKey32> {
    if let Some(t) = MANUAL.lock().map_err(unavailable)?.get(pool)
        && t.generation == g.number()
        && t.expires > std::time::Instant::now()
    {
        return LockedKey32::from_slice(t.key.as_slice());
    }
    g.tpm(pool)
}

/// Pools whose last unlock failed although the key was right.
static NOT_OPENED: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());

pub(super) fn unlock_failed(pool: &str) -> bool {
    let pools = NOT_OPENED.lock().unwrap_or_else(|e| e.into_inner());
    pools.contains(pool)
}

pub(super) fn note_unlock(pool: &str, failed: bool) {
    let mut pools = NOT_OPENED.lock().unwrap_or_else(|e| e.into_inner());
    if failed {
        pools.insert(pool.to_owned());
    } else {
        pools.remove(pool);
    }
}

/// Whether this disk stays closed until someone enters the recovery key.
pub(super) fn needs_key(j: &Journal, pool: &str, m: &Member) -> Result<bool> {
    if m.luks.is_none() || verify_mapper(m).is_ok() {
        return Ok(false);
    }
    let keys = Keys::load(j, pool)?;
    let g = keys.current();
    if g.sealed.is_some() || entered(pool) == Some(g.number()) {
        return Ok(false);
    }
    let kept = reopening_key(j, pool, g, std::slice::from_ref(m), m);
    Ok(!matches!(kept, Ok(Some(_))))
}

/// The wrapped keys a disk carries for this pool, newest first. During a change
/// of the recovery key there are two.
fn carried(pool: &str, m: &Member) -> Result<Vec<Generation>> {
    let info = header(m)?;
    slots(&info)?;
    let (a, b) = ids(pool)?;
    let mut found = Vec::new();
    for slot in ["0", "1"] {
        let token = &info["tokens"][slot];
        if token.is_null() {
            continue;
        }
        let g = Generation {
            envelope: serde_json::from_value(token["envelope"].clone()).map_err(invalid)?,
            sealed: None,
        };
        g.envelope.validate()?;
        require(
            g.slot() == slot
                && g.token() == *token
                && g.envelope.source_pool_guid == a
                && g.envelope.encryption_root_guid == b,
            "unexpected recovery token",
        )?;
        found.push(g);
    }
    found.sort_by_key(|g| std::cmp::Reverse(g.number()));
    Ok(found)
}

/// Opens the disks of a pool this server does not know yet with its recovery
/// key. The key that opens all of them counts.
pub(super) fn unlock_found(pool: &str, members: &[Member], secret: &str) -> Result<u64> {
    let mut shared: Option<Vec<Generation>> = None;
    for m in members {
        let here = carried(pool, m)?;
        shared = Some(match shared {
            None => here,
            Some(mut all) => {
                all.retain(|g| here.iter().any(|h| h.envelope == g.envelope));
                all
            }
        });
    }
    let mut refused = invalid("the disks don't share a recovery key");
    for g in shared.unwrap_or_default() {
        let key = match g.recover(pool, secret) {
            Ok(key) => key,
            Err(e) => {
                refused = e;
                continue;
            }
        };
        for m in members {
            g.test(m, &key)?;
        }
        remember(pool, &g, &key)?;
        if let Err(e) = open_verified(pool, members, &g, None) {
            forget(pool);
            return Err(e);
        }
        return Ok(g.number());
    }
    Err(refused)
}

pub(super) fn needs_disk_key(pool: &str, status: &Value) -> bool {
    status["tpmAutoUnlock"] == false && entered(pool) != status["generation"].as_u64()
}

fn entered(pool: &str) -> Option<u64> {
    let tickets = MANUAL.lock().ok()?;
    let t = tickets.get(pool)?;
    (t.expires > std::time::Instant::now()).then_some(t.generation)
}

/// Whether an import can go on without asking for the recovery key.
pub(super) fn ready(j: &Journal, pool: &str, members: &[Member]) -> bool {
    members.iter().all(|m| m.luks.is_none())
        || (members.iter().all(|m| verify_mapper(m).is_ok())
            && (entered(pool).is_some() || Keys::load(j, pool).is_ok()))
}

/// Takes the wrapped key from the disks into this server's records.
pub(super) fn adopt(j: &Journal, pool: &str, members: &[Member]) -> Result<()> {
    let Some(first) = members.first().filter(|m| m.luks.is_some()) else {
        return Ok(());
    };
    if let Some(number) = entered(pool) {
        let active = carried(pool, first)?
            .into_iter()
            .find(|g| g.number() == number)
            .ok_or_else(|| invalid("recovery key changed on the disks"))?;
        let key = credential(pool, &active)?;
        for m in members {
            active.test(m, &key)?;
        }
        Keys {
            active,
            pending: None,
            retiring: false,
        }
        .save(j, pool)?;
    }
    open_members(j, pool, members)
}

/// Removes the other key if the old server stopped while it changed the
/// recovery key. A later change needs that place.
pub(super) fn settle(j: &Journal, pool: &str, members: &[Member]) -> Result<()> {
    if members.iter().all(|m| m.luks.is_none()) {
        return Ok(());
    }
    let active = Keys::load(j, pool)?.active;
    for m in members {
        let info = header(m)?;
        let mut other = carried(pool, m)?
            .into_iter()
            .find(|g| g.slot() != active.slot());
        if other.is_none() && slots(&info)?.len() > 1 {
            let mut unnamed = active.clone();
            unnamed.envelope.key_generation += 1;
            other = Some(unnamed);
        }
        if let Some(other) = other {
            retire(m, &other, &active, &credential(pool, &active)?)?;
        }
    }
    Ok(())
}

fn prepared(params: &Value) -> Result<b18::PendingSecret> {
    let field = |k: &str| {
        params[k]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| invalid("prepare and confirm a recovery key first"))
    };
    let p = b18::PENDING_SECRETS.consume(
        field("prepId")?,
        field("prepActor")?,
        field("prepSession")?,
    )?;
    require(
        p.passphrase.is_none(),
        "Smart Pools use recovery keys and optional TPM unlock only",
    )?;
    Ok(p)
}

pub(super) struct Enrollment(Generation, LockedKey32);
impl Enrollment {
    pub(super) fn create(pool: &str, params: &Value) -> Result<Self> {
        b18::check_secret_environment()?;
        let secret = prepared(params)?;
        let (g, key) = Generation::create(
            pool,
            1,
            &secret.recovery_key,
            params["tpmAutoUnlock"] == true,
        )?;
        Ok(Self(g, key))
    }
    pub(super) fn persist(&self, j: &Journal, pool: &str) -> Result<()> {
        Keys {
            active: self.0.clone(),
            pending: None,
            retiring: false,
        }
        .save(j, pool)?;
        if self.0.sealed.is_none() {
            remember(pool, &self.0, &self.1)?;
        }
        Ok(())
    }
    pub(super) fn existing(j: &Journal, pool: &str, members: &[Member]) -> Result<Self> {
        b18::check_secret_environment()?;
        let state = Keys::load(j, pool)?;
        require(
            state.pending.is_none(),
            "finish key rotation before adding a disk",
        )?;
        let key = credential(pool, &state.active)?;
        for m in members {
            verify_mapper(m)?;
            header(m)?;
            state.active.test(m, &key)?;
        }
        Ok(Self(state.active, key))
    }
    pub(super) fn format(&self, m: &Member) -> Result<()> {
        let c = container(m)?;
        c.validate()?;
        let dev = raw(m);
        erase::verify_partition(&dev, &m.disk.by_id, 2)?;
        require(
            !Path::new(&c.path()).try_exists().map_err(unavailable)?,
            "crypt mapper already exists",
        )?;
        // The LUKS passphrase is uniformly random. B18 performs the human
        // recovery key derivation separately when unwrapping the envelope.
        b18::run_with_secret_bytes(
            "cryptsetup",
            &[
                "luksFormat",
                "--type",
                "luks2",
                "--batch-mode",
                "--cipher",
                "aes-xts-plain64",
                "--key-size",
                "512",
                "--sector-size",
                "4096",
                "--offset",
                "32768",
                "--uuid",
                &c.uuid,
                "--key-slot",
                self.0.slot(),
                "--pbkdf",
                "pbkdf2",
                "--pbkdf-force-iterations",
                "100000",
                "--key-file",
                "-",
                &dev,
            ],
            self.1.as_slice(),
        )?;
        self.0.test(m, &self.1)?;
        self.0.ensure_token(m)?;
        open(m, &self.0, &self.1, false)
    }
}

fn open(m: &Member, g: &Generation, key: &LockedKey32, readonly: bool) -> Result<()> {
    let c = container(m)?;
    let info = header(m)?;
    require(
        info["tokens"][g.slot()] == g.token(),
        "recovery envelope does not match member",
    )?;
    if !Path::new(&c.path()).try_exists().map_err(unavailable)? {
        let dev = raw(m);
        let name = c.name();
        let mut args = vec![
            "open",
            "--type",
            "luks2",
            "--key-slot",
            g.slot(),
            "--key-file",
            "-",
        ];
        if readonly {
            args.push("--readonly");
        }
        args.extend([dev.as_str(), name.as_str()]);
        b18::run_with_secret_bytes("cryptsetup", &args, key.as_slice())?;
    }
    verify_mapper(m)
}

fn slots(info: &Value) -> Result<Vec<String>> {
    let slots = info["keyslots"]
        .as_object()
        .ok_or_else(|| invalid("missing LUKS2 slots"))?;
    require(
        !slots.is_empty() && slots.keys().all(|s| matches!(s.as_str(), "0" | "1")),
        "unexpected LUKS2 slots",
    )?;
    Ok(slots.keys().cloned().collect())
}
fn stage(
    m: &Member,
    old: &Generation,
    next: &Generation,
    old_key: &LockedKey32,
    key: &LockedKey32,
) -> Result<()> {
    let info = header(m)?;
    require(
        info["tokens"][old.slot()] == old.token(),
        "wrong active envelope",
    )?;
    old.test(m, old_key)?;
    if !slots(&info)?.iter().any(|s| s == next.slot()) {
        require(
            info["tokens"][next.slot()].is_null(),
            "occupied recovery token",
        )?;
        b18::run_with_memfd_key(
            "cryptsetup",
            &[
                "luksAddKey",
                "--batch-mode",
                "--pbkdf",
                "pbkdf2",
                "--pbkdf-force-iterations",
                "100000",
                "--new-key-slot",
                next.slot(),
            ],
            "--key-file",
            &[&raw(m), "-"],
            old_key.as_slice(),
            Some(key.as_slice()),
        )?;
    }
    next.test(m, key)?;
    next.ensure_token(m)
}

fn retire(m: &Member, old: &Generation, next: &Generation, key: &LockedKey32) -> Result<()> {
    let info = header(m)?;
    require(
        info["tokens"][next.slot()] == next.token(),
        "new recovery envelope absent",
    )?;
    next.test(m, key)?;
    if !info["tokens"][old.slot()].is_null() {
        require(
            info["tokens"][old.slot()] == old.token(),
            "foreign recovery token",
        )?;
        command(
            "cryptsetup",
            &["token", "remove", "--token-id", old.slot(), &raw(m)],
        )?;
    }
    if slots(&info)?.iter().any(|s| s == old.slot()) {
        b18::run_with_secret_bytes(
            "cryptsetup",
            &[
                "luksKillSlot",
                "--batch-mode",
                "--key-file",
                "-",
                &raw(m),
                old.slot(),
            ],
            key.as_slice(),
        )?;
    }
    let final_info = header(m)?;
    require(
        slots(&final_info)? == [next.slot()]
            && final_info["tokens"][next.slot()] == next.token()
            && final_info["tokens"][old.slot()].is_null(),
        "old generation still present",
    )?;
    next.test(m, key)
}

impl Keys {
    fn finish(
        &mut self,
        j: &Journal,
        pool: &str,
        members: &[Member],
        old_key: Option<&LockedKey32>,
        key: &LockedKey32,
    ) -> Result<()> {
        let next = self
            .pending
            .as_ref()
            .ok_or_else(|| invalid("no pending rotation"))?;
        if !self.retiring {
            let old = old_key.ok_or_else(|| invalid("current recovery key required"))?;
            for m in members {
                stage(m, &self.active, next, old, key)?;
                super::pause("smart-key-stage");
            }
            self.retiring = true;
            self.save(j, pool)?;
            forget(pool);
        }
        // Verify the whole cohort before retiring even one old slot, including
        // after restart with an untrusted or partially written member header.
        for m in members {
            require(
                header(m)?["tokens"][next.slot()] == next.token(),
                "missing staged envelope",
            )?;
            next.test(m, key)?;
        }
        for m in members {
            retire(m, &self.active, next, key)?;
            super::pause("smart-key-retire");
        }
        self.active = next.clone();
        self.pending = None;
        self.retiring = false;
        self.save(j, pool)?;
        forget(pool);
        if self.active.sealed.is_none() {
            remember(pool, &self.active, key)?;
        }
        Ok(())
    }
}

pub(super) fn changing(j: &Journal, pool: &str) -> Result<bool> {
    Ok(j.exists(&path(pool))? && Keys::load(j, pool)?.pending.is_some())
}
pub(super) fn status(j: &Journal, pool: &str, members: &[Member]) -> Result<Value> {
    if !members.first().is_some_and(|m| m.luks.is_some()) {
        return Ok(Value::Null);
    }
    let k = Keys::load(j, pool)?;
    // A missing disk can't be unlocked and doesn't lock the others.
    let missing = super::absence::incident(j, pool)?;
    let locked = members
        .iter()
        .filter(|m| super::absence::attached(m) && !missing.contains(&m.records_guid))
        .any(|m| verify_mapper(m).is_err());
    Ok(
        json!({"generation":k.current().number(),"tpmAutoUnlock":k.current().sealed.is_some(),"locked":locked,"rotation":if k.retiring{"retiring"}else if k.pending.is_some(){"staging"}else{"idle"}}),
    )
}

pub(super) fn activate(j: &Journal, pool: &str, members: &[Member]) -> Result<()> {
    if !members.first().is_some_and(|m| m.luks.is_some()) {
        return Ok(());
    }
    b18::check_secret_environment()?;
    let mut keys = Keys::load(j, pool)?;
    if let Some(next) = &keys.pending
        && next.sealed.is_some()
        && !j.rescue
    {
        // A recovery-key unlock must remain usable if TPM policy changed.
        if let Ok(key) = next.tpm(pool) {
            let old = if keys.retiring {
                None
            } else {
                Some(keys.active.tpm(pool)?)
            };
            keys.finish(j, pool, members, old.as_ref(), &key)?;
        }
    }
    open_verified(pool, members, keys.current(), Some(j))
}

// Opening containers is independent of normal activation. In particular a
// tentative survivor list must never advance rotation or publish a filesystem.
pub(super) fn open_members(j: &Journal, pool: &str, members: &[Member]) -> Result<()> {
    if members.iter().all(|m| m.luks.is_none()) {
        return Ok(());
    }
    b18::check_secret_environment()?;
    let keys = Keys::load(j, pool)?;
    open_verified(pool, members, keys.current(), Some(j))
}

pub(super) fn retired_key(j: &Journal, pool: &str, m: &Member) -> Result<Option<&'static str>> {
    if m.luks.is_none() {
        return Ok(None);
    }
    let keys = Keys::load(j, pool)?;
    let g = keys.current();
    let generations = carried(pool, m)?;
    if !generations.iter().any(|old| old.envelope == g.envelope) {
        require(
            generations
                .first()
                .is_some_and(|old| old.number() < g.number()),
            "The disk's recovery key could not be identified.",
        )?;
        return Ok(Some("old"));
    }
    b18::check_secret_environment()?;
    Ok(credential(pool, g).err().map(|_| "locked"))
}

pub(super) fn open_retired(j: &Journal, pool: &str, m: &Member) -> Result<()> {
    let Some(c) = &m.luks else { return Ok(()) };
    b18::check_secret_environment()?;
    let keys = Keys::load(j, pool)?;
    let g = keys.current();
    let key = credential(pool, g)?;
    // Hot-unplug can leave this UUID mapped to the previous partition device.
    close_cancelled(m)?;
    open(m, g, &key, true)?;
    require(
        command("blockdev", &["--getro", &c.path()])?.trim() == "1",
        "The disk could not be opened read-only.",
    )
}

fn open_verified(
    pool: &str,
    members: &[Member],
    generation: &Generation,
    reopens: Option<&Journal>,
) -> Result<()> {
    let mut opened = Vec::new();
    let result = (|| {
        let mut key = None;
        for m in members {
            let c = container(m)?;
            if Path::new(&c.path()).try_exists().map_err(unavailable)? {
                require(
                    header(m)?["tokens"][generation.slot()] == generation.token(),
                    "active mapper recovery token changed",
                )?;
                close_left_behind(m)?;
            }
            if Path::new(&c.path()).try_exists().map_err(unavailable)? {
                verify_mapper(m)?;
                continue;
            }
            if key.is_none()
                && let Some(j) = reopens
            {
                key = reopening_key(j, pool, generation, members, m).unwrap_or_default();
            }
            if key.is_none() {
                key = Some(credential(pool, generation)?);
            }
            open(
                m,
                generation,
                key.as_ref().ok_or_else(|| invalid("locked"))?,
                false,
            )?;
            opened.push(m);
        }
        Ok(())
    })();
    if result.is_err() {
        for m in opened.into_iter().rev() {
            let _ = close(m);
        }
    }
    result
}

// A readable subset proves identities, never a membership change. A loss
// marker also fences a fully reconnected set until the owner's decision.
pub(super) fn unlock_view(
    s: &Store,
    pool: &str,
    required: &[Member],
    present: &[super::RecordDisk],
) -> Result<(Vec<Member>, bool)> {
    let (_, layout) = s.resolution(pool, present)?;
    let complete = layout.members == required && s.check_loss(pool).is_ok();
    Ok((layout.members, complete))
}

pub(super) struct Control(pub super::IntentMount, pub &'static str);
impl crate::query::Query for Control {
    fn name(&self) -> &'static str {
        self.1
    }
    fn run(&self, p: &Value) -> Result<Value> {
        b18::check_secret_environment()?;
        let pool = p["pool"]
            .as_str()
            .filter(|s| crate::operation::valid_id(s))
            .ok_or_else(|| invalid("invalid pool ID"))?;
        let _lease = super::acquire_pool_lease(pool, self.1)?;
        let mut s = Store::open(self.0.clone())?;
        if self.1 == "smart-pool-unlock" && super::found::unknown(&s, pool)? {
            let secret = p["secret"]
                .as_str()
                .filter(|v| !v.is_empty() && v.len() <= 512)
                .ok_or_else(|| invalid("recovery key required"))?;
            let generation = super::found::unlock(&s, pool, secret)?;
            return Ok(json!({"pool":pool,"generation":generation}));
        }
        let mut keys = Keys::load(&s.journal, pool)?;
        let field = |k: &str| {
            p[k].as_str()
                .filter(|v| !v.is_empty() && v.len() <= 512)
                .ok_or_else(|| invalid("recovery key required"))
        };
        if self.1 == "smart-pool-unlock" {
            let key = keys.current().recover(pool, field("secret")?)?;
            // From here on only the disks can be the reason, until it is open.
            note_unlock(pool, true);
            let h = s.history(pool)?;
            require(!h.destroyed, "pool destroyed")?;
            let (members, activate) = if let Some(head) = &h.head {
                super::activation::check_inventory(&head.required)?;
                let mut present = Vec::new();
                for m in &head.required {
                    if !gone(&m.disk.by_id) || super::absence::attached(m) {
                        present.push(super::RecordDisk::preview(m.clone())?);
                    }
                }
                let (members, complete) = unlock_view(&s, pool, &head.required, &present)?;
                (
                    members,
                    complete && super::adoption::pending(&s.journal, pool)?.is_none(),
                )
            } else {
                (s.initial_geometry(pool)?.1, false)
            };
            require(!members.is_empty(), "no verified encrypted members")?;
            for m in &members {
                header(m)?;
                keys.current().test(m, &key)?;
            }
            remember(pool, keys.current(), &key)?;
            // Only a refusal during this unlock explains a failure below.
            super::failing::forget_refusal(pool);
            let result = if activate && members.iter().any(|m| verify_mapper(m).is_err()) {
                s.activate_at_start(pool)
            } else {
                open_verified(pool, &members, keys.current(), None)
                    .and_then(|()| s.open_for_review(pool))
            };
            if let Err(e) = result {
                // The key is right. The pool then offers to go on without the disk,
                // or the refresh releases what still uses a pulled one.
                if super::failing::refusal(pool).is_none() && !members.iter().any(is_left_behind) {
                    if members.iter().any(|m| verify_mapper(m).is_ok()) {
                        MANUAL.lock().map_err(unavailable)?.remove(pool);
                    } else {
                        forget(pool);
                    }
                    return Err(e);
                }
                tracing::warn!(pool, %e, "unlocked, but not every folder opened");
            }
            if let Err(e) = keys.renew_tpm(&s.journal, pool, &key) {
                tracing::warn!(pool, error = %e, "unlocked manually but could not renew automatic unlock");
            }
            note_unlock(pool, false);
            super::writers::settled((pool.to_owned(), "returned".to_owned()), false);
            super::readiness::refresh_soon(&self.0);
        } else {
            require(
                p["retireTpm"] != true
                    && p["retirePassphrase"] != true
                    && p["currentPassphrase"].is_null()
                    && p["rotateWrappingKey"] != false,
                "Smart rotation changes the recovery credential and preserves the TPM policy",
            )?;
            let layout = s.verified_layout(pool)?;
            require(
                !s.has_active_job(pool)? && layout.active_writer_home_ids().is_empty(),
                "close writers and finish pending jobs before rotation",
            )?;
            let members = &layout.members;
            let current = field("recoveryKey")?;
            let old = if keys.retiring {
                None
            } else {
                Some(keys.active.recover(pool, current)?)
            };
            let key = if let Some(n) = &keys.pending {
                require(
                    p["prepId"].is_null(),
                    "resume the existing key rotation first",
                )?;
                n.recover(
                    pool,
                    if keys.retiring {
                        current
                    } else {
                        field("newRecoveryKey")?
                    },
                )?
            } else {
                for m in members {
                    let info = header(m)?;
                    require(
                        slots(&info)? == [keys.active.slot()]
                            && info["tokens"][keys.active.slot()] == keys.active.token(),
                        "unexpected key state",
                    )?;
                    keys.active.test(
                        m,
                        old.as_ref()
                            .ok_or_else(|| invalid("missing current credential"))?,
                    )?;
                }
                let secret = prepared(p)?;
                let n = keys
                    .active
                    .number()
                    .checked_add(1)
                    .ok_or_else(|| invalid("key generation overflow"))?;
                let (next, key) = Generation::create(
                    pool,
                    n,
                    &secret.recovery_key,
                    keys.active.sealed.is_some(),
                )?;
                keys.pending = Some(next);
                keys.save(&s.journal, pool)?;
                key
            };
            keys.finish(&s.journal, pool, members, old.as_ref(), &key)?;
        }
        Ok(json!({"pool":pool,"generation":Keys::load(&s.journal,pool)?.current().number()}))
    }
}

#[cfg(test)]
mod tests {
    use super::super::{linux, provision, records, tests::member};
    use super::*;

    #[test]
    fn encrypted_member_never_uses_partition_as_pv() {
        let mut disk = member(1);
        let plain = records::encode(&disk).unwrap();
        assert!(!String::from_utf8_lossy(&plain).contains("luks"));
        assert_eq!(records::decode::<Member>(&plain).unwrap(), disk);
        assert_eq!(linux::pv(&disk), raw(&disk));
        let extents = provision::blank_space(&disk).free_extents;
        disk.luks = Some(Container::new().unwrap());
        disk.validate().unwrap();
        assert!(linux::pv(&disk).starts_with("/dev/mapper/ezcrypt-"));
        assert_eq!(
            extents - provision::blank_space(&disk).free_extents,
            OFFSET / super::super::placement::EXTENT
        );
        disk.luks.as_mut().unwrap().offset_bytes -= 4096;
        assert!(disk.validate().is_err());
    }

    #[test]
    fn only_a_mapping_without_its_device_is_left_behind() {
        let sys = tempfile::tempdir().unwrap();
        let slaves = sys.path().join("block/dm-0/slaves");
        std::fs::create_dir_all(&slaves).unwrap();
        std::fs::create_dir_all(sys.path().join("class/block/sdb2")).unwrap();
        let gone = || device_gone(sys.path(), "dm-0").unwrap();
        assert!(!gone());
        let below = |name: &str| std::os::unix::fs::symlink("../missing", slaves.join(name));
        below("sda2").unwrap();
        assert!(gone());
        below("sdb2").unwrap();
        assert!(!gone());
        std::fs::remove_file(slaves.join("sda2")).unwrap();
        assert!(!gone());
    }

    #[test]
    fn enrollment_requires_owner_confirmation_and_consumes_once() {
        let (id, secret) = b18::PENDING_SECRETS
            .prepare("owner", "smart-crypto-test", None)
            .unwrap();
        let mut params = json!({"prepId":id,"prepActor":"owner","prepSession":"smart-crypto-test"});
        assert!(prepared(&params).is_err());
        b18::PENDING_SECRETS
            .confirm(&id, "owner", "smart-crypto-test", &secret[54..])
            .unwrap();
        params["prepActor"] = json!("another");
        assert!(prepared(&params).is_err());
        params["prepActor"] = json!("owner");
        assert!(prepared(&params).is_ok());
        assert!(prepared(&params).is_err());
    }

    #[test]
    fn recovery_authority_switches_only_at_durable_retirement() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::fixture(dir.path(), true).unwrap();
        let pool = store.new_pool().unwrap();
        let first = b18::generate_recovery_key().unwrap();
        let second = b18::generate_recovery_key().unwrap();
        let (active, old) = Generation::create(&pool, 1, &first, false).unwrap();
        let (next, new) = Generation::create(&pool, 2, &second, false).unwrap();
        let other = store.new_pool().unwrap();
        assert!(active.recover(&other, &first).is_err());
        assert_ne!(active.slot(), next.slot());
        let mut state = Keys {
            active,
            pending: Some(next),
            retiring: false,
        };
        state.save(&store.journal, &pool).unwrap();
        state.save(&store.journal, &other).unwrap();
        assert!(Keys::load(&store.journal, &other).is_err());
        assert!(changing(&store.journal, &pool).unwrap());
        let staged = Keys::load(&store.journal, &pool).unwrap();
        assert!(*staged.current().recover(&pool, &first).unwrap() == *old);
        assert!(staged.current().recover(&pool, &second).is_err());
        state.retiring = true;
        state.save(&store.journal, &pool).unwrap();
        let resumed = Keys::load(&store.journal, &pool).unwrap();
        assert!(*resumed.current().recover(&pool, &second).unwrap() == *new);
        assert!(resumed.current().recover(&pool, &first).is_err());
        let encoded = serde_json::to_string(&resumed).unwrap();
        assert!(!encoded.contains(first.as_str()) && !encoded.contains(second.as_str()));
        state.pending = None;
        state.save(&store.journal, &pool).unwrap();
        assert!(Keys::load(&store.journal, &pool).is_err());
    }

    #[test]
    fn unknown_luks_slots_stop_retirement() {
        for value in [
            json!({}),
            json!({"keyslots":{}}),
            json!({"keyslots":{"0":{},"2":{}}}),
        ] {
            assert!(slots(&value).is_err());
        }
        assert_eq!(
            slots(&json!({"keyslots":{"0":{},"1":{}}})).unwrap(),
            ["0", "1"]
        );
    }

    #[test]
    fn a_kept_key_answers_no_other_question_and_can_be_removed() {
        let dir = tempfile::tempdir().unwrap();
        let pool = (Store::fixture(dir.path(), true).unwrap().new_pool()).unwrap();
        let secret = b18::generate_recovery_key().unwrap();
        let (g, key) = Generation::create(&pool, 1, &secret, false).unwrap();
        if kept_key::generation(&pool).is_err() {
            eprintln!("no kernel keyring here");
            return;
        }
        kept_key::keep(&pool, 1, &key).unwrap();
        // As after the ten minutes or a restart of the service.
        assert_eq!(entered(&pool), None);
        assert!(credential(&pool, &g).is_err());
        assert_eq!(*kept_key::kept(&pool, 1).unwrap().unwrap(), *key);
        assert!(kept_key::kept(&pool, 2).unwrap().is_none());
        forget(&pool);
        assert_eq!(kept_key::generation(&pool).unwrap(), None);
    }
}
