//! The private subvolume path is derived from the immutable folder ID.
//! An owner-visible name is never used as a path below the area root.
use super::jobs::{Job, Observation, Provider, Step};
use super::journal::Journal;
use super::linux::{command, mounted};
use super::{
    Folder, Layout, RecordDisk, Result, Revision, Store, invalid, nonce, require, unavailable,
};
use crate::storage::valid_name;
use enzimos_server_protocol::SmartOperation::{self, *};
use serde_json::Value;
use std::collections::BTreeSet;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

fn folder<'a>(layout: &'a Layout, id: &str) -> Result<&'a Folder> {
    layout
        .folders
        .iter()
        .find(|f| f.id == id)
        .ok_or_else(|| invalid("unknown folder"))
}
fn name(value: &Value) -> Result<String> {
    value
        .as_str()
        .filter(|v| valid_name(v))
        .map(str::to_owned)
        .ok_or_else(|| invalid("invalid folder name"))
}
fn free_name(layout: &Layout, name: &str) -> Result<()> {
    require(
        !layout
            .folders
            .iter()
            .any(|f| f.name == name && f.retained_until.is_none()),
        "folder name is taken",
    )
}

pub(super) fn validate(kind: &str, layout: &Layout, p: &Value) -> Result<SmartOperation> {
    if kind == "smart-folder-create" {
        require(
            layout.folders.len() < 1024 && layout.areas.iter().any(|a| p["area"] == a.fs_uuid),
            "unknown area or folder limit",
        )?;
        free_name(layout, &name(&p["name"])?)?;
        return Ok(SmartFolderCreate);
    }
    let f = folder(
        layout,
        p["folder"]
            .as_str()
            .ok_or_else(|| invalid("missing folder"))?,
    )?;
    require(p["confirm"] == f.name, "type the folder name to confirm")?;
    match (kind, f.retained_until) {
        ("smart-folder-snapshot", None) if f.snapshots.len() < 256 => Ok(SmartFolderSnapshot),
        ("smart-folder-delete", None) => Ok(SmartFolderDelete),
        ("smart-folder-restore-retained", Some(_)) if f.retained_from.is_some() => {
            free_name(layout, &name(&p["name"])?)?;
            Ok(SmartFolderRestoreRetained)
        }
        ("smart-folder-accept-conversion", Some(_)) if f.retained_from.is_some() => {
            Ok(SmartFolderAcceptConversion)
        }
        ("smart-folder-restore-deleted", Some(_)) if f.retained_from.is_none() => {
            free_name(layout, &name(&p["name"])?)?;
            Ok(SmartFolderRestoreDeleted)
        }
        ("smart-folder-purge-deleted", Some(_)) => Ok(SmartFolderPurgeDeleted),
        _ => Err(invalid("unexpected folder state")),
    }
}

pub(super) fn steps(
    kind: &str,
    layout: &Layout,
    p: &Value,
    now: i64,
    stage_id: Option<String>,
) -> Result<(SmartOperation, Vec<Step>)> {
    let op = validate(kind, layout, p)?;
    if op == SmartFolderCreate {
        return Ok((
            op,
            vec![Step::CreateFolder {
                area: p["area"].as_str().ok_or_else(|| invalid("no area"))?.into(),
                name: name(&p["name"])?,
                folder: stage_id.map_or_else(nonce, Ok)?,
            }],
        ));
    }
    let f = folder(
        layout,
        p["folder"].as_str().ok_or_else(|| invalid("no folder"))?,
    )?;
    if op == SmartFolderSnapshot {
        // A Btrfs snapshot is atomic, so the folder can stay in use.
        return Ok((
            op,
            vec![Step::Snapshot {
                area: f.area.clone(),
                folder: f.id.clone(),
                created: now,
                target: nonce()?,
                automatic: serde_json::from_value(p["automatic"].clone()).unwrap_or_default(),
            }],
        ));
    }
    let mut list = Vec::new();
    // A deleted folder is closed already, and its name may be in use again.
    if f.retained_until.is_none() {
        list.push(Step::Fence {
            folder: f.id.clone(),
        });
        list.push(Step::UnmountFolder {
            folder: f.id.clone(),
        });
    }
    list.push(match op {
        SmartFolderDelete => Step::Retain {
            folder: f.id.clone(),
            until: Some(
                now.checked_add(7 * 86400)
                    .ok_or_else(|| invalid("invalid expiry"))?,
            ),
            name: f.name.clone(),
        },
        SmartFolderRestoreDeleted | SmartFolderRestoreRetained => Step::Retain {
            folder: f.id.clone(),
            until: None,
            name: name(&p["name"])?,
        },
        SmartFolderPurgeDeleted | SmartFolderAcceptConversion => Step::RemoveFolder {
            folder: f.id.clone(),
            area: f.area.clone(),
            subvolume: f.subvolume_id,
        },
        _ => return Err(invalid("unsupported folder operation")),
    });
    Ok((op, list))
}

pub(super) fn location(j: &Job, area: &str, id: &str, deleted: bool) -> Result<String> {
    require(crate::operation::valid_id(id), "bad folder binding")?;
    let dir = if j.layout.areas.iter().any(|a| a.fs_uuid == area) {
        super::activation::path(&j.pool, area)
    } else if let Some(ps) = j.layout.parity_sets.iter().find(|ps| ps.fs_uuid == area) {
        super::parity::mount_path(&j.pool, &ps.home_id)
    } else if let Some(fm) = j.layout.fast_mirrors.iter().find(|fm| fm.fs_uuid == area) {
        super::ssd_tier::fast_mirror_mount_path(&j.pool, &fm.home_id)
    } else {
        return Err(invalid("bad folder binding"));
    };
    require(mounted(&dir, area, 5)?, "wrong folder home")?;
    let prefix = if deleted { ".deleted-" } else { "f" };
    Ok(format!("{dir}/{prefix}{id}"))
}

pub(super) fn identity(path: &str) -> Result<Option<(u64, String)>> {
    match std::fs::symlink_metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(unavailable(e)),
        Ok(m) => require(m.is_dir() && m.ino() == 256, "expected btrfs subvolume")?,
    }
    let out = command("btrfs", &["subvolume", "show", path])?;
    let field = |key: &str| {
        out.lines()
            .filter_map(|s| s.split_once(':'))
            .find(|(k, _)| k.trim() == key)
            .map(|(_, v)| v.trim())
            .ok_or_else(|| invalid("unreadable subvolume identity"))
    };
    let id = field("Subvolume ID")?.parse().map_err(invalid)?;
    let uuid = field("UUID")?;
    require(
        id >= 256 && super::records::guid(uuid),
        "invalid subvolume identity",
    )?;
    Ok(Some((id, uuid.into())))
}

pub(super) fn check(path: &str, f: &Folder) -> Result<bool> {
    let Some((id, uuid)) = identity(path)? else {
        return Ok(false);
    };
    require(
        id == f.subvolume_id && uuid == f.subvolume_uuid,
        "subvolume replaced",
    )?;
    Ok(true)
}

fn waiting_path(pool: &str) -> String {
    format!("pools/{pool}/folders-waiting")
}

/// Whether an import left folders to put back once their storage is open.
pub(super) fn waiting(j: &Journal, pool: &str) -> Result<bool> {
    let path = waiting_path(pool);
    Ok(j.exists(&path)? && !j.single::<BTreeSet<String>>(&path)?.is_empty())
}

/// Moving a folder to another area sets the original aside before the records
/// change. If the old server stopped in between, they still name the original.
/// One folder that can't be reached never keeps the others closed.
pub(super) fn put_back(j: &Journal, pool: &str, layout: &Layout) -> Result<()> {
    let mut later = BTreeSet::new();
    let mut lost = false;
    for f in layout.folders.iter().filter(|f| f.retained_until.is_none()) {
        if !layout.areas.iter().any(|a| a.fs_uuid == f.area) {
            continue;
        }
        match in_place(pool, f) {
            Ok(true) => {}
            Ok(false) => {
                tracing::warn!(pool, folder = %f.name, "folder missing from its storage");
                lost = true;
            }
            Err(e) => {
                tracing::warn!(pool, folder = %f.name, %e, "folder not put back yet");
                later.insert(f.id.clone());
            }
        }
    }
    if !later.is_empty() || waiting(j, pool)? {
        j.replace(&waiting_path(pool), &later)?;
    }
    if later.is_empty() && !lost {
        for a in &layout.areas {
            if let Err(e) = tidy(pool, layout, &a.fs_uuid) {
                tracing::warn!(pool, area = %a.fs_uuid, %e, "unfinished copies not removed");
            }
        }
    }
    Ok(())
}

fn in_place(pool: &str, f: &Folder) -> Result<bool> {
    let root = super::activation::path(pool, &f.area);
    require(mounted(&root, f.area.as_str(), 5)?, "folder home not open")?;
    let path = format!("{root}/f{}", f.id);
    if identity(&path)?.is_some() {
        return Ok(true);
    }
    for entry in std::fs::read_dir(&root).map_err(unavailable)? {
        let aside = entry.map_err(unavailable)?.path();
        let Some(aside) = aside.to_str().filter(|p| p.contains("/.deleted-")) else {
            continue;
        };
        if identity(aside)? != Some((f.subvolume_id, f.subvolume_uuid.clone())) {
            continue;
        }
        nix::fcntl::renameat2(
            nix::fcntl::AT_FDCWD,
            aside,
            nix::fcntl::AT_FDCWD,
            path.as_str(),
            nix::fcntl::RenameFlags::RENAME_NOREPLACE,
        )
        .map_err(unavailable)?;
        command("btrfs", &["filesystem", "sync", &root])?;
        return Ok(true);
    }
    Ok(false)
}

/// Removes what a move that never reached the records had copied. It takes
/// space and would stand in the way of the next move.
pub(super) fn tidy(pool: &str, layout: &Layout, area: &str) -> Result<()> {
    let root = super::activation::path(pool, area);
    let list = command("btrfs", &["subvolume", "list", "-quR", &root])?;
    for name in unfinished_copies(layout, area, &list) {
        super::conversion::remove(&format!("{root}/{name}"))?;
        tracing::info!(pool, area, name, "unfinished copy removed");
    }
    Ok(())
}

// Each line: ID N gen N top level N parent_uuid UUID received_uuid UUID uuid UUID path PATH
fn unfinished_copies(layout: &Layout, area: &str, list: &str) -> Vec<String> {
    let snapshots = || layout.folders.iter().flat_map(|f| &f.snapshots);
    let valid = |id: &&str| crate::operation::valid_id(id);
    list.lines()
        .filter_map(|line| {
            let value = |key: &str| {
                let mut words = line.split_whitespace();
                words.find(|w| *w == key).and_then(|_| words.next())
            };
            let name = value("path")?;
            let copy = if let Some(id) = name.strip_prefix(".history-").filter(valid) {
                // Only a move snapshots a snapshot or receives one.
                !snapshots().any(|s| s.id == id)
                    && (value("received_uuid")? != "-"
                        || snapshots().any(|s| value("parent_uuid") == Some(&s.subvolume_uuid)))
            } else if let Some(id) = name.strip_prefix('f').filter(valid) {
                layout
                    .folders
                    .iter()
                    .any(|f| f.id == id && f.retained_until.is_none() && f.area != area)
            } else {
                name.strip_prefix(".move-").filter(valid).is_some()
            };
            copy.then(|| name.to_owned())
        })
        .collect()
}

/// Only the records say that a folder is deleted. Earlier versions also
/// renamed it, and so does moving it to another layout.
fn deleted_at(j: &Job, f: &Folder) -> Result<Option<String>> {
    for renamed in [true, false] {
        let path = location(j, &f.area, &f.id, renamed)?;
        if check(&path, f)? {
            return Ok(Some(path));
        }
    }
    Ok(None)
}

pub(super) fn observe(j: &Job, step: &Step) -> Result<Observation> {
    use Observation::*;
    Ok(match step {
        Step::Snapshot { .. } => return super::snapshots::observe(j, step),
        Step::Transfer { .. } => return super::conversion::observe(j, step),
        Step::CreateFolder {
            area, folder: id, ..
        } => {
            if identity(&location(j, area, id, false)?)?.is_some() {
                After
            } else {
                Before
            }
        }
        Step::Retain {
            folder: id, until, ..
        } => {
            let f = folder(&j.layout, id)?;
            let target = until.is_some();
            let from = location(j, &f.area, id, !target)?;
            let to = location(j, &f.area, id, target)?;
            match (check(&from, f)?, check(&to, f)?) {
                (true, false) => Before,
                (false, true) => After,
                _ => Ambiguous,
            }
        }
        Step::RemoveFolder {
            area,
            folder: id,
            subvolume,
        } => {
            let f = folder(&j.layout, id)?;
            require(
                f.area == *area && f.subvolume_id == *subvolume && f.retained_until.is_some(),
                "wrong purge identity",
            )?;
            if deleted_at(j, f)?.is_none() && super::snapshots::paths(j, f)?.is_empty() {
                After
            } else {
                Before
            }
        }
        _ => Ambiguous,
    })
}

pub(super) fn apply(j: &Job, step: &Step) -> Result<()> {
    let path = match step {
        Step::Snapshot { .. } => return super::snapshots::apply(j, step),
        Step::Transfer { .. } => return super::conversion::apply(j, step),
        Step::CreateFolder {
            area, folder: id, ..
        } => {
            let path = location(j, area, id, false)?;
            command("btrfs", &["subvolume", "create", &path])?;
            path
        }
        Step::Retain {
            folder: id, until, ..
        } => {
            let f = folder(&j.layout, id)?;
            let target = until.is_some();
            let from = location(j, &f.area, id, !target)?;
            let to = location(j, &f.area, id, target)?;
            nix::fcntl::renameat2(
                nix::fcntl::AT_FDCWD,
                from.as_str(),
                nix::fcntl::AT_FDCWD,
                to.as_str(),
                nix::fcntl::RenameFlags::RENAME_NOREPLACE,
            )
            .map_err(unavailable)?;
            super::failpoint("rename")?;
            to
        }
        Step::RemoveFolder { folder: id, .. } => {
            let f = folder(&j.layout, id)?;
            // The snapshots go only once the folder is gone.
            for left in [
                Vec::from_iter(deleted_at(j, f)?),
                super::snapshots::paths(j, f)?,
            ] {
                if !left.is_empty() {
                    let mut args = vec!["subvolume", "delete", "--commit-after"];
                    args.extend(left.iter().map(String::as_str));
                    command("btrfs", &args)?;
                }
            }
            location(j, &f.area, id, true)?
        }
        _ => return Err(invalid("unexpected folder step")),
    };
    let root = Path::new(&path)
        .parent()
        .and_then(Path::to_str)
        .ok_or_else(|| invalid("missing root"))?;
    command("btrfs", &["filesystem", "sync", root])?;
    Ok(())
}

/// The records of a folder moved into Recently deleted, or back out of it.
fn moved(l: &mut Layout, id: &str, until: Option<i64>, name: &str) -> Result<()> {
    let f = l
        .folders
        .iter_mut()
        .find(|f| f.id == id)
        .ok_or_else(|| invalid("lost folder"))?;
    f.retained_until = until;
    f.retained_from = None;
    f.name = name.into();
    f.grants.clear();
    Ok(())
}

pub(super) fn changed(j: &Job, new: Option<(u64, String)>) -> Result<Layout> {
    let mut l = j.layout.clone();
    match j
        .steps
        .last()
        .ok_or_else(|| invalid("missing folder step"))?
    {
        Step::CreateFolder { area, folder, name } => {
            let (subvolume_id, subvolume_uuid) =
                new.ok_or_else(|| invalid("missing new folder"))?;
            l.folders.push(Folder {
                previous_versions: None,
                snapshots: vec![],
                retained_from: None,
                id: folder.clone(),
                area: area.clone(),
                name: name.clone(),
                subvolume_id,
                subvolume_uuid,
                grants: Vec::new(),
                retained_until: None,
            });
        }
        Step::Retain {
            folder,
            until,
            name,
        } => moved(&mut l, folder, *until, name)?,
        s @ Step::Snapshot { folder, .. } => {
            let snap = super::snapshots::binding(j, s)?;
            l.folders
                .iter_mut()
                .find(|f| f.id == *folder)
                .ok_or_else(|| invalid("missing snapshot source"))?
                .snapshots
                .push(snap);
        }
        Step::Transfer { .. } => return super::conversion::changed(j),
        Step::RemoveFolder { folder, .. } => l.folders.retain(|f| f.id != *folder),
        _ => return Err(invalid("unknown folder transition")),
    }
    Ok(l)
}

/// Whether an interrupted job only added a subvolume that nothing uses yet.
pub(super) fn additive(j: &Job) -> bool {
    matches!(
        j.steps.as_slice(),
        [Step::CreateFolder { .. } | Step::Snapshot { .. }]
    )
}

impl Store {
    /// Remove what an ended additive job left behind, unless it is recorded.
    pub(super) fn discard(&self, j: &Job) -> Result<()> {
        let recorded = &self.verified_layout(&j.pool)?.folders;
        match j.steps.as_slice() {
            [Step::CreateFolder { area, folder, .. }] => {
                require(
                    recorded.iter().all(|f| &f.id != folder),
                    "the folder is recorded",
                )?;
                super::conversion::remove(&location(j, area, folder, false)?)
            }
            [Step::Snapshot { area, target, .. }] => {
                require(
                    recorded
                        .iter()
                        .flat_map(|f| &f.snapshots)
                        .all(|s| &s.id != target),
                    "the snapshot is recorded",
                )?;
                super::snapshots::discard(j, area, target)
            }
            _ => Err(invalid("unexpected folder transition")),
        }
    }
}

impl Store {
    /// Add a folder or snapshot while people and apps keep writing. The caller
    /// holds Store, so no SMB write is in flight.
    pub(super) fn drive_live_folder(&mut self, job: &Job) -> Result<()> {
        let pool = &job.pool;
        require(
            additive(job) && self.pending_job(pool)?.as_ref() == Some(job),
            "not a live folder job",
        )?;
        let done = self
            .check_loss(pool)
            .and_then(|()| self.drive_mounted(job.clone()));
        self.settle_additive(job, done)
    }

    /// A failed folder or snapshot is finished if it was already recorded, and
    /// dropped otherwise. Left unfinished it would keep every share closed.
    pub(super) fn settle_additive(&mut self, job: &Job, done: Result<()>) -> Result<()> {
        let pool = &job.pool;
        if done.is_ok() || self.pending_job(pool)?.as_ref() != Some(job) {
            return done;
        }
        if self.history(pool)?.preparing() {
            self.assemble(pool, &[])?;
        }
        if self.history(pool)?.decided_job(job) {
            return self.resume_linux(pool);
        }
        self.discard_job(job)?;
        if let Err(e) = self.discard(job) {
            tracing::warn!(%pool, %e, "unfinished subvolume left behind");
        }
        done
    }

    /// Move a folder into Recently deleted, back out of it, or remove it for
    /// good. The records are the only thing that decides, so there is nothing
    /// to undo. A removal that stops halfway keeps its record and is repeated.
    pub(super) fn record_folder(
        &mut self,
        base: &Revision,
        layout: &Layout,
        kind: &str,
        plan: &Value,
    ) -> Result<()> {
        let (operation, steps) = steps(kind, layout, &plan["params"], crate::storage::now(), None)?;
        let job = Job {
            id: String::new(),
            pool: base.pool.clone(),
            base: Some(base.clone()),
            layout: layout.clone(),
            operation,
            plan_digest: super::records::digest(&super::records::encode(&(base, plan))?),
            steps,
        };
        let step = job
            .steps
            .last()
            .ok_or_else(|| invalid("missing folder step"))?;
        match step {
            // Deleting here only moves the record to Recently deleted. A
            // stopped repair may have no readable mount to inspect yet.
            Step::Retain { folder: id, .. }
                if operation == SmartFolderDelete
                    && super::parity::rebuild::pending(&self.journal, &base.pool)?
                        .and_then(|job| job.read_view(layout, &folder(layout, id).ok()?.area))
                        .is_some() => {}
            Step::Retain { folder: id, .. } => {
                let from = deleted_at(&job, folder(layout, id)?)?;
                let from = from.ok_or_else(|| invalid("the folder's files are missing"))?;
                // An earlier version left it under another name.
                if operation == SmartFolderRestoreDeleted
                    && observe(&job, step)? == Observation::Before
                {
                    tracing::debug!(%from, "deleted folder gets its name back");
                    apply(&job, step)?;
                }
            }
            Step::RemoveFolder { area, .. } => {
                if let Some(set) = layout.parity_sets.iter().find(|p| p.fs_uuid == *area) {
                    super::parity::session::writable(&self.journal, &base.pool, set)?;
                }
                self.check_loss(&base.pool)?;
                if observe(&job, step)? == Observation::Before {
                    apply(&job, step)?;
                }
                super::pause("folder-removed");
            }
            _ => return Err(invalid("unexpected folder transition")),
        }
        let next = changed(&job, None)?;
        let disks = layout
            .members
            .iter()
            .cloned()
            .map(RecordDisk::open)
            .collect::<Result<Vec<_>>>()?;
        self.commit(
            &base.pool,
            Some(base),
            operation,
            &job.plan_digest,
            &next,
            &disks,
        )?;
        Ok(())
    }

    /// Only the record knows the name of a folder, so nothing moves.
    pub(super) fn rename_unfinished(
        &mut self,
        base: &Revision,
        mut layout: Layout,
        id: &str,
        name: &str,
    ) -> Result<()> {
        require(valid_name(name), "invalid folder name")?;
        free_name(&layout, name)?;
        let of = layout
            .folders
            .iter_mut()
            .find(|f| f.id == id && f.retained_until.is_none())
            .filter(|f| super::bring::unfinished(&f.name) && f.grants.is_empty())
            .ok_or_else(|| invalid("not an unfinished folder"))?;
        of.name = name.into();
        let disks = layout
            .members
            .iter()
            .cloned()
            .map(RecordDisk::open)
            .collect::<Result<Vec<_>>>()?;
        let digest = super::records::digest(&super::records::encode(&(base, id, name))?);
        self.commit(
            &base.pool,
            Some(base),
            SmartFolderCreate,
            &digest,
            &layout,
            &disks,
        )?;
        drop(disks);
        self.advance_live(base)
    }

    /// Tell live shares about a commit that kept their folders and epochs.
    pub(super) fn advance_live(&self, base: &Revision) -> Result<()> {
        use super::writers::cohort::Cohort;
        let pool = &base.pool;
        let layout = self.verified_layout(pool)?;
        let tip = self
            .history(pool)?
            .tip()
            .cloned()
            .ok_or_else(|| invalid("missing head"))?;
        super::readiness::advance_writers(base, &tip, &layout)?;
        Cohort::advance_pool_heads(pool, &tip);
        Ok(())
    }

    pub(super) fn run_folder(&mut self, j: &Job, provider: &mut impl Provider) -> Result<()> {
        let base = j
            .base
            .as_ref()
            .ok_or_else(|| invalid("no folder revision"))?;
        let pool = &j.pool;
        require(
            matches!(self.reconcile(pool)?,super::Assembly::Fenced(ref id) if id==&j.id),
            "folder job not fenced",
        )?;
        let h = self.history(pool)?;
        if h.tip() == Some(base) {
            self.execute(j, provider)?;
        }
        let new = if let Some(Step::CreateFolder { area, folder, .. }) = j.steps.last() {
            identity(&location(j, area, folder, false)?)?
        } else {
            None
        };
        let next = changed(j, new)?;
        let disks = next
            .members
            .iter()
            .cloned()
            .map(RecordDisk::open)
            .collect::<Result<Vec<_>>>()?;
        self.finish_folder(j, &next, &disks)
    }

    pub(super) fn finish_folder(
        &mut self,
        j: &Job,
        next: &Layout,
        disks: &[RecordDisk],
    ) -> Result<()> {
        let pool = &j.pool;
        require(
            self.pending_job(pool)?.as_ref() == Some(j),
            "folder job changed",
        )?;
        let base = j.base.as_ref().ok_or_else(|| invalid("missing base"))?;
        let h = self.history(pool)?;
        require(h.settled(), "unreconciled folder records")?;
        if h.tip() == Some(base) {
            self.commit_layout(pool, Some(base), j.operation, &j.plan_digest, next, disks)?;
        } else {
            let expected = super::records::digest(&super::records::encode(next)?);
            require(
                h.tip().is_some_and(|r| {
                    r.generation == base.generation + 1
                        && r.parent.as_ref() == Some(&base.digest)
                        && r.digest == expected
                }),
                "folder commit diverged",
            )?;
        }
        for disk in disks {
            disk.sync()?;
        }
        self.end_job(j)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_in_closed_storage_waits_without_blocking_the_import() {
        let (_dir, mut s, pool, mut l, d, _f) = super::super::tests::setup();
        l.folders.push(Folder {
            previous_versions: None,
            snapshots: vec![],
            retained_from: None,
            id: nonce().unwrap(),
            name: "docs".into(),
            area: l.areas[0].fs_uuid.clone(),
            subvolume_id: 257,
            subvolume_uuid: super::super::tests::member(3).data_guid,
            grants: vec![],
            retained_until: None,
        });
        super::super::tests::create(&mut s, &pool, &l, &d).unwrap();
        assert!(!waiting(&s.journal, &pool).unwrap());
        put_back(&s.journal, &pool, &l).unwrap();
        assert!(waiting(&s.journal, &pool).unwrap());
    }

    #[test]
    fn only_copies_of_an_unrecorded_move_are_unfinished() {
        let (_dir, _s, _pool, mut l, _d, _f) = super::super::tests::setup();
        let id = |n: u32| format!("{n:032x}");
        let uuid = |n: u32| format!("20000000-0000-0000-0000-{n:012x}");
        let (source, target) = (uuid(1), uuid(2));
        let folder = |n: u32, until| Folder {
            previous_versions: None,
            snapshots: vec![super::super::records::Snapshot {
                id: id(n + 100),
                subvolume_id: 300,
                subvolume_uuid: uuid(n + 100),
                created: 1,
                automatic: vec![],
            }],
            retained_from: None,
            id: id(n),
            name: format!("folder{n}"),
            area: source.clone(),
            subvolume_id: 257,
            subvolume_uuid: uuid(n + 10),
            grants: vec![],
            retained_until: until,
        };
        l.folders = vec![folder(1, None), folder(2, Some(9))];
        let line = |parent: &str, received: &str, path: &str| {
            format!(
                "ID 260 gen 9 top level 5 parent_uuid {parent} received_uuid {received} uuid {} path {path}\n",
                uuid(50)
            )
        };
        let list = [
            line("-", "-", &format!("f{}", id(1))),
            line("-", "-", &format!("f{}", id(2))),
            line("-", "-", &format!("f{}", id(3))),
            line("-", "-", &format!(".deleted-{}", id(4))),
            line(&uuid(11), "-", &format!(".move-{}", id(5))),
            line(&uuid(11), "-", &format!(".history-{}", id(101))),
            line("-", &uuid(77), &format!(".history-{}", id(102))),
            line(&uuid(11), "-", &format!(".history-{}", id(6))),
            line(&uuid(101), "-", &format!(".history-{}", id(7))),
            line("-", &uuid(78), &format!(".history-{}", id(8))),
        ]
        .concat();
        let copies = [
            format!(".move-{}", id(5)),
            format!(".history-{}", id(7)),
            format!(".history-{}", id(8)),
        ];
        assert_eq!(unfinished_copies(&l, &source, &list), copies);
        // The records place the live folder elsewhere, so nobody ever used this one.
        let mut there = vec![format!("f{}", id(1))];
        there.extend(copies);
        assert_eq!(unfinished_copies(&l, &target, &list), there);
    }
}
