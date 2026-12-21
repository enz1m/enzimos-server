use super::{Apps, File, Job, Result, Value, Vms, archive, custom, fs, json, reason, storage};
use crate::apps::{self, Installed, runtime};
use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};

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
        return Err("Could not read all app data".into());
    }
    Ok(())
}

fn unpack(path: &Path, reader: archive::Reader<File>, job: &Job) -> Result<()> {
    let mut child = Command::new("tar")
        .args([
            "--extract",
            "--numeric-owner",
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

fn mounted(apps: &Apps, pool: &str, id: &str) -> Result<String> {
    let dataset = format!("{pool}/app-{id}");
    let path = format!("{}/{dataset}", storage::POOL_ROOT);
    if !storage::mounted_exactly(&apps.storage, &dataset, &path) {
        return Err("App data is not mounted".into());
    }
    apps::boundary::directory(Path::new(&path)).map_err(reason)?;
    Ok(path)
}

fn pause(apps: &Apps, id: &str, job: &Job) -> Result<Vec<String>> {
    let file = apps.compose_file(id);
    let list = runtime::compose(id, &file, &["ps", "--services", "--status", "running"])
        .map_err(|_| "Cannot check app state")?;
    let running: Vec<String> = list.lines().map(String::from).collect();
    if !running.is_empty() && runtime::compose(id, &file, &["stop"]).is_err() {
        restart(apps, id, job, &running)?;
        return Err("Cannot stop all app services".into());
    }
    Ok(running)
}
fn restart(apps: &Apps, id: &str, job: &Job, running: &[String]) -> Result<()> {
    if !running.is_empty() {
        job.restart_allowed()?;
        mounted(apps, &job.workload_pool, id)?;
        let mut args = vec!["start"];
        args.extend(running.iter().map(String::as_str));
        runtime::compose(id, &apps.compose_file(id), &args)
            .map_err(|_| "Could not restart app. Check Apps")?;
    }
    Ok(())
}
pub(super) fn capture(
    apps: &Apps,
    job: &Job,
    write: impl FnOnce(Value, Option<&Path>) -> Result<()>,
) -> Result<()> {
    let (kind, id) = job.item.split_once(':').ok_or("Choose a workload")?;
    job.phase("stopping");
    match kind {
        "vm" => {
            let (config, _) = Vms::system(apps.storage.clone()).find(id).map_err(reason)?;
            write(json!(config), None)
        }
        "custom" => custom::with_backup(
            id,
            None,
            &job.workload_pool,
            &job.fenced,
            |config, path, _| write(config, Some(path)).map_err(|e| e.to_string()),
        )
        .map_err(Into::into),
        "app" => {
            let (installed, _) = apps
                .installed()
                .into_iter()
                .find(|(i, _)| i.id == id)
                .ok_or("App is no longer installed")?;
            let path = mounted(apps, &installed.pool, id)?;
            if path != installed.data_path || installed.pool != job.workload_pool {
                return Err("App data location changed".into());
            }
            let running = pause(apps, id, job)?;
            let result = write(
                json!({"installed":installed,
                    "uid":apps::ids(apps::APPS_USER,false),"gid":apps::ids(apps::SHARE_GROUP,true)
                }),
                Some(Path::new(&path)),
            );
            job.phase("restarting");
            if let Err(restart) = restart(apps, id, job, &running) {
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

// The new server allocates its own service UIDs. Do not follow links
// or import special files or privileged executable bits from a backup.
fn remap(root: &Path, users: &[OwnerMap], job: &Job) -> Result<()> {
    use std::os::unix::fs::{MetadataExt, PermissionsExt, lchown};
    for entry in fs::read_dir(root)? {
        job.check()?;
        let path = entry?.path();
        let m = path.symlink_metadata()?;
        if m.is_dir() {
            remap(&path, users, job)?;
        } else if !m.is_file() && !m.is_symlink() {
            return Err("Unexpected special file in archive".into());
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
    activate: impl FnOnce(&mut bool) -> Result<()>,
) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let stage = tempfile::Builder::new()
        .prefix(".restore-")
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir_in(root)?;
    let data = stage.path().join("new");
    let prior = stage.path().join("prior");
    fs::create_dir(&data)?;
    fs::create_dir(&prior)?;
    unpack(&data, reader, job)?;
    remap(&data, users, job)?;
    let mut moves = Vec::new();
    let mut can_rollback = true;
    let result = (|| {
        for (src, dst) in [(root, prior.as_path()), (data.as_path(), root)] {
            let entries = fs::read_dir(src)?.collect::<std::io::Result<Vec<_>>>()?;
            for entry in entries {
                job.check()?;
                if entry.path() == stage.path() || entry.file_name() == ".zfs" {
                    continue;
                }
                let target = dst.join(entry.file_name());
                if target.symlink_metadata().is_ok() {
                    return Err("Restore path collision".into());
                }
                fs::rename(entry.path(), &target)?;
                moves.push((entry.path(), target));
            }
        }
        File::open(root)?.sync_all()?;
        job.phase("activating");
        job.check()?;
        activate(&mut can_rollback)
    })();
    if let Err(error) = &result {
        if !can_rollback {
            let _retained = stage.keep();
            return Err(format!("{error}. Prior data retained in restore folder").into());
        }
        for (old, new) in moves.into_iter().rev() {
            if old.symlink_metadata().is_ok() || fs::rename(new, old).is_err() {
                let _retained = stage.keep();
                return Err(
                    "Rollback incomplete. Prior data retained in the restore folder".into(),
                );
            }
        }
    }
    result
}

pub(super) fn restore(
    apps: &Apps,
    job: &Job,
    reader: archive::Reader<File>,
    pool: &str,
    custom_id: &str,
) -> Result<()> {
    let (kind, id) = job.item.split_once(':').ok_or("Invalid workload")?;
    job.phase("restoring");
    if kind == "custom" {
        let config = reader.point.config.clone();
        let target = if custom_id.is_empty() { id } else { custom_id };
        return custom::with_backup(
            target,
            Some(&config),
            pool,
            &job.fenced,
            |local, path, activate| {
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
                    if old != new {
                        if old < 700000 || new < 700000 {
                            return Err("Incompatible service identity".into());
                        }
                        users.push(OwnerMap {
                            uid: (old, new),
                            gid: (old, new),
                        });
                    }
                }
                replace(path, reader, job, &users, |safe| Ok(activate(safe)?))
                    .map_err(|e| e.to_string())
            },
        )
        .map_err(Into::into);
    }
    if kind != "app" || !storage::valid_name(id) || !storage::valid_name(pool) {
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
    let entry = apps.entry(id).map_err(reason)?;
    if reader.point.config["installed"]["sha256"] != entry.sha256 {
        return Err(
            "The catalogue version changed. Review the matching template before restoring".into(),
        );
    }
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
    let (template, _) = apps::block(apps.client().app(&entry)).map_err(reason)?;
    let placement = apps::place(apps, &template, pool, &installed.shares, &[]).map_err(reason)?;
    let current = apps.read(id);
    if current.as_ref().is_some_and(|(i, _)| i.pool != pool) {
        return Err("Use the existing installation’s pool".into());
    }
    let fresh = current.is_none();
    if fresh {
        if apps.dir(id).exists() {
            return Err("Resolve the existing app definition first".into());
        }
        apps::create_dataset(apps, pool, &placement.dataset, &placement.data_path)
            .map_err(reason)?;
    }
    let path = mounted(apps, pool, id)?;
    let running = if fresh { vec![] } else { pause(apps, id, job)? };
    let previous = apps.state.join(format!("prior-{}", job.id));
    let result = replace(Path::new(&path), reader, job, &[owners], |_| {
        if !fresh {
            fs::rename(apps.dir(id), &previous)?;
        }
        apps::reinstall(apps, &installed)
            .map_err(|_| "Restore failed. Check catalogue access, storage and required shares")?;
        Ok(())
    });
    if result.is_err() {
        if fresh {
            if fs::read_dir(&path)?.next().is_none() {
                apps::remove_dataset(apps, pool, &placement.dataset, &path);
            }
        } else {
            if previous.exists() {
                fs::rename(&previous, apps.dir(id))?;
            }
            if !running.is_empty() {
                job.restart_allowed()?;
                mounted(apps, pool, id)?;
                runtime::compose(id, &apps.compose_file(id), &["up", "--detach"])
                    .map_err(|_| "Failed to restart the previous app")?;
            }
        }
    } else if previous.exists() {
        fs::remove_dir_all(previous)?;
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn successful_replace_and_failed_activation_roll_back_whole_directories() {
        let source = tempfile::tempdir().unwrap();
        let live = tempfile::tempdir().unwrap();
        fs::create_dir(source.path().join("data")).unwrap();
        fs::write(source.path().join("data/report"), b"before").unwrap();
        fs::write(live.path().join("current"), b"after").unwrap();
        let archive = tempfile::NamedTempFile::new().unwrap();
        let job = Job::default();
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
            replace(live.path(), read(), &job, &[], |_| Err(
                "Failed health check".into()
            ))
            .is_err()
        );
        assert_eq!(fs::read(live.path().join("current")).unwrap(), b"after");
        assert!(!live.path().join("data").exists());
        replace(live.path(), read(), &job, &[], |_| Ok(())).unwrap();
        assert_eq!(
            fs::read(live.path().join("data/report")).unwrap(),
            b"before"
        );
        assert!(!live.path().join("current").exists());
    }
}
