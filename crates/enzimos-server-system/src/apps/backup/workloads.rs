use super::interrupted::{Mark, STAGE, earlier_definition};
use super::{
    Apps, File, Job, Relaxed, Result, Value, archive, custom, fs, json, private_dir, reason,
    storage, write_private,
};
use crate::apps::{self, Definition, Installed, runtime};
use crate::operation::Refusal;
use crate::storage::smart_pools::workloads;
use crate::storage::state::ManagedPool;
use serde::{Deserialize, Serialize};
use std::cell::Cell;
use std::collections::BTreeSet;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

fn check_entries(root: &Path, path: &Path, job: &Job) -> Result<()> {
    for entry in fs::read_dir(path)? {
        job.check()?;
        let entry = entry?;
        if path == root && entry.file_name() == ".zfs" {
            continue;
        }
        let kind = entry.file_type()?;
        if kind.is_dir() {
            check_entries(root, &entry.path(), job)?;
        } else if !kind.is_file() && !kind.is_symlink() {
            return Err("Cannot back up a pipe, socket or device in app data".into());
        }
    }
    Ok(())
}

pub(super) fn pack(
    path: &Path,
    job: &Job,
    write: impl FnOnce(&mut dyn Read) -> Result<()>,
) -> Result<()> {
    check_entries(path, path, job)?;
    let mut child = Command::new("tar")
        .args([
            "--create",
            "--numeric-owner",
            "--acls",
            "--one-file-system",
            "--sparse",
            "--exclude=./.zfs",
            "--file=-",
            "--directory",
        ])
        .arg(path)
        .arg(".")
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let result = write(&mut child.stdout.take().ok_or("No archive stream")?);
    if result.is_err() {
        let _ = child.kill();
    }
    let status = child.wait()?;
    result?;
    if !status.success() {
        return Err(std::io::Error::other("Could not read all app data").into());
    }
    Ok(())
}

fn unpack(path: &Path, reader: archive::Reader<File>, job: &Job) -> Result<()> {
    let mut child = Command::new("tar")
        .args([
            "--extract",
            "--numeric-owner",
            "--acls",
            "--no-overwrite-dir",
            "--same-permissions",
            "--file=-",
            "--directory",
        ])
        .arg(path)
        .stdin(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let result = reader.extract(child.stdin.take().ok_or("No restore stream")?, job);
    if result.is_err() {
        let _ = child.kill();
    }
    let status = child.wait()?;
    result?;
    if !status.success() {
        return Err("Could not unpack app data. Check free space".into());
    }
    job.check()
}

pub(super) fn mounted(apps: &Apps, pool: &str, id: &str) -> Result<String> {
    let dataset = format!("{pool}/app-{id}");
    let path = format!("{}/{dataset}", storage::POOL_ROOT);
    apps.storage.require_open(&dataset).map_err(reason)?;
    if !storage::mounted_exactly(&apps.storage, &dataset, &path) {
        return Err("App data is not mounted".into());
    }
    apps::boundary::directory(Path::new(&path)).map_err(reason)?;
    Ok(path)
}

/// A note of what ran before an app was stopped. It outlives only a crash or a power cut: Docker
/// takes the stop as wanted, so nothing else would start the app again.
pub(in crate::apps) struct Paused(PathBuf);

impl Paused {
    fn retry(mut self) {
        self.0.clear();
    }

    fn dir(apps: &Apps) -> PathBuf {
        apps.state.join("paused")
    }

    /// All of the app stops, for a change that starts it again. Nothing is
    /// noted for an app that its owner stopped.
    pub(in crate::apps) fn whole(
        apps: &Apps,
        id: &str,
    ) -> std::result::Result<Option<Self>, Refusal> {
        // CHANGE excludes a live backup here. An owner stop supersedes a
        // failed restart. Otherwise this change starts the entire app, so
        // atomically replace any old service list with a whole-app note.
        if apps.stopped(id) {
            let path = Self::dir(apps).join(format!("{id}.json"));
            if path.exists() {
                drop(Self(path));
            }
            return Ok(None);
        }
        Self::note(apps, id, &[])
            .map(Some)
            .map_err(|e| Refusal("state-write-failed", e.to_string()))
    }

    fn note(apps: &Apps, id: &str, running: &[String]) -> Result<Self> {
        let dir = Self::dir(apps);
        private_dir(&dir).map_err(reason)?;
        let file = dir.join(format!("{id}.json"));
        write_private(&file, &serde_json::to_vec(running)?).map_err(reason)?;
        File::open(&dir)?.sync_all()?;
        File::open(&apps.state)?.sync_all()?;
        Ok(Self(file))
    }
}

impl Drop for Paused {
    fn drop(&mut self) {
        if !self.0.as_os_str().is_empty()
            && let Err(e) = fs::remove_file(&self.0)
        {
            tracing::warn!(%e, "the note of a stopped app is left over");
        }
    }
}

/// A note of the two places of an app while it moves. It outlives only a crash
/// or a power cut, where one of the two has to go.
#[derive(Serialize, Deserialize)]
pub(in crate::apps) struct Moving {
    from: Place,
    to: Place,
}

#[derive(Serialize, Deserialize)]
struct Place {
    pool: String,
    dataset: String,
    path: String,
    /// The folder that was copied. Nothing else at that path may be removed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    identity: Option<String>,
}

impl Place {
    fn of(app: &Installed) -> Self {
        Self {
            pool: app.pool.clone(),
            dataset: app.dataset.clone(),
            path: app.data_path.clone(),
            identity: None,
        }
    }

    /// Whether its pool was destroyed or removed, and not only disconnected.
    fn gone(&self, apps: &Apps) -> Result<bool> {
        Ok(if workloads::is_alias(&self.pool) {
            workloads::destroyed(&self.pool).map_err(reason)?
        } else {
            let known = |p: &ManagedPool| p.name == self.pool;
            !apps
                .storage
                .durable_checked()
                .map_err(reason)?
                .pools
                .iter()
                .any(known)
        })
    }

    fn check(&self, apps: &Apps) -> Result<()> {
        if let Some(id) = &self.identity {
            apps::data::open_same(apps, &self.dataset, &self.path, id).map_err(reason)?;
        } else {
            apps::data::open(apps, &self.dataset, &self.path).map_err(reason)?;
        }
        Ok(())
    }

    fn finish(&self, apps: &Apps, unused: &Place) -> Result<()> {
        self.check(apps)?;
        let (Some(_), Some(seen)) = (&self.identity, &unused.identity) else {
            tracing::warn!(
                dataset = unused.dataset,
                "leaving any data from an earlier move in place"
            );
            return Ok(());
        };
        if unused.gone(apps)? {
            return Ok(());
        }
        apps.storage.require_open(&unused.pool).map_err(reason)?;
        if !apps::data::exists(apps, &unused.dataset, &unused.path).map_err(reason)? {
            return Ok(());
        }
        if let Err(e) = apps::data::open_same(apps, &unused.dataset, &unused.path, seen) {
            tracing::warn!(dataset = unused.dataset, error = %e.1, "leaving an unverified folder in place");
            return Ok(());
        }
        apps::remove_dataset(apps, &unused.pool, &unused.dataset, &unused.path);
        match apps::data::exists(apps, &unused.dataset, &unused.path) {
            Ok(false) => Ok(()),
            _ => Err("The other copy could not be removed".into()),
        }
    }
}

impl Moving {
    fn file(apps: &Apps, id: &str) -> PathBuf {
        apps.state.join("moving").join(format!("{id}.json"))
    }

    pub(in crate::apps) fn pending(apps: &Apps, id: &str) -> bool {
        Self::file(apps, id).exists()
    }

    pub(in crate::apps) fn check_active(apps: &Apps, app: &Installed) -> Result<()> {
        let body = match fs::read(Self::file(apps, &app.id)) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            result => result?,
        };
        let note: Self = serde_json::from_slice(&body)?;
        [note.from, note.to]
            .into_iter()
            .find(|side| side.dataset == app.dataset && side.path == app.data_path)
            .ok_or("The move does not match the installed app")?
            .check(apps)
    }

    /// The pool with the copy that still has to go, while that pool is not open.
    pub(in crate::apps) fn waits_for(apps: &Apps, app: &Installed) -> Option<String> {
        let note: Self = serde_json::from_slice(&fs::read(Self::file(apps, &app.id)).ok()?).ok()?;
        let unused = if app.dataset == note.from.dataset {
            note.to
        } else {
            note.from
        };
        if apps.storage.require_open(&unused.pool).is_ok() || unused.gone(apps).unwrap_or(false) {
            return None;
        }
        if !workloads::is_alias(&unused.pool) {
            return Some(unused.pool);
        }
        workloads::pool_of(&unused.pool).ok().flatten()
    }

    /// Record both locations before copying so recovery can identify a partial copy.
    pub(in crate::apps) fn note(
        apps: &Apps,
        from: &Installed,
        to: &Installed,
        source: &str,
        target: &str,
    ) -> std::result::Result<(), Refusal> {
        let note = Self {
            from: Place {
                identity: Some(source.into()),
                ..Place::of(from)
            },
            to: Place {
                identity: Some(target.into()),
                ..Place::of(to)
            },
        };
        let file = Self::file(apps, &from.id);
        private_dir(file.parent().expect("parent"))?;
        write_private(&file, &serde_json::to_vec(&note).expect("json"))?;
        File::open(apps.state.join("moving"))
            .and_then(|dir| dir.sync_all())
            .and_then(|()| File::open(&apps.state)?.sync_all())
            .map_err(|e| Refusal("state-write-failed", e.to_string()))
    }

    /// Ends a move by removing the place the app doesn't use. If its pool is
    /// away, the note stays and that happens later.
    pub(in crate::apps) fn end(apps: &Apps, unused: &Installed) {
        let removed: Result<()> = (|| {
            let note: Self = serde_json::from_slice(&fs::read(Self::file(apps, &unused.id))?)?;
            let (keep, remove) = if note.from.dataset == unused.dataset {
                (note.to, note.from)
            } else if note.to.dataset == unused.dataset {
                (note.from, note.to)
            } else {
                return Err("The note is of another move".into());
            };
            keep.finish(apps, &remove)
        })();
        match removed {
            Ok(()) => Self::done(apps, &unused.id),
            Err(e) => {
                tracing::warn!(id = unused.id, %e, "the other copy of a moved app goes later");
            }
        }
    }

    pub(in crate::apps) fn done(apps: &Apps, id: &str) {
        if let Err(e) = Self::forget(apps, id) {
            tracing::warn!(id, error = %e.1, "the note of a moved app is left over");
        }
    }

    /// Before an app is removed: installed again, it could use either place.
    pub(in crate::apps) fn forget(apps: &Apps, id: &str) -> std::result::Result<(), Refusal> {
        match fs::remove_file(Self::file(apps, id)) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            result => result.and_then(|()| File::open(apps.state.join("moving"))?.sync_all()),
        }
        .map_err(|e| Refusal("state-write-failed", e.to_string()))
    }
}

/// Removes what a move left that a crash or a power cut ended, once the apps are
/// `started`: the half copy at the new place, or the earlier place of an app
/// that is at the new one.
fn settle_moves(apps: &Apps, started: bool, only: Option<&str>) {
    let notes = fs::read_dir(apps.state.join("moving"));
    for path in notes.into_iter().flatten().flatten().map(|e| e.path()) {
        let Some(id) = path
            .file_name()
            .and_then(|n| n.to_str()?.strip_suffix(".json"))
        else {
            continue;
        };
        if only.is_some_and(|wanted| wanted != id) {
            continue;
        }
        let result: Result<bool> = (|| {
            let note: Moving = serde_json::from_slice(&fs::read(&path)?)?;
            let Some((app, template)) = apps.read(id) else {
                return Ok(false);
            };
            if app.dataset == note.from.dataset {
                if !started {
                    // Going back may have ended before the compose file was
                    // restored. Nothing may use the new place any more.
                    let compose = apps::render_for(apps, &template, &app).map_err(reason)?;
                    let compose = serde_json::to_vec_pretty(&compose)?;
                    write_private(&apps.compose_file(id), &compose).map_err(reason)?;
                    return Ok(false);
                }
                // With a note left it has just failed to start.
                let failed = Paused::dir(apps).join(format!("{id}.json")).try_exists()?;
                if !apps.stopped(id) && (failed || !apps.start_checked(id)) {
                    return Err("It does not run at the earlier place yet".into());
                }
                note.from.finish(apps, &note.to)?;
                return Ok(true);
            }
            if app.dataset != note.to.dataset {
                return Ok(true);
            }
            if !started {
                return Ok(false);
            }
            if apps.stopped(id) {
                apps.storage.require_open(&note.to.pool).map_err(reason)?;
                if !Path::new(&note.to.path).try_exists().unwrap_or(false) {
                    return Err("The new place is not open yet".into());
                }
            } else {
                let services: Vec<String> = template.services.keys().cloned().collect();
                let file = apps.compose_file(id);
                if runtime::status(id, &file, &services) != runtime::Status::Running {
                    return Err("It does not run at the new place yet".into());
                }
                runtime::wait_healthy(id, &file, &services, Duration::from_secs(30))
                    .map_err(reason)?;
            }
            note.to.finish(apps, &note.from)?;
            Ok(true)
        })();
        match result {
            Ok(true) => Moving::done(apps, id),
            Ok(false) => {}
            Err(e) => tracing::info!(id, %e, "an interrupted move is not settled yet"),
        }
    }
}

/// Starts the apps that a crash or a power cut left stopped. For a caller that
/// holds [`super::CHANGE`], so none of them is stopped for a backup right now.
pub(super) fn resume_paused(apps: &Apps, only: Option<&str>) {
    settle_moves(apps, false, only);
    let notes = fs::read_dir(Paused::dir(apps)).into_iter().flatten();
    for path in notes.flatten().map(|e| e.path()) {
        let Some(id) = path
            .file_name()
            .and_then(|n| n.to_str()?.strip_suffix(".json"))
        else {
            continue;
        };
        if only.is_some_and(|wanted| wanted != id) {
            continue;
        }
        let note = Paused(path.clone());
        let Some((app, _)) = apps.read(id) else {
            if apps.known(id) {
                note.retry();
            }
            continue;
        };
        if apps.stopped(id) {
            continue;
        }
        let result = (|| {
            super::settle(apps, &format!("app:{id}"))?;
            Moving::check_active(apps, &app)?;
            mounted(apps, &app.pool, id)?;
            let services: Vec<String> = serde_json::from_slice(&fs::read(&path)?)?;
            if services.is_empty() {
                return match apps.ready_to_start(id)
                    && runtime::backup_compose(id, &apps.compose_file(id), &["up", "--detach"])
                        .is_ok()
                {
                    true => Ok(()),
                    false => Err("It did not start".into()),
                };
            }
            runtime::start_docker("60s").map_err(reason)?;
            start(apps, id, &services)
        })();
        if let Err(e) = result {
            tracing::warn!(id, %e, "an app is not started again yet");
            note.retry();
        }
    }
    settle_moves(apps, true, only);
}

fn start(apps: &Apps, id: &str, services: &[String]) -> Result<()> {
    let mut args = vec!["start"];
    args.extend(services.iter().map(String::as_str));
    runtime::backup_compose(id, &apps.compose_file(id), &args)
        .map_err(|_| "Could not restart app. Check Apps")?;
    let running = runtime::backup_compose(
        id,
        &apps.compose_file(id),
        &["ps", "--services", "--status", "running"],
    )
    .map_err(|_| "Cannot check app state")?;
    if services
        .iter()
        .any(|name| !running.lines().any(|line| line == name))
    {
        return Err("Could not restart app. Check Apps".into());
    }
    Ok(())
}

fn pause(apps: &Apps, id: &str, job: &Job) -> Result<(Vec<String>, Option<Paused>)> {
    let pending = Paused::dir(apps).join(format!("{id}.json"));
    if pending.try_exists()? {
        resume_paused(apps, Some(id));
        if pending.try_exists()? {
            return Err("The previous app restart is still pending".into());
        }
    }
    let file = apps.compose_file(id);
    let list = runtime::backup_compose(id, &file, &["ps", "--services", "--status", "running"])
        .map_err(|_| "Cannot check app state")?;
    let running: Vec<String> = list.lines().map(String::from).collect();
    if running.is_empty() {
        return Ok((running, None));
    }
    let note = Paused::note(apps, id, &running)?;
    job.halted.store(true, Relaxed);
    if runtime::backup_compose(id, &file, &["stop"]).is_err() {
        // Let the next recovery pass retry instead of waiting for an
        // unresponsive daemon a second time under the change lock.
        note.retry();
        return Err("Cannot stop all app services".into());
    }
    Ok((running, Some(note)))
}
fn restart(apps: &Apps, id: &str, job: &Job, running: &[String]) -> Result<()> {
    if !running.is_empty() {
        job.restart_allowed()?;
        mounted(apps, &job.workload_pool, id)?;
        start(apps, id, running)?;
        job.halted.store(false, Relaxed);
    }
    Ok(())
}
pub(super) fn capture(
    apps: &Apps,
    job: &Job,
    write: impl FnOnce(Value, &Path) -> Result<()>,
) -> Result<()> {
    let (kind, id) = job.item.split_once(':').ok_or("Choose a workload")?;
    job.phase("stopping");
    match kind {
        "custom" => {
            let mut failed = None;
            let result = custom::with_backup(
                id,
                None,
                &job.workload_pool,
                &job.fenced,
                &Cell::new(false),
                |config, path, _, _| {
                    write(config, path).map_err(|e| {
                        let message = e.to_string();
                        failed = Some(e);
                        message
                    })
                },
            );
            result.map_err(|message| {
                failed
                    .filter(|e| e.to_string() == message)
                    .unwrap_or_else(|| message.into())
            })
        }
        "app" => {
            let (mut installed, _) = apps
                .installed()
                .into_iter()
                .find(|(i, _)| i.id == id)
                .ok_or("App is no longer installed")?;
            let path = mounted(apps, &installed.pool, id)?;
            if path != installed.data_path || installed.pool != job.workload_pool {
                return Err("App data location changed".into());
            }
            if installed.backup_id.is_none() {
                installed.backup_id = Some(apps::random_secret().map_err(reason)?);
                write_private(
                    &apps.dir(id).join("install.json"),
                    &serde_json::to_vec(&installed)?,
                )
                .map_err(reason)?;
            }
            let template = fs::read_to_string(apps.dir(id).join("app.toml"))?;
            let (running, note) = pause(apps, id, job)?;
            let result = write(
                json!({"installed":installed,
                    "template":template,
                    "uid":apps::ids(apps::APPS_USER,false),"gid":apps::ids(apps::SHARE_GROUP,true)
                }),
                Path::new(&path),
            );
            job.phase("restarting");
            if let Err(restart) = restart(apps, id, job, &running) {
                if let Some(note) = note {
                    note.retry();
                }
                return match result {
                    Err(error) => Err(format!("{error}. Restart also failed: {restart}").into()),
                    Ok(()) => Err(restart),
                };
            }
            result
        }
        _ => Err("Unknown workload".into()),
    }
}

struct OwnerMap {
    uid: (u32, u32),
    gid: (u32, u32),
}

const ACCESS: &str = "system.posix_acl_access";
const DEFAULT: &str = "system.posix_acl_default";

fn remap_acl(path: &Path, key: &str, users: &[OwnerMap], job: &Job, buf: &mut [u8]) -> Result<()> {
    use rustix::fs::{XattrFlags, lgetxattr, lsetxattr};
    use rustix::io::Errno;
    let n = match lgetxattr(path, key, &mut *buf) {
        Err(Errno::NODATA | Errno::NOTSUP) => return Ok(()),
        result => result?,
    };
    // Linux POSIX ACL xattrs have a version header and little-endian tag, mode and ID entries.
    if n < 4 || buf[..4] != 2u32.to_le_bytes() || !(n - 4).is_multiple_of(8) {
        return Err("Invalid file permissions".into());
    }
    let mut acl = buf[..4].to_vec();
    for entry in buf[4..n].as_chunks_mut::<8>().0 {
        let tag = u16::from_le_bytes([entry[0], entry[1]]);
        if matches!(tag, 2 | 8) {
            let id = u32::from_le_bytes(entry[4..].try_into().unwrap());
            let mut ids = users
                .iter()
                .map(|o| if tag == 2 { o.uid } else { o.gid })
                .filter_map(|(old, new)| (old == id).then_some(new));
            let Some(new) = ids.next().filter(|new| ids.all(|other| other == *new)) else {
                job.omitted_acl.store(true, Relaxed);
                continue;
            };
            entry[4..].copy_from_slice(&new.to_le_bytes());
        }
        acl.extend_from_slice(entry);
    }
    lsetxattr(path, key, &acl, XattrFlags::empty())?;
    Ok(())
}

// The new server allocates its own service UIDs. Do not follow links
// or import special files or privileged executable bits from a backup.
fn remap(
    root: &Path,
    users: &[OwnerMap],
    job: &Job,
    links: &mut BTreeSet<(u64, u64)>,
    buf: &mut [u8],
) -> Result<()> {
    use std::os::unix::fs::{MetadataExt, PermissionsExt, lchown};
    for entry in fs::read_dir(root)? {
        job.check()?;
        let path = entry?.path();
        let m = path.symlink_metadata()?;
        if m.is_dir() {
            remap(&path, users, job, links, buf)?;
            remap_acl(&path, DEFAULT, users, job, buf)?;
        } else if !m.is_file() && !m.is_symlink() {
            return Err("Unexpected special file in archive".into());
        }
        if !m.is_dir() && m.nlink() > 1 && !links.insert((m.dev(), m.ino())) {
            continue;
        }
        if !m.is_symlink() {
            remap_acl(&path, ACCESS, users, job, buf)?;
        }
        if !m.is_symlink() && m.mode() & 0o6000 != 0 {
            fs::set_permissions(&path, fs::Permissions::from_mode(m.mode() & 0o1777))?;
        }
        let uid = users
            .iter()
            .find(|o| o.uid.0 == m.uid())
            .map(|o| o.uid.1)
            .filter(|u| *u != m.uid());
        let gid = users
            .iter()
            .find(|o| o.gid.0 == m.gid())
            .map(|o| o.gid.1)
            .filter(|g| *g != m.gid());
        if uid.is_some() || gid.is_some() {
            lchown(path, uid, gid)?;
        }
    }
    Ok(())
}

// Staging and rollback stay on the same filesystem. Only top-level renames
// are used, so symlinks within the data are never followed during cutover.
fn replace(
    root: &Path,
    reader: archive::Reader<File>,
    job: &Job,
    users: &[OwnerMap],
    mark: &mut Mark,
    activate: impl FnOnce(&mut bool, Option<&mut custom::RestoreSpace>) -> Result<()>,
) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let stage = tempfile::Builder::new()
        .prefix(STAGE)
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir_in(root)?;
    let data = stage.path().join("new");
    let prior = stage.path().join("prior");
    fs::create_dir(&data)?;
    fs::create_dir(&prior)?;
    mark.start(root, stage.path())?;
    // The mark says when it can go.
    let _stage = stage.keep();
    let mut can_rollback = true;
    let result = (|| {
        if let Some(space) = &mark.space {
            if let Some(name) = &mark.restore_point {
                space.snapshot(name)?;
            }
            space.expand()?;
        }
        unpack(&data, reader, job)?;
        remap(&data, users, job, &mut BTreeSet::new(), &mut vec![0; 65536])?;
        let list = |dir: &Path| -> Result<Vec<_>> {
            let names = fs::read_dir(dir)?.map(|e| e.map(|e| e.file_name()));
            Ok(names.collect::<std::io::Result<Vec<_>>>()?)
        };
        // Another restore folder can hold the only copy of older data.
        let kept = |name: &std::ffi::OsStr| {
            name == ".zfs" || name.as_encoded_bytes().starts_with(STAGE.as_bytes())
        };
        let old = list(root)?.into_iter().filter(|n| !kept(n));
        let new: Vec<_> = list(&data)?.into_iter().filter(|n| !kept(n)).collect();
        mark.moving(new.clone())?;
        let old = old.map(|n| (root.join(&n), prior.join(&n)));
        let new = new.iter().map(|n| (data.join(n), root.join(n)));
        for (from, to) in old.chain(new) {
            job.check()?;
            if to.symlink_metadata().is_ok() {
                return Err("Restore path collision".into());
            }
            fs::rename(from, to)?;
        }
        File::open(root)?.sync_all()?;
        job.phase("activating");
        job.check()?;
        activate(&mut can_rollback, mark.space.as_mut())
    })();
    if let Err(error) = &result {
        if !can_rollback {
            mark.stuck = true;
            return Err(format!("{error}. Prior data retained in restore folder").into());
        }
        if mark.put_back().is_err() {
            mark.stuck = true;
            return Err("Rollback incomplete. Prior data retained in the restore folder".into());
        }
        return result;
    }
    mark.finish()
}

pub(super) fn restore(
    apps: &Apps,
    job: &Job,
    reader: archive::Reader<File>,
    request: &super::Request,
) -> Result<()> {
    let pool = request.pool.as_str();
    let custom_id = request.custom_id.as_str();
    let (kind, id) = job.item.split_once(':').ok_or("Invalid workload")?;
    job.phase("restoring");
    if !storage::valid_name(pool) {
        return Err("Choose an app pool".into());
    }
    let free = rustix::fs::statvfs(format!("{}/{pool}", storage::POOL_ROOT))?;
    if free.f_bavail.saturating_mul(free.f_frsize)
        < reader.point.bytes.ok_or("Backup size unavailable")?
    {
        return Err("Not enough free space on the pool to restore this app".into());
    }
    if kind == "custom" {
        let config = reader.point.config.clone();
        let target = if custom_id.is_empty() { id } else { custom_id };
        let mut mark = Mark::new(&apps.state, &format!("custom:{target}"), job);
        let point = request.recreate.then(|| format!("custom-{}", job.id));
        mark.restore_point = point.clone();
        let half = Cell::new(false);
        let result = custom::with_backup(
            target,
            Some((&config, point.as_deref())),
            pool,
            &job.fenced,
            &half,
            |local, path, space, activate| {
                let mut users = Vec::new();
                for (name, uid) in local["users"]
                    .as_object()
                    .ok_or("Missing service identities")?
                {
                    let old = config["users"][name]
                        .as_u64()
                        .and_then(|u| u32::try_from(u).ok())
                        .ok_or("Invalid identity")?;
                    let new = uid.as_u64().ok_or("Missing identity")? as u32;
                    if old != new && (old < 700000 || new < 700000) {
                        return Err("Incompatible service identity".into());
                    }
                    users.push(OwnerMap {
                        uid: (old, new),
                        gid: (old, new),
                    });
                }
                mark.space = space;
                let result = replace(path, reader, job, &users, &mut mark, |safe, space| {
                    let limit = space.ok_or("Missing restore space")?.choose_limit()?;
                    Ok(activate(safe, limit)?)
                });
                if !mark.stuck
                    && let Some(space) = &mark.space
                    && let Err(error) =
                        space.finish(result.is_ok(), point.as_deref().filter(|_| !mark.stuck))
                {
                    mark.stuck = true;
                    if result.is_err() {
                        half.set(true);
                        return Err(error);
                    }
                    tracing::warn!(%error, "will retry lowering the app limit");
                }
                half.set(mark.needs_rollback());
                result.map_err(|e| e.to_string())
            },
        );
        if !mark.stuck {
            mark.clear()?;
        }
        return result.map_err(Into::into);
    }
    if kind != "app" || !storage::valid_name(id) {
        return Err("Choose a catalogue app and destination pool".into());
    }
    let _custom = custom::storage_guard().map_err(reason)?;
    if custom::backup_items()?.contains(&format!("custom:{id}")) {
        return Err("A custom stack already owns this name".into());
    }
    let mut installed: Installed =
        crate::config_backup::backed_app(&reader.point.config).map_err(reason)?;
    if installed.id != id {
        return Err("App identity mismatch".into());
    }
    installed.pool = pool.into();
    let current = apps.read(id);
    installed.backup_id = current.as_ref().and_then(|(app, _)| app.backup_id.clone());
    let definition = match Definition::for_backup(apps, &installed, &reader.point.config) {
        Ok(found) => Some(found),
        Err(e) if e.0 == "app-withdrawn" && current.is_none() => None,
        Err(e) => return Err(refused(e).into()),
    };
    let source_id = |name: &str| {
        reader.point.config[name]
            .as_u64()
            .and_then(|v| u32::try_from(v).ok())
            .filter(|v| *v != 0)
            .ok_or("Missing source owner")
    };
    let owners = OwnerMap {
        uid: (
            source_id("uid")?,
            apps::ids(apps::APPS_USER, false).ok_or("Missing app account")?,
        ),
        gid: (
            source_id("gid")?,
            apps::ids(apps::SHARE_GROUP, true).ok_or("Missing share group")?,
        ),
    };
    if let Some(definition) = &definition {
        apps::place(apps, &definition.app, pool, &installed.shares, &[]).map_err(reason)?;
    }
    let dataset = format!("{pool}/app-{id}");
    let data_path = format!("{}/{dataset}", storage::POOL_ROOT);
    if current.as_ref().is_some_and(|(i, _)| i.pool != pool) {
        return Err("Use the existing installation’s pool".into());
    }
    let fresh = current.is_none();
    if fresh {
        if apps.dir(id).exists() {
            return Err("Resolve the existing app definition first".into());
        }
        // Kept when the app was removed. The restore replaces it.
        if apps::data::exists(apps, &dataset, &data_path).map_err(reason)? {
            apps::data::open(apps, &dataset, &data_path).map_err(reason)?;
            apps::adopt_dataset(apps, pool, &dataset).map_err(reason)?;
        } else {
            apps::create_dataset(apps, pool, &dataset, &data_path).map_err(reason)?;
        }
    }
    let path = mounted(apps, pool, id)?;
    let (running, _note) = match fresh {
        true => (vec![], None),
        false => pause(apps, id, job)?,
    };
    let previous = apps.state.join(format!("prior-{}", job.id));
    let mut mark = Mark::new(&apps.state, &job.item, job);
    mark.pool = pool.into();
    mark.dataset = dataset.clone();
    mark.running = running.clone();
    mark.fresh = fresh;
    let files_only = definition.is_none();
    let result = replace(
        Path::new(&path),
        reader,
        job,
        &[owners],
        &mut mark,
        |_, _| {
            let Some(definition) = definition else {
                return Ok(());
            };
            if !fresh {
                fs::rename(apps.dir(id), &previous)?;
            }
            apps::set_up_again(apps, &installed, definition).map_err(
                |_| "Restore failed. Check catalogue access, storage and required shares",
            )?;
            Ok(())
        },
    );
    if mark.stuck {
        if let Err(failure) = &result
            && mark.needs_rollback()
            && !files_only
            && let Err(error) = runtime::backup_compose(id, &apps.compose_file(id), &["stop"])
        {
            return Err(format!("{failure}. Cannot stop restored services: {}", error.1).into());
        }
        return result;
    }
    if result.is_err() {
        if fresh {
            if fs::read_dir(&path)?.next().is_none() {
                apps::remove_dataset(apps, pool, &dataset, &path);
            }
        } else {
            earlier_definition(apps, id, &job.id)?;
            if !running.is_empty() {
                job.restart_allowed()?;
                mounted(apps, pool, id)?;
                runtime::backup_compose(id, &apps.compose_file(id), &["up", "--detach"])
                    .map_err(|_| "Failed to restart the previous app")?;
            }
        }
    } else if previous.exists() {
        fs::remove_dir_all(previous)?;
    }
    mark.clear()?;
    if files_only && result.is_ok() {
        return Err(format!(
            "This app isn't offered any more, and the backup doesn't hold what is needed to start it. Its files are back in {path}"
        )
        .into());
    }
    result
}

fn refused(e: Refusal) -> String {
    match e.0 {
        "app-needs-newer-server" => {
            "This app needs a newer enzimOS Server. Update the server, then restore again".into()
        }
        "app-catalogue-older" => "The app list on this server is older than the backup. Connect the server to the internet, then restore again".into(),
        "catalogue-unavailable" => "The app list can't be used right now. Connect the server to the internet, then restore again".into(),
        _ => reason(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_whole_app_change_takes_over_a_failed_backup_restart() {
        let root = tempfile::tempdir().unwrap();
        let apps = Apps {
            state: root.path().into(),
            storage: storage::state::StateFiles::new(
                root.path().join("durable.json"),
                root.path().join("runtime.json"),
            ),
        };
        let id = "uptime-kuma";
        let pending = Paused::dir(&apps).join("uptime-kuma.json");
        let leave_pending = || Paused::note(&apps, id, &["server".into()]).unwrap().retry();
        leave_pending();
        let note = Paused::whole(&apps, id).unwrap().unwrap();
        assert_eq!(fs::read(&pending).unwrap(), b"[]");
        drop(note);
        assert!(!pending.exists());

        leave_pending();
        fs::create_dir_all(apps.dir(id)).unwrap();
        let stopped = apps.dir(id).join(runtime::STOPPED);
        fs::write(&stopped, "").unwrap();
        assert!(Paused::whole(&apps, id).unwrap().is_none());
        assert!(stopped.exists() && !pending.exists());
    }

    #[test]
    fn restored_permissions_follow_service_accounts_and_omit_unknown_ids() {
        use rustix::fs::{XattrFlags, getxattr, setxattr};
        let root = tempfile::tempdir().unwrap();
        let data = root.path().join("data");
        fs::create_dir(&data).unwrap();
        let acl = |uid: u32, unknown: bool| {
            let mut bytes = 2u32.to_le_bytes().to_vec();
            for (tag, id) in [
                (1u16, u32::MAX),
                (2, uid),
                (2, 900003),
                (4, u32::MAX),
                (8, 900002),
                (16, u32::MAX),
                (32, u32::MAX),
            ] {
                if id == 900003 && !unknown {
                    continue;
                }
                bytes.extend(tag.to_le_bytes());
                bytes.extend(7u16.to_le_bytes());
                bytes.extend(id.to_le_bytes());
            }
            bytes
        };
        for key in [ACCESS, DEFAULT] {
            setxattr(&data, key, &acl(900001, true), XattrFlags::empty()).unwrap();
        }
        let job = Job::default();
        let owners = [OwnerMap {
            uid: (900001, 900004),
            gid: (900002, 900002),
        }];
        let mut buf = vec![0; 65536];
        remap(root.path(), &owners, &job, &mut BTreeSet::new(), &mut buf).unwrap();
        for key in [ACCESS, DEFAULT] {
            let n = getxattr(&data, key, &mut buf[..]).unwrap();
            assert_eq!(buf[..n], acl(900004, false));
        }
        job.phase("complete");
        job.done.store(true, Relaxed);
        assert!(job.status()["warning"].is_string());
    }

    #[test]
    fn successful_replace_and_failed_activation_roll_back_whole_directories() {
        let source = tempfile::tempdir().unwrap();
        let live = tempfile::tempdir().unwrap();
        fs::create_dir(source.path().join("data")).unwrap();
        fs::write(source.path().join("data/report"), b"before").unwrap();
        fs::write(live.path().join("current"), b"after").unwrap();
        fs::write(source.path().join("both"), b"before").unwrap();
        fs::write(live.path().join("both"), b"after").unwrap();
        let archive = tempfile::NamedTempFile::new().unwrap();
        let job = Job::default();
        let state = tempfile::tempdir().unwrap();
        let mut mark = Mark::new(state.path(), "app:a", &job);
        fs::create_dir(live.path().join(".restore-old")).unwrap();
        pack(source.path(), &job, |input| {
            archive::write(
                &mut archive.as_file(),
                &[2; 32],
                &super::super::Point::default(),
                input,
                &job,
            )
        })
        .unwrap();
        let read = || archive::Reader::open(archive.reopen().unwrap(), &[2; 32]).unwrap();
        assert!(
            replace(live.path(), read(), &job, &[], &mut mark, |_, _| {
                Err("Failed health check".into())
            })
            .is_err()
        );
        assert_eq!(fs::read(live.path().join("current")).unwrap(), b"after");
        assert!(!live.path().join("data").exists());
        let cut = replace(live.path(), read(), &job, &[], &mut mark, |safe, _| {
            *safe = false;
            fs::create_dir(live.path().join("current"))?;
            fs::remove_file(live.path().join("both"))?;
            Err("Cut off".into())
        });
        assert!(cut.is_err() && mark.stuck && live.path().join("data").exists());
        assert!(super::super::unsettled(state.path(), "app:a"));
        let stage = fs::read_dir(live.path())
            .unwrap()
            .map(|e| e.unwrap().path())
            .find(|p| p.join("new").exists())
            .unwrap();
        fs::write(stage.join("new/current"), b"").unwrap();
        assert!(mark.put_back().is_err() && live.path().join("both").exists());
        fs::remove_file(stage.join("new/current")).unwrap();
        let saved = fs::read(state.path().join("restores/app-a.json")).unwrap();
        let mut saved: Mark = serde_json::from_slice(&saved).unwrap();
        saved.put_back().unwrap();
        saved.put_back().unwrap();
        assert_eq!(fs::read(live.path().join("current")).unwrap(), b"after");
        assert_eq!(fs::read(live.path().join("both")).unwrap(), b"after");
        assert!(!live.path().join("data").exists());
        assert_eq!(fs::read_dir(live.path()).unwrap().count(), 3);
        mark.clear().unwrap();
        replace(live.path(), read(), &job, &[], &mut mark, |_, _| Ok(())).unwrap();
        assert!(live.path().join(".restore-old").exists());
        assert_eq!(
            fs::read(live.path().join("data/report")).unwrap(),
            b"before"
        );
        assert!(!live.path().join("current").exists());
    }
}
