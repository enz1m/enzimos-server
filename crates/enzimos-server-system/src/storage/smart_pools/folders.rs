//! The private subvolume path is derived from the immutable folder ID.
//! An owner-visible name is never used as a path below the area root.
use super::jobs::{Job, Observation, Provider, Step};
use super::linux::{command, mounted};
use super::{
    Folder, Layout, RecordDisk, Result, Revision, Store, invalid, nonce, require, unavailable,
};
use crate::storage::valid_name;
use enzimos_server_protocol::SmartOperation::{self, *};
use serde_json::Value;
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
) -> Result<(SmartOperation, Vec<Step>)> {
    let op = validate(kind, layout, p)?;
    if op == SmartFolderCreate {
        return Ok((
            op,
            vec![Step::CreateFolder {
                area: p["area"].as_str().ok_or_else(|| invalid("no area"))?.into(),
                name: name(&p["name"])?,
                folder: nonce()?,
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
        let (operation, steps) = steps(kind, layout, &plan["params"], crate::storage::now())?;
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
