//! Portable, encrypted application backups. Changes share the operation
//! worker's exclusion gate. Keys and manifests never enter its public log.
mod archive;
mod interrupted;
mod workloads;
use super::{Apps, boundary, custom, private_dir, write_private};
use crate::{
    operation::Refusal,
    storage::{self, POOL_ROOT, state::ShareConfig},
    vms::Vms,
};
use data_encoding::HEXLOWER;
use enzimos_server_protocol::PoolKind;
use enzimos_server_vms::schedule::last_daily;
pub use interrupted::settle_all;
pub(crate) use interrupted::{
    before_removal, cleaning_limit, refuse, refuse_pending, settle, unsettled,
};
use jiff::tz::TimeZone;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs::{self, File};
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicU64, Ordering::Relaxed},
};
pub(super) use workloads::{Moving, Paused};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;
fn random<const N: usize>() -> std::result::Result<[u8; N], getrandom::Error> {
    let mut b = [0; N];
    getrandom::fill(&mut b)?;
    Ok(b)
}
fn reason(e: Refusal) -> String {
    e.1
}

pub static CHANGE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
static ACTIVE: Mutex<Option<Arc<Job>>> = Mutex::new(None);
static SETTINGS: Mutex<()> = Mutex::new(());
/// The folder on each pool that only administrators reach. Its name is
/// reserved, so it can never be shared or given to an app.
const PRIVATE: &str = "app-backups";

#[derive(Default, Serialize, Deserialize)]
struct Point {
    id: String,
    item: String,
    at: i64,
    scheduled: bool,
    config: Value,
    #[serde(skip_deserializing, skip_serializing_if = "Option::is_none")]
    bytes: Option<u64>,
    /// The installation it was made of, from `config`.
    #[serde(skip)]
    owner: Option<String>,
}

#[derive(Default)]
struct Job {
    id: String,
    item: String,
    cancelled: Arc<AtomicBool>,
    workload_pool: String,
    archive_pool: String,
    fenced: AtomicBool,
    halted: AtomicBool,
    omitted_acl: AtomicBool,
    bytes: AtomicU64,
    phase: Mutex<String>,
    done: AtomicBool,
}
// Do not wait on CHANGE from an involuntary fence. The job may need the
// storage lock to exit. Its done flag is set only after its files are closed.
pub(crate) fn cancel_home(name: &str) -> bool {
    ACTIVE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .is_some_and(|j| j.cancel_home(name))
}

/// Runs `take` while an app stands still, for as short as that takes, and says
/// whether the app runs again afterwards. If it cannot be paused, the backup
/// must report it as missed instead of taking a live snapshot.
pub(crate) fn hold_still<T>(
    apps: &Apps,
    item: &str,
    pool: &str,
    take: impl Fn() -> std::result::Result<T, crate::operation::Refusal>,
) -> (std::result::Result<T, crate::operation::Refusal>, bool) {
    let missed = || {
        Err(crate::operation::Refusal(
            "app-busy",
            "Could not pause the app for backup".into(),
        ))
    };
    let Ok(_guard) = CHANGE.try_lock() else {
        return (missed(), true);
    };
    let job = Job {
        item: item.into(),
        workload_pool: pool.into(),
        ..Job::default()
    };
    let mut taken = None;
    let held = workloads::capture(apps, &job, |_, _| {
        taken = Some(take());
        Ok(())
    });
    if let Err(e) = &held {
        tracing::error!(item, %e, "holding an app for its backup");
    }
    match taken {
        Some(taken) => (taken, held.is_ok()),
        None => (missed(), !job.halted.load(Relaxed)),
    }
}

pub(crate) fn running(item: &str) -> bool {
    ACTIVE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .is_some_and(|j| j.item == item && !j.done.load(Relaxed))
}

impl Job {
    fn cancel_home(&self, name: &str) -> bool {
        if self.done.load(std::sync::atomic::Ordering::Acquire) || name.is_empty() {
            return false;
        }
        if self.workload_pool == name {
            self.fenced.store(true, Relaxed);
        } else if self.archive_pool != name {
            return false;
        }
        self.cancelled.store(true, Relaxed);
        true
    }
    fn restart_allowed(&self) -> Result<()> {
        if self.fenced.load(Relaxed) {
            return Err("Cancelled because app storage was withdrawn".into());
        }
        Ok(())
    }

    fn check(&self) -> Result<()> {
        if self.cancelled.load(Relaxed) {
            return Err("Cancelled".into());
        }
        Ok(())
    }
    fn advance(&self, n: usize) {
        self.bytes.fetch_add(n as u64, Relaxed);
    }
    fn phase(&self, phase: &str) {
        *self.phase.lock().unwrap() = phase.into();
    }
    fn status(&self) -> Value {
        let done = self.done.load(std::sync::atomic::Ordering::Acquire);
        let mut status = json!({"id":self.id,"item":self.item,"phase":*self.phase.lock().unwrap(),"bytes":self.bytes.load(Relaxed),"done":done});
        if done && status["phase"] == "complete" && self.omitted_acl.load(Relaxed) {
            status["warning"] = json!(
                "Some file permissions were left out because their users or groups could not be matched on this server."
            );
        }
        status
    }
}
#[derive(Clone, Serialize, Deserialize, PartialEq)]
struct Schedule {
    target: String,
    hour: u8,
    daily: u16,
    weekly: u16,
}
#[derive(Default, Serialize, Deserialize)]
struct Settings {
    schedules: BTreeMap<String, Schedule>,
    last: BTreeMap<String, Value>,
    #[serde(default)]
    saved_key: Option<String>,
}
fn key_print(apps: &Apps) -> Option<String> {
    use sha2::{Digest, Sha256};
    let key = fs::read(apps.state.join("backup.key")).ok()?;
    Some(HEXLOWER.encode(&Sha256::digest(key)))
}
fn key_saved(apps: &Apps, settings: &Settings) -> bool {
    key_print(apps).is_some_and(|print| settings.saved_key == Some(print))
}
fn record_run(last: &mut Value, at: i64, action: &str, status: &str, scheduled: bool) {
    let result = match status {
        "complete" => "success",
        "Cancelled" => "cancelled",
        _ => "failed",
    };
    let mut history = match last["history"].take() {
        Value::Array(rows) => rows,
        _ => Vec::new(),
    };
    history.insert(0, json!({"at":at,"action":action,"result":result}));
    history.truncate(90);
    last["history"] = Value::Array(history);
    last["bytes"] = Value::Null;
    last["at"] = json!(at);
    last["status"] = json!(status);
    last["action"] = json!(action);
    if scheduled {
        last["scheduledAt"] = json!(at);
    }
}
fn settings(apps: &Apps) -> Result<Settings> {
    match fs::read(apps.state.join("backups.json")) {
        Ok(data) => {
            let mut s: Settings = serde_json::from_slice(&data)?;
            // Archives of VMs held only their settings. VMs have backups of
            // their own, with their disks.
            s.schedules.retain(|item, _| !item.starts_with("vm:"));
            s.last.retain(|item, _| !item.starts_with("vm:"));
            Ok(s)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Settings::default()),
        Err(e) => Err(e.into()),
    }
}
fn edit(apps: &Apps, update: impl FnOnce(&mut Settings)) -> Result<()> {
    let _guard = SETTINGS.lock().unwrap();
    let mut s = settings(apps)?;
    update(&mut s);
    private_dir(&apps.state).map_err(reason)?;
    write_private(&apps.state.join("backups.json"), &serde_json::to_vec(&s)?).map_err(reason)?;
    Ok(())
}
pub(crate) fn forget(apps: &Apps, item: &str) {
    if settings(apps).is_ok_and(|s| !s.schedules.contains_key(item) && !s.last.contains_key(item)) {
        return;
    }
    if let Err(e) = edit(apps, |s| {
        s.schedules.remove(item);
        s.last.remove(item);
    }) {
        tracing::warn!(item, %e, "cannot remove the backup schedule");
    }
}
fn key(apps: &Apps, provided: &str) -> Result<[u8; 32]> {
    if !provided.is_empty() {
        return HEXLOWER
            .decode(provided.trim().as_bytes())
            .ok()
            .and_then(|b| b.try_into().ok())
            .ok_or_else(|| "Enter a 64-character recovery key".into());
    }
    let _guard = SETTINGS.lock().unwrap();
    let path = apps.state.join("backup.key");
    match fs::read(&path) {
        Ok(bytes) => bytes
            .try_into()
            .map_err(|_| "Local recovery key is damaged".into()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            private_dir(&apps.state).map_err(reason)?;
            let bytes = random::<32>().map_err(|_| "Random source unavailable")?;
            write_private(&path, &bytes).map_err(reason)?;
            File::open(&apps.state)?.sync_all()?;
            Ok(bytes)
        }
        Err(e) => Err(e.into()),
    }
}
fn datasets(apps: &Apps) -> Result<Vec<String>> {
    let state = apps.storage.workloads_checked().map_err(reason)?;
    let pools = || state.pools.iter().filter(|p| p.kind != PoolKind::Array);
    let mut names: Vec<_> = pools()
        .filter(|p| !storage::smart_pools::workloads::is_alias(&p.name))
        .map(|p| format!("{}/{PRIVATE}", p.name))
        .collect();
    names.extend(storage::mounts::destinations(&apps.storage));
    names.extend(
        pools()
            .flat_map(|p| &p.datasets)
            .filter(|s| {
                storage::shares::valid_dataset(s)
                    && !boundary::reserved(s)
                    && state.backups.as_ref() != Some(s)
            })
            .cloned(),
    );
    names.sort_by_key(|name| !shares_of(&state.shares, name).is_empty());
    Ok(names)
}
fn shares_of(shares: &[ShareConfig], target: &str) -> Vec<String> {
    let path = Path::new(POOL_ROOT).join(target);
    shares
        .iter()
        .filter(|s| path.starts_with(&s.path))
        .map(|s| s.name.clone())
        .collect()
}
fn open_private(apps: &Apps, pool: &str, create: bool) -> Result<File> {
    let dataset = format!("{pool}/{PRIVATE}");
    let path = format!("{POOL_ROOT}/{dataset}");
    apps.storage.require_open(&dataset).map_err(reason)?;
    if create && !Path::new(&path).try_exists()? {
        let state = apps.storage.workloads_checked().map_err(reason)?;
        let kind = state.pools.iter().find(|p| p.name == pool).map(|p| p.kind);
        match kind {
            Some(PoolKind::Zfs) => storage::run(
                "command-failed",
                "zfs",
                &["create", "-o", "compression=off", &dataset],
            ),
            Some(PoolKind::Btrfs) => {
                storage::run("command-failed", "btrfs", &["subvolume", "create", &path])
            }
            _ => return Err("Choose a managed backup dataset".into()),
        }
        .map_err(|e| {
            if e.1.contains("I/O is currently suspended") {
                return "The destination pool has stopped. Connect its disks and restart the server, then try again.".into();
            }
            reason(e)
        })?;
    }
    if !storage::mounted_exactly(&apps.storage, &dataset, &path) {
        return Err("Unlock and mount the destination first".into());
    }
    let dir = crate::safe_fs::open_dir(path.as_ref())?;
    if nix::sys::stat::fstat(&dir)?.st_uid != 0 {
        return Err("The app backups folder belongs to another account".into());
    }
    crate::safe_fs::own(&dir, 0, 0, 0o700)?;
    Ok(dir.into())
}
struct Target(File);
impl Target {
    fn open(apps: &Apps, name: &str, create: bool) -> Result<Self> {
        if let Some(dir) = storage::mounts::destination(&apps.storage, name)? {
            return Ok(Self(dir));
        }
        if !datasets(apps)?.iter().any(|d| d == name) {
            return Err("Choose a managed backup dataset".into());
        }
        if let Some((pool, PRIVATE)) = name.split_once('/') {
            return Ok(Self(open_private(apps, pool, create)?));
        }
        let path = format!("{POOL_ROOT}/{name}");
        let (file, _) = boundary::check_share(&apps.storage, path.as_ref()).map_err(reason)?;
        if !storage::mounted_exactly(&apps.storage, name, &path) {
            return Err("Unlock and mount the destination first".into());
        }
        Ok(Self(file))
    }
    fn dir(&self) -> PathBuf {
        format!("/proc/self/fd/{}", self.0.as_raw_fd()).into()
    }
    fn path(&self, id: &str) -> Result<PathBuf> {
        if id.len() != 32 || HEXLOWER.decode(id.as_bytes()).is_err() {
            return Err("Invalid backup ID".into());
        }
        Ok(self.dir().join(format!("appdata-{id}.ezb")))
    }
    // The change lock excludes other writers. The target may be a share, so
    // require a private file and authenticate its header before unlinking it.
    fn discard_partials(&self, key: &[u8; 32]) -> Result<()> {
        use std::os::unix::fs::MetadataExt;
        for entry in fs::read_dir(self.dir())? {
            let entry = entry?;
            let name = entry.file_name();
            if !name
                .to_str()
                .and_then(|n| n.strip_prefix(".partial-"))
                .is_some_and(|s| s.len() == 6 && s.bytes().all(|b| b.is_ascii_alphanumeric()))
            {
                continue;
            }
            let path = entry.path();
            let Ok(file) = File::options()
                .read(true)
                .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
                .open(&path)
            else {
                continue;
            };
            let meta = file.metadata()?;
            if meta.is_file()
                && meta.uid() == rustix::process::geteuid().as_raw()
                && meta.mode() & 0o077 == 0
                && meta.nlink() == 1
                && archive::Reader::open(&file, key).is_ok()
            {
                self.discard_file(&path, &file)?;
            }
        }
        Ok(())
    }

    fn discard_file(&self, path: &Path, file: &File) -> Result<()> {
        use std::os::unix::fs::MetadataExt;
        let meta = file.metadata()?;
        if !fs::symlink_metadata(path).is_ok_and(|m| m.dev() == meta.dev() && m.ino() == meta.ino())
        {
            return Ok(());
        }
        // A share writer can exchange the name. Check again in a
        // private directory before unlinking, never overwrite a replacement.
        use rustix::fs::{CWD, RenameFlags, renameat_with};
        let private = tempfile::Builder::new()
            .permissions(std::os::unix::fs::PermissionsExt::from_mode(0o700))
            .tempdir_in(self.dir())?
            .keep();
        let held = crate::safe_fs::open_dir_beneath(
            &self.0.try_clone()?.into(),
            Path::new(private.file_name().unwrap()),
        )?;
        let here = PathBuf::from(format!("/proc/self/fd/{}/archive", held.as_raw_fd()));
        let owner = rustix::fs::fstat(&held)?;
        if owner.st_uid != meta.uid() || owner.st_mode & 0o777 != 0o700 {
            return Err("Cannot secure unfinished archive".into());
        }
        renameat_with(CWD, path, CWD, &here, RenameFlags::NOREPLACE)?;
        let now = fs::symlink_metadata(&here)?;
        if now.dev() == meta.dev() && now.ino() == meta.ino() {
            fs::remove_file(here)?;
        } else {
            renameat_with(CWD, &here, CWD, path, RenameFlags::NOREPLACE)?;
        }
        let _ = fs::remove_dir(private);
        Ok(())
    }
    /// A copy that can't be looked at doesn't count as gone.
    fn lacks(&self, id: &str, length: u64) -> bool {
        match self.path(id).map(fs::symlink_metadata) {
            Ok(Ok(file)) => !file.is_file() || file.len() != length,
            Ok(Err(e)) => e.kind() == std::io::ErrorKind::NotFound,
            Err(_) => false,
        }
    }
    fn reader(&self, id: &str, key: &[u8; 32]) -> Result<archive::Reader<File>> {
        let file = File::options()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(self.path(id)?)?;
        let metadata = file.metadata()?;
        if !metadata.is_file() {
            return Err("Not a backup file".into());
        }
        let mut reader = archive::Reader::open(file, key)?;
        reader.point.bytes = Some(metadata.len());
        if reader.point.id != id {
            return Err("Backup identity mismatch".into());
        }
        Ok(reader)
    }
    /// Also how many can't be read, and how many are from a newer version.
    fn points(&self, key: &[u8; 32]) -> Result<(Vec<Point>, usize, usize)> {
        let mut points = vec![];
        let (mut unreadable, mut newer) = (0, 0);
        for entry in fs::read_dir(self.dir())? {
            let name = entry?.file_name();
            let Some(id) = name
                .to_str()
                .and_then(|s| s.strip_prefix("appdata-"))
                .and_then(|s| s.strip_suffix(".ezb"))
            else {
                continue;
            };
            match self.reader(id, key) {
                Ok(r) => points.push(Point {
                    owner: r.point.config["installed"]["backupId"]
                        .as_str()
                        .map(str::to_owned),
                    config: if r.point.item.starts_with("custom:") {
                        json!({"name":custom::saved_name(&r.point.config)})
                    } else {
                        Value::Null
                    },
                    ..r.point
                }),
                Err(e) if e.to_string() == enzimos_server_vms::backup::NEWER => newer += 1,
                Err(_) => unreadable += 1,
            }
        }
        points.sort_by(|a, b| b.at.cmp(&a.at).then_with(|| a.id.cmp(&b.id)));
        Ok((points, unreadable, newer))
    }
}

const ARCHIVE_PAGE: usize = 256;

fn archive_page(points: &[Point], after: Option<(i64, String)>) -> (&[Point], Option<(i64, &str)>) {
    let start = after.map_or(0, |(at, id)| {
        points.partition_point(|p| p.at > at || (p.at == at && p.id <= id))
    });
    let end = (start + ARCHIVE_PAGE).min(points.len());
    let next = (end < points.len()).then(|| (points[end - 1].at, points[end - 1].id.as_str()));
    (&points[start..end], next)
}

// One newest recovery point per local day and Monday-based week. Manual backups,
// other workloads and other Store app installations are excluded.
fn expired<'a>(
    points: &'a [Point],
    own: &Point,
    policy: &Schedule,
    zone: &TimeZone,
) -> Vec<&'a str> {
    if own.item.starts_with("app:") && own.owner.is_none() {
        return Vec::new();
    }
    let mut days = BTreeSet::new();
    let mut weeks = BTreeSet::new();
    let mut remove = vec![];
    for p in points
        .iter()
        .filter(|p| p.item == own.item && p.owner == own.owner && p.scheduled)
    {
        let Ok(at) = jiff::Timestamp::from_second(p.at) else {
            continue;
        };
        let day = zone.to_datetime(at).date();
        let week = day.iso_week_date();
        let daily = days.insert(day) && days.len() <= policy.daily as usize;
        let weekly =
            weeks.insert((week.year(), week.week())) && weeks.len() <= policy.weekly as usize;
        if !daily && !weekly && p.id != own.id {
            remove.push(p.id.as_str());
        }
    }
    remove
}

fn backup(
    apps: &Apps,
    target: &Target,
    dataset: &str,
    job: &Job,
    at: i64,
    policy: Option<&Schedule>,
) -> Result<()> {
    let key = key(apps, "")?;
    target.discard_partials(&key)?;
    let mut finished = None;
    let point = Point {
        id: job.id.clone(),
        item: job.item.clone(),
        at,
        scheduled: policy.is_some(),
        bytes: None,
        config: Value::Null,
        owner: None,
    };
    let write = |config, path: &Path| -> Result<()> {
        // An unsuccessful write must release space before the workload
        // restarts. Docker can be using this same pool.
        let mut out = tempfile::Builder::new()
            .prefix(".partial-")
            .tempfile_in(target.dir())?;
        let point = Point { config, ..point };
        job.phase("copying");
        workloads::pack(path, job, |input| {
            archive::write(out.as_file_mut(), &key, &point, input, job)
        })?;
        job.check()?;
        out.as_file().sync_all()?;
        finished = Some(out);
        Ok(())
    };
    workloads::capture(apps, job, |config, path| {
        let result = write(config, path);
        if result.is_err() {
            // Unlink precedes quota reclamation. Flush the deletion before
            // Docker writes container state on the same pool.
            let _ = rustix::fs::syncfs(&target.0);
            if let Some((pool, _)) = dataset.split_once('/')
                && apps
                    .storage
                    .durable()
                    .pools
                    .iter()
                    .any(|p| p.name == pool && p.kind == PoolKind::Zfs)
            {
                let _ = storage::try_run("zpool", &["sync", pool]);
            }
        }
        result
    })?;
    let out = finished.ok_or("Missing archive")?;
    job.phase("activating");
    job.check()?;
    let path = target.path(&job.id)?;
    let published = out.persist_noclobber(&path).map_err(|e| e.error)?;
    let last = settings(apps)?.last.remove(&job.item).unwrap_or_default();
    verify_and_retain(target, &published, &key, job, policy, &last)
}

fn verify_and_retain(
    target: &Target,
    published: &File,
    key: &[u8; 32],
    job: &Job,
    policy: Option<&Schedule>,
    last: &Value,
) -> Result<()> {
    target.0.sync_all()?;
    // Inventory reads only the header. Require the authenticated final
    // frame from the published file before spending a retention slot.
    if let Err(error) = target.reader(&job.id, key).and_then(|r| {
        r.extract(
            std::io::sink(),
            &Job {
                cancelled: job.cancelled.clone(),
                ..Job::default()
            },
        )
    }) {
        target.discard_file(&target.path(&job.id)?, published)?;
        target.0.sync_all()?;
        if error.is::<std::io::Error>() {
            return Err(error);
        }
        return Err(format!("Backup verification failed: {error}").into());
    }
    if let Some(policy) = policy {
        let (mut points, ..) = target.points(key)?;
        let saved = &last["saved"];
        points.retain(|p| {
            last["damaged"].get(&p.id).is_none()
                && !(saved["target"] == policy.target
                    && saved["id"] == p.id
                    && saved["length"].as_u64() != p.bytes)
        });
        let own = points
            .iter()
            .find(|p| p.id == job.id)
            .ok_or("Backup was moved before verification")?;
        for id in expired(&points, own, policy, &crate::timezone::current()) {
            job.check()?;
            fs::remove_file(target.path(id)?)?;
        }
        target.0.sync_all()?;
    }
    Ok(())
}

fn items(apps: &Apps) -> Result<Vec<String>> {
    let mut items: Vec<_> = apps
        .installed()
        .into_iter()
        .map(|(i, _)| format!("app:{}", i.id))
        .collect();
    items.extend(custom::backup_items()?);
    Ok(items)
}
fn launch(apps: Apps, request: Request, at: i64, policy: Option<Schedule>) -> Result<Value> {
    let workload_pool = if request.action == "restore" {
        if let Some(id) = request.item.strip_prefix("custom:") {
            let target = if request.custom_id.is_empty() {
                id
            } else {
                &request.custom_id
            };
            let pools = if request.recreate {
                if target != id {
                    return Err("Choose the original app’s kept data".into());
                }
                custom::kept_pools()?
            } else {
                custom::backup_pools()?
            };
            custom::confirm_pool(
                &request.pool,
                pools.get(target).map(String::as_str),
                request.recreate,
            )?;
        }
        request.pool.clone()
    } else if let Some(id) = request.item.strip_prefix("app:") {
        apps.read(id).ok_or("App is no longer installed")?.0.pool
    } else if let Some(id) = request.item.strip_prefix("custom:") {
        custom::backup_pools()?
            .remove(id)
            .ok_or("Stack is no longer installed")?
    } else {
        String::new()
    };
    let mut active = ACTIVE.lock().unwrap();
    if active.as_ref().is_some_and(|j| !j.done.load(Relaxed)) {
        return Err("Another backup or restore is running".into());
    }
    let id = HEXLOWER.encode(&random::<16>().map_err(|_| "Random source unavailable")?);
    let job = Arc::new(Job {
        id,
        item: request.item.clone(),
        workload_pool,
        archive_pool: request.target.split('/').next().unwrap_or_default().into(),
        phase: Mutex::new("waiting".into()),
        ..Job::default()
    });
    *active = Some(job.clone());
    let reply = job.status();
    tokio::task::spawn_blocking(move || {
        let _guard = CHANGE.blocking_lock();
        if request.action == "backup"
            && (job
                .item
                .strip_prefix("app:")
                .is_some_and(|id| !apps.known(id))
                || job.item.strip_prefix("custom:").is_some_and(|id| {
                    custom::backup_pools().is_ok_and(|pools| !pools.contains_key(id))
                }))
        {
            job.phase("App no longer available");
            job.done.store(true, std::sync::atomic::Ordering::Release);
            return;
        }
        let policy = if let Some(queued) = policy {
            let current = settings(&apps)
                .ok()
                .and_then(|mut s| s.schedules.remove(&job.item));
            let Some(current) =
                current.filter(|s| s.target == queued.target && s.hour == queued.hour)
            else {
                job.phase("Schedule changed or unavailable");
                job.done.store(true, std::sync::atomic::Ordering::Release);
                tick(&apps, crate::vms::now());
                return;
            };
            Some(current)
        } else {
            None
        };
        let run = || -> Result<Option<Value>> {
            job.check()?;
            let item = match (request.action.as_str(), request.custom_id.as_str()) {
                ("restore", id) if !id.is_empty() => format!("custom:{id}"),
                _ => job.item.clone(),
            };
            settle(&apps, &item)?;
            let target = Target::open(&apps, &request.target, request.action == "backup")?;
            if request.action == "restore" {
                let reader = target.reader(&request.id, &key(&apps, &request.key)?)?;
                if reader.point.item != job.item {
                    return Err("Backup does not match the selected app".into());
                }
                workloads::restore(&apps, &job, reader, &request)?;
                return Ok(None);
            }
            backup(&apps, &target, &request.target, &job, at, policy.as_ref())?;
            let length = fs::symlink_metadata(target.path(&job.id)?)?.len();
            Ok(Some(
                json!({"id":job.id,"target":request.target,"length":length}),
            ))
        };
        let result = run();
        let away = result.is_err()
            && request.action == "backup"
            && !reachable(&apps, &job.item, &request.target);
        let status: String = match &result {
            Ok(_) => "complete".into(),
            Err(e) => e.to_string().chars().take(360).collect(),
        };
        let io_error = result.as_ref().is_err_and(|e| e.is::<std::io::Error>());
        let saved = edit(&apps, |s| {
            if policy
                .as_ref()
                .is_some_and(|p| s.schedules.get(&job.item) != Some(p))
            {
                return;
            }
            let last = s.last.entry(job.item.clone()).or_insert(json!({}));
            record_run(last, at, &request.action, &status, policy.is_some());
            last["bytes"] = json!(job.bytes.load(Relaxed));
            if let Ok(Some(saved)) = result
                && (policy.is_some() || !s.schedules.contains_key(&job.item))
            {
                last["saved"] = saved;
                last["retry"] = json!(false);
                last["retries"] = Value::Null;
            } else if policy.is_some() {
                last["retry"] =
                    json!((away || io_error) && last["retries"].as_u64().unwrap_or(0) < 3);
                last["retriedAt"] = json!(at);
            }
        });
        job.phase(if saved.is_ok() || status != "complete" {
            &status
        } else {
            "Cannot save job status"
        });
        job.done.store(true, std::sync::atomic::Ordering::Release);
        drop(_guard);
        if saved.is_ok() && policy.is_some() {
            tick(&apps, crate::vms::now());
        }
    });
    Ok(reply)
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Request {
    action: String,
    item: String,
    target: String,
    key: String,
    id: String,
    pool: String,
    schedule: Option<Schedule>,
    confirm: bool,
    custom_id: String,
    recreate: bool,
    after: Option<(i64, String)>,
    summary: bool,
}

pub(crate) fn request(apps: Apps, raw: &str) -> Result<Value> {
    let req: Request = serde_json::from_str(raw)?;
    let now = crate::vms::now();
    match req.action.as_str() {
        "model-pools" => Ok(super::models::choices(&apps)?),
        "set-app-pool" if req.confirm => {
            let _guard = CHANGE.blocking_lock();
            apps.set_app_pool(&req.pool).map_err(reason)?;
            Ok(json!({}))
        }
        "smart-homes" => Ok(storage::smart_pools::workloads::request(None).map_err(reason)?),
        "smart-pause" if req.confirm => {
            storage::smart_pools::workloads::pause(&req.pool).map_err(reason)?;
            Ok(serde_json::json!({}))
        }
        "smart-admit" if req.confirm => {
            let _guard = CHANGE.blocking_lock();
            Ok(storage::smart_pools::workloads::request(Some(&req.pool)).map_err(reason)?)
        }
        "results" => Ok(json!(settings(&apps)?.last)),
        "list" => {
            let settings = settings(&apps)?;
            let state = apps.storage.workloads_checked().map_err(reason)?;
            let targets = datasets(&apps)?;
            let shared: BTreeMap<_, _> = targets
                .iter()
                .map(|t| (t, shares_of(&state.shares, t)))
                .filter(|(_, shares)| !shares.is_empty())
                .collect();
            let pools: Vec<_> = state
                .pools
                .into_iter()
                .filter(|p| p.kind != PoolKind::Array)
                .map(|p| p.name)
                .collect();
            let key_saved = key_saved(&apps, &settings);
            Ok(
                json!({"keySaved":key_saved,"closedPools":crate::resume::closed(&apps.storage),"keptPools":custom::kept_pools()?,"customPools":custom::backup_pools()?,"customNames":custom::backup_names()?,"items":items(&apps)?,"targets":targets,"shared":shared,"pools":pools,"settings":settings}),
            )
        }
        "status" => Ok(json!(ACTIVE.lock().unwrap().as_ref().map(|j| j.status()))),
        "cancel" => {
            let active = ACTIVE.lock().unwrap();
            let job = active
                .as_ref()
                .filter(|j| j.id == req.id && !j.done.load(Relaxed))
                .ok_or("Job ended")?;
            if job.phase.lock().unwrap().as_str() == "activating" {
                return Err("Already applying changes".into());
            }
            job.cancelled.store(true, Relaxed);
            Ok(job.status())
        }
        "key" => Ok(json!({"key":HEXLOWER.encode(&key(&apps,"")?)})),
        "key-saved" => {
            let print = key_print(&apps);
            edit(&apps, |s| s.saved_key = print)?;
            Ok(json!({}))
        }
        "archives" => {
            // Nothing creates the private folder before the first backup.
            if req.target.ends_with(&format!("/{PRIVATE}"))
                && !Path::new(POOL_ROOT).join(&req.target).try_exists()?
            {
                return Ok(json!({"points":[],"unreadable":0,"newer":0,"total":0}));
            }
            let (points, unreadable, newer) =
                Target::open(&apps, &req.target, false)?.points(&key(&apps, &req.key)?)?;
            let total = points.len();
            if req.summary {
                let mut seen = BTreeSet::new();
                let newest: Vec<_> = points.iter().filter(|p| seen.insert(&p.item)).collect();
                return Ok(
                    json!({"points":newest,"unreadable":unreadable,"newer":newer,"total":total}),
                );
            }
            let points = if req.item.is_empty() {
                points
            } else {
                points.into_iter().filter(|p| p.item == req.item).collect()
            };
            let (page, next) = archive_page(&points, req.after);
            Ok(
                json!({"points":page,"unreadable":unreadable,"newer":newer,"total":total,"next":next}),
            )
        }
        "schedule" => {
            if let Some(s) = &req.schedule {
                if s.hour > 23
                    || s.daily > 365
                    || s.weekly > 104
                    || (s.daily == 0 && s.weekly == 0)
                    || !items(&apps)?.contains(&req.item)
                {
                    return Err("Choose an app, a valid hour and retention".into());
                }
                Target::open(&apps, &s.target, true)?;
            }
            edit(&apps, |s| {
                if s.schedules.get(&req.item).map(|p| &p.target)
                    != req.schedule.as_ref().map(|p| &p.target)
                    && let Some(last) = s.last.get_mut(&req.item)
                {
                    for key in ["saved", "scheduledAt", "retry", "retriedAt", "retries"] {
                        last[key] = Value::Null;
                    }
                }
                if let Some(schedule) = req.schedule {
                    s.schedules.insert(req.item, schedule);
                } else {
                    s.schedules.remove(&req.item);
                }
            })?;
            tick(&apps, now);
            Ok(json!({}))
        }
        "backup" if items(&apps)?.contains(&req.item) => launch(apps, req, now, None),
        "restore" if req.confirm => launch(apps, req, now, None),
        "definition" => {
            let r =
                Target::open(&apps, &req.target, false)?.reader(&req.id, &key(&apps, &req.key)?)?;
            if r.point.item.starts_with("custom:") && req.confirm {
                return Ok(
                    json!({"stack":r.point.config["stack"],"secrets":r.point.config["secrets"]}),
                );
            }
            if !r.point.item.starts_with("vm:") {
                return Err("Choose a VM backup".into());
            }
            let mut config: enzimos_server_protocol::VmConfig =
                serde_json::from_value(r.point.config.clone())?;
            r.extract(std::io::sink(), &Job::default())?;
            config.autostart.enabled = false;
            config.console_loss_accepted = false;
            let name = config.name.clone();
            if let Ok((current, _)) = Vms::system(apps.storage.clone()).find(&name) {
                config.disks = current.disks;
                config.pool = current.pool;
                config.uuid = current.uuid;
                Ok(json!({"operation":"vm-update","params":{"name":name,"config":config}}))
            } else {
                config.uuid.clear();
                config.pool = req.pool;
                config.disks.retain(|d| {
                    matches!(
                        d.source,
                        enzimos_server_protocol::VmDiskSource::Volume { .. }
                    )
                });
                Ok(json!({"operation":"vm-create","params":{"config":config}}))
            }
        }
        _ => Err("Unknown workload or unconfirmed restore".into()),
    }
}

pub fn tick(apps: &Apps, now: i64) {
    start_due(apps, now, &crate::timezone::current(), launch);
    // A network folder can take long to answer.
    static LOOKING: AtomicBool = AtomicBool::new(false);
    if busy() || LOOKING.swap(true, Relaxed) {
        return;
    }
    let apps = apps.clone();
    tokio::task::spawn_blocking(move || {
        if let Ok(names) = scheduled_mounts(&apps) {
            storage::mounts::reconnect_returned(&apps.storage, &names);
        }
        find_missing(&apps, now);
        retry(&apps, crate::vms::now, reachable, launch);
        LOOKING.store(false, Relaxed);
    });
}

/// The connected disks and network folders that scheduled backups are saved to.
pub(crate) fn scheduled_mounts(apps: &Apps) -> Result<HashSet<String>> {
    Ok(settings(apps)?
        .schedules
        .values()
        .filter_map(|p| p.target.strip_prefix(storage::mounts::PREFIX))
        .map(str::to_owned)
        .collect())
}

fn busy() -> bool {
    let active = ACTIVE.lock().unwrap();
    active.as_ref().is_some_and(|j| !j.done.load(Relaxed))
}

/// Whether both the app's data and the destination are there.
fn reachable(apps: &Apps, item: &str, target: &str) -> bool {
    let source = match item.split_once(':') {
        Some(("app", id)) => apps
            .read(id)
            .is_some_and(|(app, _)| workloads::mounted(apps, &app.pool, id).is_ok()),
        Some(("custom", id)) => custom::backup_pools().is_ok_and(|pools| {
            pools
                .get(id)
                .is_some_and(|pool| apps.storage.require_open(pool).is_ok())
        }),
        _ => false,
    };
    // The next backup creates the private folder if the pool came back without it.
    let created = || {
        target.ends_with(&format!("/{PRIVATE}"))
            && apps.storage.require_open(target).is_ok()
            && no_folder(apps, target)
    };
    source && (Target::open(apps, target, false).is_ok() || created())
}

/// Whether an open pool has no such destination, which is not the same as one that isn't mounted.
fn no_folder(apps: &Apps, target: &str) -> bool {
    let path = format!("{POOL_ROOT}/{target}");
    !target.starts_with(storage::mounts::PREFIX)
        && matches!(super::data::exists(apps, target, &path), Ok(false))
}

/// Reports the last backups that are gone from their destination, or shorter than they were. Looks
/// when a destination comes back, and then seldom enough for its disks to sleep.
fn find_missing(apps: &Apps, now: i64) {
    const EVERY: i64 = 6 * 3600;
    static LOOKED: Mutex<BTreeMap<String, i64>> = Mutex::new(BTreeMap::new());
    let Ok(s) = settings(apps) else { return };
    let mut saved = BTreeMap::<String, Vec<(String, String, u64)>>::new();
    for (item, last) in &s.last {
        let copy = &last["saved"];
        if let (Some(target), Some(id), Some(length)) = (
            copy["target"].as_str(),
            copy["id"].as_str(),
            copy["length"].as_u64(),
        ) {
            let copies = saved.entry(target.into()).or_default();
            copies.push((item.clone(), id.into(), length));
        }
    }
    let mut looked = LOOKED.lock().unwrap();
    for (name, copies) in saved {
        let there = match name.starts_with(storage::mounts::PREFIX) {
            true => storage::mounts::destinations(&apps.storage).contains(&name),
            false => apps.storage.require_open(&name).is_ok(),
        };
        if !there {
            looked.remove(&name);
            continue;
        }
        if looked.get(&name).is_some_and(|at| (now - at).abs() < EVERY) {
            continue;
        }
        // A pool can come back without the folder that held its backups.
        let target = Target::open(apps, &name, false);
        if target.is_err() && !no_folder(apps, &name) {
            continue;
        }
        looked.insert(name, now);
        for (item, id, length) in copies {
            let missing = |id: &str| match &target {
                Ok(t) => t.path(id).is_ok_and(|path| {
                    fs::symlink_metadata(path)
                        .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
                }),
                Err(_) => true,
            };
            let gone: Vec<_> = s.last[&item]["damaged"]
                .as_object()
                .into_iter()
                .flat_map(|m| m.keys())
                .filter(|id| missing(id))
                .collect();
            let lost = !target.as_ref().is_ok_and(|t| !t.lacks(&id, length));
            if !lost && gone.is_empty() {
                continue;
            }
            // A running backup can have replaced it.
            if busy() {
                looked.clear();
                return;
            }
            let absent = lost && missing(&id);
            let _ = edit(apps, |s| {
                if !s
                    .last
                    .get(&item)
                    .is_some_and(|last| last["saved"]["id"] == id)
                {
                    return;
                }
                if lost {
                    lose(s, &item, &id, now);
                }
                if let Some(m) = s
                    .last
                    .get_mut(&item)
                    .and_then(|l| l["damaged"].as_object_mut())
                {
                    for old in gone {
                        m.remove(old);
                    }
                    if absent {
                        m.remove(&id);
                    }
                }
            });
        }
    }
}

fn lose(s: &mut Settings, item: &str, id: &str, now: i64) {
    let scheduled = s.schedules.contains_key(item);
    let Some(last) = s.last.get_mut(item).filter(|l| l["saved"]["id"] == id) else {
        return;
    };
    let status = "The last backup is no longer complete on its destination";
    record_run(last, now, "backup", status, false);
    last["damaged"][id] = json!(true);
    last["saved"] = Value::Null;
    last["retry"] = json!(scheduled);
}

/// Repeats a scheduled backup that its disk was away for, or that is gone from there.
fn retry(
    apps: &Apps,
    clock: impl Fn() -> i64,
    reachable: impl Fn(&Apps, &str, &str) -> bool,
    launch: impl Fn(Apps, Request, i64, Option<Schedule>) -> Result<Value>,
) {
    const PAUSE: i64 = 3600;
    let Ok(s) = settings(apps) else { return };
    for (item, p) in s.schedules.clone() {
        let pending = |s: &Settings, now: i64| {
            s.schedules.get(&item) == Some(&p)
                && s.last.get(&item).is_some_and(|l| {
                    l["retry"] == true
                        && l["retries"].as_u64().unwrap_or(0) < 3
                        && l["retriedAt"]
                            .as_i64()
                            .is_none_or(|at| now.abs_diff(at) >= PAUSE as u64)
                })
        };
        if !pending(&s, clock()) || !reachable(apps, &item, &p.target) {
            continue;
        }
        let Ok(_guard) = CHANGE.try_lock() else {
            return;
        };
        let now = clock();
        if busy() || !settings(apps).is_ok_and(|fresh| pending(&fresh, now)) {
            return;
        }
        let mut claimed = false;
        let noted = edit(apps, |s| {
            if pending(s, now)
                && let Some(last) = s.last.get_mut(&item)
            {
                claimed = true;
                last["retriedAt"] = json!(now);
                last["retries"] = json!(last["retries"].as_u64().unwrap_or(0) + 1);
            }
        });
        if claimed
            && noted.is_ok()
            && launch(apps.clone(), scheduled(&item, &p), now, Some(p)).is_ok()
        {
            return;
        }
    }
}

fn scheduled(item: &str, schedule: &Schedule) -> Request {
    Request {
        action: "backup".into(),
        item: item.into(),
        target: schedule.target.clone(),
        ..Default::default()
    }
}

/// Starts the first due backup. One that cannot start is recorded as failed
/// for the day, so that it never holds up the ones after it.
fn start_due(
    apps: &Apps,
    now: i64,
    zone: &TimeZone,
    launch: impl Fn(Apps, Request, i64, Option<Schedule>) -> Result<Value>,
) {
    let Ok(_guard) = CHANGE.try_lock() else {
        return;
    };
    let Ok(s) = settings(apps) else { return };
    for (item, p) in s.schedules {
        let Some(start) = last_daily(p.hour.into(), now, zone) else {
            continue;
        };
        if s.last
            .get(&item)
            .and_then(|v| v["scheduledAt"].as_i64())
            .unwrap_or(0)
            < start
        {
            if busy() {
                return;
            }
            if s.last.get(&item).is_some_and(|l| l["retries"].is_number())
                && edit(apps, |s| {
                    if s.schedules.get(&item) == Some(&p)
                        && let Some(last) = s.last.get_mut(&item)
                    {
                        last["retries"] = Value::Null;
                    }
                })
                .is_err()
            {
                continue;
            }
            let started = launch(apps.clone(), scheduled(&item, &p), now, Some(p.clone()));
            let Err(error) = started else { return };
            if busy() {
                return;
            }
            tracing::warn!(item, %error, "scheduled backup did not start");
            let status: String = error.to_string().chars().take(360).collect();
            let _ = edit(apps, |s| {
                if s.schedules.get(&item) != Some(&p) {
                    return;
                }
                let last = s.last.entry(item).or_insert(json!({}));
                record_run(last, now, "backup", &status, true);
                last["retry"] = json!(true);
                last["retriedAt"] = json!(now);
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const DAY: i64 = 86400;

    #[test]
    fn retention_is_per_workload_and_keeps_manual_and_weekly_points() {
        let mut points: Vec<_> = (0..=17)
            .rev()
            .map(|day| Point {
                id: day.to_string(),
                owner: Some("current".into()),
                at: day * DAY,
                item: "app:a".into(),
                scheduled: true,
                ..Default::default()
            })
            .collect();
        points.push(Point {
            id: "manual".into(),
            item: "app:a".into(),
            ..Default::default()
        });
        points.push(Point {
            id: "other".into(),
            item: "vm:a".into(),
            scheduled: true,
            ..Default::default()
        });
        points.push(Point {
            id: "earlier installation".into(),
            item: "app:a".into(),
            scheduled: true,
            owner: Some("earlier".into()),
            ..Default::default()
        });
        let policy = Schedule {
            target: "pool/copies".into(),
            daily: 2,
            weekly: 3,
            hour: 3,
        };
        let expired = expired(&points, &points[0], &policy, &TimeZone::UTC);
        let kept: Vec<_> = points
            .iter()
            .filter(|p| !expired.contains(&p.id.as_str()))
            .map(|p| p.id.as_str())
            .collect();
        assert_eq!(
            kept,
            [
                "17",
                "16",
                "10",
                "3",
                "manual",
                "other",
                "earlier installation"
            ]
        );
    }
    #[test]
    fn large_archive_inventory_is_paged_and_trimmed() {
        let dir = tempfile::tempdir().unwrap();
        let target = Target(File::open(dir.path()).unwrap());
        let key = [1; 32];
        let policy = Schedule {
            daily: 1,
            hour: 0,
            weekly: 0,
            target: "pool/copies".into(),
        };
        for n in 0..4100 {
            let point = Point {
                id: format!("{n:032x}"),
                item: "app:notes".into(),
                config: if n == 0 {
                    Value::Null
                } else {
                    json!({"installed":{"backupId":"current"}})
                },
                at: i64::from(n) * 86_400,
                scheduled: true,
                ..Point::default()
            };
            let mut out = File::create(target.path(&point.id).unwrap()).unwrap();
            archive::write(&mut out, &key, &point, std::io::empty(), &Job::default()).unwrap();
        }
        let (points, unreadable, newer) = target.points(&key).unwrap();
        assert_eq!((points.len(), unreadable, newer), (4100, 0, 0));
        let mut after = None;
        let mut seen = BTreeSet::new();
        loop {
            let (page, next) = archive_page(&points, after);
            assert!(page.len() <= ARCHIVE_PAGE);
            assert!(page.iter().all(|p| seen.insert(&p.id)));
            let Some((at, id)) = next else { break };
            after = Some((at, id.to_owned()));
        }
        assert_eq!(seen.len(), 4100);
        let job = Job {
            id: points[0].id.clone(),
            item: points[0].item.clone(),
            ..Job::default()
        };
        let damaged = target.path(&"f".repeat(32)).unwrap();
        fs::write(&damaged, "broken").unwrap();
        verify_and_retain(
            &target,
            &File::open(target.path(&job.id).unwrap()).unwrap(),
            &key,
            &job,
            Some(&policy),
            &Value::Null,
        )
        .unwrap();
        let kept = target.points(&key).unwrap().0;
        assert_eq!(kept.len(), 2);
        assert_eq!(kept[0].id, job.id);
        assert_eq!(kept[1].owner, None);
        assert!(damaged.exists());
    }

    #[test]
    fn archive_cleanup_checks_ownership_and_completeness() {
        let dir = tempfile::tempdir().unwrap();
        let target = Target(File::open(dir.path()).unwrap());
        let mut part = tempfile::Builder::new()
            .prefix(".partial-")
            .tempfile_in(dir.path())
            .unwrap();
        let point = Point {
            id: "1".repeat(32),
            item: "app:notes".into(),
            at: 0,
            scheduled: false,
            config: Value::Null,
            bytes: None,
            owner: None,
        };
        archive::write(
            part.as_file_mut(),
            &[1; 32],
            &point,
            std::io::empty(),
            &Job::default(),
        )
        .unwrap();
        let len = part.as_file().metadata().unwrap().len();
        part.as_file().set_len(len - 1).unwrap();
        let other = dir.path().join(".partial-abcdef");
        fs::write(&other, "keep").unwrap();
        target.discard_partials(&[2; 32]).unwrap();
        assert!(part.path().exists());
        target.discard_partials(&[1; 32]).unwrap();
        assert!(!part.path().exists() && other.exists());
        one_copy_policy_rejects_pipes_and_truncated_streams_before_pruning();
    }

    fn one_copy_policy_rejects_pipes_and_truncated_streams_before_pruning() {
        let dir = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let target = Target(File::open(dir.path()).unwrap());
        let policy = Schedule {
            target: "pool/copies".into(),
            hour: 0,
            daily: 1,
            weekly: 0,
        };
        let key = [1; 32];
        let make = |n: u8| {
            let job = Job {
                id: format!("{n:032x}"),
                item: "custom:stack".into(),
                ..Job::default()
            };
            let point = Point {
                id: job.id.clone(),
                item: job.item.clone(),
                at: n.into(),
                scheduled: true,
                ..Point::default()
            };
            let mut out = File::create(target.path(&job.id).unwrap()).unwrap();
            workloads::pack(data.path(), &job, |input| {
                archive::write(&mut out, &key, &point, input, &job)
            })
            .unwrap();
            job
        };
        let old = make(1);
        let points = target.points(&key).unwrap().0;
        assert_eq!(
            points[0].bytes,
            Some(fs::metadata(target.path(&old.id).unwrap()).unwrap().len())
        );
        verify_and_retain(
            &target,
            &File::open(target.path(&old.id).unwrap()).unwrap(),
            &key,
            &old,
            Some(&policy),
            &Value::Null,
        )
        .unwrap();
        let pipe = data.path().join("pipe");
        assert!(
            std::process::Command::new("mkfifo")
                .arg(&pipe)
                .status()
                .unwrap()
                .success()
        );
        assert!(
            workloads::pack(data.path(), &Job::default(), |_| panic!("pipe accepted")).is_err()
        );
        fs::remove_file(pipe).unwrap();
        let broken = make(2);
        let path = target.path(&broken.id).unwrap();
        let out = File::options().write(true).open(&path).unwrap();
        out.set_len(out.metadata().unwrap().len() - 1).unwrap();
        assert!(target.reader(&broken.id, &key).is_ok());
        assert!(
            verify_and_retain(&target, &out, &key, &broken, Some(&policy), &Value::Null).is_err()
        );
        assert!(!path.exists());
        fs::write(&path, "replacement").unwrap();
        assert!(
            verify_and_retain(&target, &out, &key, &broken, Some(&policy), &Value::Null).is_err()
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), "replacement");
        target
            .reader(&old.id, &key)
            .unwrap()
            .extract(std::io::sink(), &Job::default())
            .unwrap();
        let good = make(3);
        verify_and_retain(
            &target,
            &File::open(target.path(&good.id).unwrap()).unwrap(),
            &key,
            &good,
            Some(&policy),
            &Value::Null,
        )
        .unwrap();
        assert!(!target.path(&old.id).unwrap().exists());
    }
    #[test]
    fn busy_or_failed_backups_do_not_block_the_next_run() {
        {
            let apps = Apps::system(storage::state::StateFiles::system());
            let _guard = CHANGE.blocking_lock();
            let (snapshot, running) = hold_still::<()>(&apps, "app:notes", "tank", || {
                panic!("must not snapshot a busy app")
            });
            assert!(snapshot.is_err() && running);
        }
        let dir = tempfile::tempdir().unwrap();
        let mut apps = Apps::system(storage::state::StateFiles::system());
        apps.state = dir.path().join("apps");
        let schedule = Schedule {
            target: "pool/copies".into(),
            hour: 0,
            daily: 1,
            weekly: 0,
        };
        edit(&apps, |s| {
            for item in ["app:gone", "app:kept"] {
                s.schedules.insert(item.into(), schedule.clone());
            }
        })
        .unwrap();
        let started = Mutex::new(Vec::new());
        start_due(&apps, DAY, &TimeZone::UTC, |_, request, _, _| {
            started.lock().unwrap().push(request.item.clone());
            if request.item == "app:gone" {
                return Err("App is no longer installed".into());
            }
            Ok(json!({}))
        });
        assert_eq!(*started.lock().unwrap(), ["app:gone", "app:kept"]);
        let last = settings(&apps).unwrap().last;
        assert_eq!(last["app:gone"]["history"][0]["result"], "failed");
        assert_eq!(last["app:gone"]["scheduledAt"], DAY);

        edit(&apps, |s| {
            s.last
                .insert("app:kept".into(), json!({"saved":{"id":"a"}}));
            lose(s, "app:kept", "a", DAY);
        })
        .unwrap();
        started.lock().unwrap().clear();
        let attempt = |now, there| {
            let launch = |_, request: Request, _, _| {
                started.lock().unwrap().push(request.item);
                Ok(json!({}))
            };
            retry(
                &apps,
                || now,
                |_, item, _| there && item == "app:kept",
                launch,
            );
            started.lock().unwrap().len()
        };
        let runs = [
            (0, false),
            (1, true),
            (1800, true),
            (3602, true),
            (7203, true),
            (10804, true),
        ];
        assert_eq!(
            runs.map(|(after, there)| attempt(DAY + after, there)),
            [0, 1, 1, 2, 3, 3]
        );
        forget(&apps, "app:gone");
        let schedules = settings(&apps).unwrap().schedules;
        assert_eq!(schedules.keys().collect::<Vec<_>>(), ["app:kept"]);
    }

    #[test]
    fn backup_admission_checks_paths_and_cancellation() {
        let dir = tempfile::tempdir().unwrap();
        let target = Target(File::open(dir.path()).unwrap());
        for id in ["../bad", "", "0000000000000000000000000000000/"] {
            assert!(target.path(id).is_err());
        }
        let id = "a".repeat(32);
        std::os::unix::fs::symlink("/dev/null", target.path(&id).unwrap()).unwrap();
        assert!(target.reader(&id, &[0; 32]).is_err());
        let job = Job::default();
        job.cancelled.store(true, Relaxed);
        assert!(
            archive::write(
                &mut vec![],
                &[0; 32],
                &Point::default(),
                std::io::empty(),
                &job
            )
            .is_err()
        );
        {
            let share = |name: &str, path: &str| -> ShareConfig {
                serde_json::from_value(
                    json!({"name":name,"path":path,"source":"","readOnly":false,"access":[]}),
                )
                .unwrap()
            };
            let shares = [
                share("photos", "/srv/pools/tank/photos"),
                share("trips", "/srv/pools/tank/docs/trips"),
            ];
            assert_eq!(shares_of(&shares, "tank/photos"), ["photos"]);
            assert_eq!(shares_of(&shares, "tank/photos/raw"), ["photos"]);
            assert!(shares_of(&shares, "tank/docs").is_empty());
            assert!(shares_of(&shares, "tank/photos-old").is_empty());
            assert!(boundary::reserved(&format!("tank/{PRIVATE}")));
        }
    }

    #[test]
    fn fresh_install_can_read_with_exported_key_without_replacing_its_own() {
        let dir = tempfile::tempdir().unwrap();
        let mut apps = Apps::system(storage::state::StateFiles::system());
        apps.state = dir.path().join("first");
        let first = key(&apps, "").unwrap();
        assert_eq!(key(&apps, "").unwrap(), first);
        let saved = Settings {
            saved_key: key_print(&apps),
            ..Settings::default()
        };
        assert!(key_saved(&apps, &saved));
        apps.state = dir.path().join("second");
        let second = key(&apps, "").unwrap();
        assert_ne!(first, second);
        assert!(!key_saved(&apps, &saved));
        assert_eq!(key(&apps, &HEXLOWER.encode(&first)).unwrap(), first);
        assert_eq!(key(&apps, "").unwrap(), second);
    }
}

#[test]
fn withdrawal_cancels_both_ends_but_suppresses_restart_only_on_the_source() {
    let job = Job {
        workload_pool: "source".into(),
        archive_pool: "dest".into(),
        ..Job::default()
    };
    assert!(!job.cancel_home("other"));
    assert!(job.check().is_ok());
    assert!(job.cancel_home("dest"));
    assert!(job.check().is_err());
    assert!(job.restart_allowed().is_ok());
    assert!(job.cancel_home("source"));
    assert!(job.restart_allowed().is_err());
    job.done.store(true, Relaxed);
    assert!(!job.cancel_home("source"));
}

#[test]
fn manual_runs_preserve_the_scheduled_deadline_and_bound_history() {
    let mut last = json!({});
    record_run(&mut last, 1, "backup", "complete", true);
    for at in 2..=100 {
        record_run(&mut last, at, "restore", "Cancelled", false);
    }
    assert_eq!(last["scheduledAt"], 1);
    assert_eq!(last["history"].as_array().unwrap().len(), 90);
    assert_eq!(
        last["history"][0],
        json!({"at":100,"action":"restore","result":"cancelled"})
    );
}
