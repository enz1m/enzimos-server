//! Restores cut short by a crash or a power cut. A mark is saved before the
//! first file moves, so that the earlier data goes back before its app starts.
use super::{Apps, File, Job, Result, custom, edit, fs, json, reason, record_run, storage};
use crate::apps::{boundary, docker_storage, private_dir, remove_dataset, runtime, write_private};
use serde::{Deserialize, Serialize};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, atomic::Ordering::Acquire};

/// The names of restore folders inside app data start like this. One without
/// a mark can hold the only copy of older data, so it is left alone.
pub(super) const STAGE: &str = ".restore-";
const REFUSED: &str = "A restore of this app was interrupted. Its earlier data must go back first";

#[derive(Default, Serialize, Deserialize)]
pub(super) struct Mark {
    job: String,
    item: String,
    pub(super) pool: String,
    pub(super) dataset: String,
    root: PathBuf,
    stage: OsString,
    /// What the backup puts into `root`.
    names: Vec<OsString>,
    returning: bool,
    pub(super) running: Vec<String>,
    pub(super) fresh: bool,
    #[serde(default)]
    pub(super) restore_point: Option<String>,
    /// The restore succeeded. Only the earlier data is left to delete.
    done: bool,
    #[serde(default)]
    temporary: Option<u64>,
    #[serde(skip)]
    file: PathBuf,
    /// The earlier data is still in the restore folder.
    #[serde(skip)]
    pub(super) stuck: bool,
    #[serde(skip)]
    pub(super) space: Option<custom::RestoreSpace>,
}

fn file(state: &Path, item: &str) -> PathBuf {
    state
        .join("restores")
        .join(format!("{}.json", item.replace(':', "-")))
}

fn exists(path: &Path) -> bool {
    path.symlink_metadata().is_ok()
}

impl Mark {
    pub(super) fn new(state: &Path, item: &str, job: &Job) -> Self {
        Self {
            job: job.id.clone(),
            item: item.into(),
            file: file(state, item),
            ..Self::default()
        }
    }

    pub(super) fn start(&mut self, root: &Path, stage: &Path) -> Result<()> {
        self.root = root.into();
        self.temporary = self.space.as_ref().map(|space| space.temporary);
        self.stage = stage.file_name().ok_or("No restore folder")?.into();
        self.names.clear();
        self.returning = false;
        self.save()
    }

    pub(super) fn moving(&mut self, names: Vec<OsString>) -> Result<()> {
        self.names = names;
        self.sync()?;
        self.save()
    }

    fn save(&self) -> Result<()> {
        let dir = self.file.parent().ok_or("No restore record folder")?;
        private_dir(dir).map_err(reason)?;
        write_private(&self.file, &serde_json::to_vec(self)?).map_err(reason)?;
        File::open(dir)?.sync_all()?;
        File::open(dir.parent().ok_or("No state folder")?)?.sync_all()?;
        Ok(())
    }

    pub(super) fn clear(&self) -> Result<()> {
        // The atomic writer can leave an empty temporary file on a full disk.
        let _ = fs::remove_file(self.file.with_extension("tmp"));
        match fs::remove_file(&self.file) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
            _ => {}
        }
        if let Some(dir) = self.file.parent().filter(|d| d.exists()) {
            File::open(dir)?.sync_all()?;
        }
        Ok(())
    }

    fn sync(&self) -> Result<()> {
        Ok(rustix::fs::syncfs(&File::open(&self.root)?)?)
    }

    fn drop_stage(&self) -> Result<()> {
        match fs::remove_dir_all(self.root.join(&self.stage)) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
            _ => self.sync(),
        }
    }

    /// The restored app works: the earlier data can go.
    pub(super) fn finish(&mut self) -> Result<()> {
        // On failure the mark decides later which data stays, so data and
        // definition can't end up from different sides.
        self.stuck = true;
        if let Err(error) = self.commit() {
            self.done = false;
            return Err(format!("Restore unfinished. Free space on the server’s system disk so it can recover. {error}").into());
        }
        self.drop_stage()?;
        self.stuck = false;
        Ok(())
    }

    pub(super) fn needs_rollback(&self) -> bool {
        self.stuck && !self.done
    }

    fn commit(&mut self) -> Result<()> {
        self.sync()?;
        if let Some(state) = self.file.ancestors().nth(2) {
            rustix::fs::syncfs(&File::open(state)?)?;
        }
        self.done = true;
        self.save()
    }

    /// Puts the earlier data back, from wherever the restore stopped. It can
    /// be interrupted and run again.
    pub(super) fn put_back(&mut self) -> Result<()> {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let stage = self.root.join(&self.stage);
        let (new, prior) = (stage.join("new"), stage.join("prior"));
        // The folder with the earlier data goes last.
        if !prior.try_exists()? {
            return self.drop_stage();
        }
        let meta = stage.symlink_metadata()?;
        if !meta.is_dir()
            || meta.uid() != nix::unistd::geteuid().as_raw()
            || meta.permissions().mode() & 0o077 != 0
        {
            return Err("The restore folder was changed".into());
        }
        // Once earlier data is back in `root`, it looks like restored data.
        if !self.returning {
            for name in &self.names {
                if exists(&self.root.join(name)) && !exists(&new.join(name)) {
                    fs::rename(self.root.join(name), new.join(name))?;
                }
            }
            self.sync()?;
            self.returning = true;
            if let Err(e) = self.save() {
                self.returning = false;
                return Err(e);
            }
        }
        let mut entries = fs::read_dir(&prior)?.collect::<std::io::Result<Vec<_>>>()?;
        entries.sort_by_key(fs::DirEntry::file_name);
        for entry in entries {
            let (live, aside) = (
                self.root.join(entry.file_name()),
                new.join(entry.file_name()),
            );
            if exists(&live) {
                if exists(&aside) {
                    return Err("Two copies of the same data".into());
                }
                fs::rename(&live, aside)?;
            }
            fs::rename(entry.path(), live)?;
        }
        self.sync()?;
        fs::remove_dir(&prior)?;
        self.drop_stage()
    }
}

pub(super) fn earlier_definition(apps: &Apps, id: &str, job: &str) -> Result<()> {
    let previous = apps.state.join(format!("prior-{job}"));
    if previous.exists() {
        if apps.dir(id).exists() {
            fs::remove_dir_all(apps.dir(id))?;
        }
        fs::rename(&previous, apps.dir(id))?;
    }
    Ok(())
}

/// Whether an app must not start because its data can be half restored.
pub(crate) fn unsettled(state: &Path, item: &str) -> bool {
    let Ok(raw) = fs::read(file(state, item)) else {
        return exists(&file(state, item));
    };
    !serde_json::from_slice::<Mark>(&raw).is_ok_and(|m| m.done || at_work(&m.job))
}

/// A committed restore may still be waiting for the filesystem to free blocks.
pub(crate) fn cleaning_limit(id: &str, root: &Path) -> Option<u64> {
    let apps = Apps::system(crate::storage::state::StateFiles::system());
    let raw = fs::read(file(&apps.state, &format!("custom:{id}"))).ok()?;
    let mark: Mark = serde_json::from_slice(&raw).ok()?;
    mark.temporary.filter(|_| mark.done && mark.root == root)
}

pub(crate) fn refuse_pending(state: &Path, item: &str) -> std::result::Result<(), String> {
    if exists(&file(state, item)) {
        return Err(REFUSED.into());
    }
    Ok(())
}

pub(crate) fn refuse(state: &Path, item: &str) -> std::result::Result<(), String> {
    if unsettled(state, item) {
        return Err(REFUSED.into());
    }
    Ok(())
}

fn at_work(job: &str) -> bool {
    let active = super::ACTIVE.lock().unwrap_or_else(|e| e.into_inner());
    active
        .as_ref()
        .is_some_and(|j| j.id == job && !j.done.load(Acquire))
}

/// Ends an interrupted restore of `item`, if there is one.
pub(crate) fn settle(apps: &Apps, item: &str) -> Result<()> {
    static ONE: Mutex<()> = Mutex::new(());
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let path = file(&apps.state, item);
    if !exists(&path) {
        return Ok(());
    }
    let mut mark: Mark = serde_json::from_slice(&fs::read(&path)?)?;
    if at_work(&mark.job) {
        return Ok(());
    }
    mark.file = path;
    let (kind, id) = item.split_once(':').ok_or("Invalid workload")?;
    let back = match kind {
        "custom" => custom::settle(
            id,
            &mark.root.clone(),
            mark.done,
            mark.restore_point.clone().as_deref(),
            |committed| {
                mark.done |= committed;
                if mark.done {
                    return mark.drop_stage().map_err(|e| e.to_string());
                }
                mark.put_back().map_err(|e| e.to_string())
            },
        )?,
        _ => settle_app(apps, id, &mut mark)?,
    };
    mark.clear()?;
    if !back || mark.done {
        return Ok(());
    }
    tracing::info!(item, "put back the data from before an interrupted restore");
    let mut status = if mark.fresh {
        "Restore interrupted. Restore the app again."
    } else {
        "Restore interrupted. The earlier data is back."
    }
    .to_owned();
    if !mark.fresh && !mark.running.is_empty() {
        let mut args = vec!["up", "--detach"];
        args.extend(mark.running.iter().map(String::as_str));
        if runtime::backup_compose(id, &apps.compose_file(id), &args).is_err() {
            status.push_str(" Start the app again under Apps.");
        }
    }
    edit(apps, |s| {
        let last = s.last.entry(item.into()).or_insert(json!({}));
        record_run(last, crate::vms::now(), "restore", &status, false);
    })
}

pub(crate) fn before_removal(apps: &Apps, item: &str) -> std::result::Result<(), String> {
    settle(apps, item)
        .map_err(|e| format!("Finish restore recovery before removing this app: {e}"))?;
    refuse_pending(&apps.state, item)
}

fn settle_app(apps: &Apps, id: &str, mark: &mut Mark) -> Result<bool> {
    let previous = apps.state.join(format!("prior-{}", mark.job));
    let root = mark.root.clone();
    let root = root.to_str().ok_or("Invalid app data path")?;
    if !storage::mounted_exactly(&apps.storage, &mark.dataset, root) {
        return Err("App data is not mounted".into());
    }
    boundary::directory(&mark.root).map_err(reason)?;
    if mark.done {
        mark.drop_stage()?;
        if previous.exists() {
            fs::remove_dir_all(previous)?;
        }
        return Ok(true);
    }
    if !mark.fresh && !previous.exists() && !apps.dir(id).exists() {
        mark.put_back()?;
        return Ok(false);
    }
    docker_storage(apps, &mark.pool).map_err(reason)?;
    runtime::start_docker("60s").map_err(|error| {
        tracing::warn!(id, detail = %error.1, "Docker was not ready for restore recovery");
        "Docker isn't ready yet. This restore hasn't changed any files. Try again in a few minutes."
    })?;
    let compose = apps.compose_file(id);
    if compose.exists() {
        runtime::backup_compose(id, &compose, &["down", "--remove-orphans"]).map_err(reason)?;
    }
    if mark.fresh && apps.dir(id).exists() {
        fs::remove_dir_all(apps.dir(id))?;
    }
    earlier_definition(apps, id, &mark.job)?;
    mark.put_back()?;
    if mark.fresh && fs::read_dir(root)?.next().is_none() {
        remove_dataset(apps, &mark.pool, &mark.dataset, root);
    }
    Ok(true)
}

/// Ends every interrupted restore whose app data is there again, and starts the
/// apps that stood still for a backup.
pub fn settle_all(apps: &Apps) {
    let Ok(_change) = super::CHANGE.try_lock() else {
        return;
    };
    let entries = fs::read_dir(apps.state.join("restores"));
    for entry in entries.into_iter().flatten().flatten() {
        let item = fs::read(entry.path())
            .ok()
            .and_then(|raw| serde_json::from_slice::<Mark>(&raw).ok())
            .map(|m| m.item);
        let Some(item) = item else {
            tracing::warn!(file = ?entry.file_name(), "unreadable restore record");
            continue;
        };
        if let Err(e) = settle(apps, &item) {
            tracing::warn!(item, %e, "an interrupted restore is not settled yet");
        }
    }
    super::workloads::resume_paused(apps, None);
    crate::apps::stop_after_checks(apps);
}
