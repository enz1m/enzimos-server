//! Offline transfer. No received tree is live before the record decision.
//! The original becomes a separate grant-free retained folder.
use super::jobs::{Job, Observation, Step};
use super::linux::{command, mounted};
use super::manifest::{CopyKind, copy_matches, manifest};
use super::{Folder, Layout, Result, activation, folders, invalid, nonce, require, unavailable};
use serde_json::{Value, json};
use std::process::{Command, Stdio};

pub(super) fn plan(pool: &str, l: &Layout, p: &Value) -> Result<Value> {
    let f = l
        .folders
        .iter()
        .find(|f| p["folder"] == f.id && f.retained_until.is_none())
        .ok_or_else(|| invalid("missing live folder"))?;
    let a = l
        .areas
        .iter()
        .find(|a| p["target"] == a.fs_uuid && a.fs_uuid != f.area)
        .ok_or_else(|| invalid("select another preset area"))?;
    require(
        p["confirm"] == f.name && l.folders.len() < 1024,
        "confirm the source folder and reserve a retention slot",
    )?;
    let root = activation::path(pool, &f.area);
    let src = format!("{root}/f{}", f.id);
    require(
        mounted(&root, &f.area, 5)? && folders::check(&src, f)?,
        "source changed",
    )?;
    let (digest, live) = manifest(&src)?;
    let bound = super::snapshots::bound(pool, l, f, live)?;
    require(
        super::growth::transfer_budget(pool, l, a)? >= bound,
        "grow the target before conversion",
    )?;
    Ok(json!({"folder":f.id,"target":a.fs_uuid,"manifest":digest,"bound":bound,"retentionDays":14}))
}
pub(super) fn steps(p: &Value, now: i64) -> Result<Vec<Step>> {
    let folder: String = serde_json::from_value(p["folder"].clone()).map_err(invalid)?;
    Ok(vec![
        Step::Fence {
            folder: folder.clone(),
        },
        Step::UnmountFolder {
            folder: folder.clone(),
        },
        Step::Transfer {
            folder,
            target: serde_json::from_value(p["target"].clone()).map_err(invalid)?,
            retained: nonce()?,
            until: now
                .checked_add(14 * 86400)
                .ok_or_else(|| invalid("bad expiry"))?,
            manifest: serde_json::from_value(p["manifest"].clone()).map_err(invalid)?,
            bound: serde_json::from_value(p["bound"].clone()).map_err(invalid)?,
        },
    ])
}
struct Paths<'a> {
    f: &'a Folder,
    src: String,
    old: String,
    dst: String,
    snap: String,
    recv: String,
    root: String,
    hash: &'a str,
}
fn paths<'a>(j: &'a Job, s: &'a Step) -> Result<Paths<'a>> {
    let Step::Transfer {
        folder,
        target,
        retained,
        manifest,
        ..
    } = s
    else {
        return Err(invalid("wrong transfer step"));
    };
    let f = j
        .layout
        .folders
        .iter()
        .find(|f| f.id == *folder && f.retained_until.is_none())
        .ok_or_else(|| invalid("source missing"))?;
    require(
        f.area != *target && !j.layout.folders.iter().any(|f| f.id == *retained),
        "bad transfer target",
    )?;
    let root = activation::path(&j.pool, target);
    Ok(Paths {
        f,
        src: folders::location(j, &f.area, folder, false)?,
        old: folders::location(j, &f.area, retained, true)?,
        dst: folders::location(j, target, folder, false)?,
        snap: format!("{}/.move-{retained}", activation::path(&j.pool, &f.area)),
        recv: format!("{root}/.move-{retained}"),
        root,
        hash: manifest,
    })
}
pub(super) fn field(path: &str, name: &str) -> Result<String> {
    command("btrfs", &["subvolume", "show", path])?
        .lines()
        .filter_map(|s| s.split_once(':'))
        .find(|(k, _)| k.trim() == name)
        .map(|(_, v)| v.trim().to_owned())
        .ok_or_else(|| invalid("missing snapshot lineage"))
}
pub(super) fn transfer(snapshot: &str, root: &str) -> Result<()> {
    let mut send = Command::new("btrfs")
        .args(["send", snapshot])
        .stdout(Stdio::piped())
        .spawn()
        .map_err(unavailable)?;
    let stream = send
        .stdout
        .take()
        .ok_or_else(|| invalid("no send stream"))?;
    let recv = Command::new("btrfs")
        .args(["receive", root])
        .stdin(stream)
        .status();
    if recv.is_err() {
        let _ = send.kill();
    }
    let status = send.wait().map_err(unavailable)?;
    require(
        status.success() && recv.map_err(unavailable)?.success(),
        "transfer failed, source retained",
    )
}
pub(super) fn remove(path: &str) -> Result<()> {
    if folders::identity(path)?.is_some() {
        command("btrfs", &["subvolume", "delete", "--commit-after", path])?;
    }
    Ok(())
}
pub(super) fn observe(j: &Job, s: &Step) -> Result<Observation> {
    let p = paths(j, s)?;
    match (folders::check(&p.src, p.f)?, folders::check(&p.old, p.f)?) {
        (true, false) => Ok(Observation::Before),
        (false, true) => {
            require(
                folders::identity(&p.dst)?.is_some(),
                "transfer verification failed",
            )?;
            if folders::identity(&p.snap)?.is_some() || folders::identity(&p.recv)?.is_some() {
                Ok(Observation::Before)
            } else {
                Ok(Observation::After)
            }
        }
        _ => Ok(Observation::Ambiguous),
    }
}
pub(super) fn apply(j: &Job, s: &Step) -> Result<()> {
    let p = paths(j, s)?;
    let Step::Transfer { target, .. } = s else {
        return Err(invalid("wrong transfer step"));
    };
    if folders::check(&p.src, p.f)? {
        // A copy that an earlier move left there would stop this one.
        if let Err(e) = folders::tidy(&j.pool, &j.layout, target) {
            tracing::warn!(pool = j.pool, area = %target, %e, "unfinished copies not removed");
        }
        super::snapshots::history(j, p.f, target, super::snapshots::Mode::Send)?;
        require(
            manifest(&p.src)?.0 == p.hash,
            "source changed since approval",
        )?;
        if folders::identity(&p.snap)?.is_none() {
            command("btrfs", &["subvolume", "snapshot", "-r", &p.src, &p.snap])?;
        }
        require(
            field(&p.snap, "Parent UUID")? == p.f.subvolume_uuid && manifest(&p.snap)?.0 == p.hash,
            "unexpected snapshot",
        )?;
        let uuid = field(&p.snap, "UUID")?;
        if folders::identity(&p.recv)?.is_some() && field(&p.recv, "Received UUID")? == "-" {
            remove(&p.recv)?;
        }
        if folders::identity(&p.recv)?.is_none() {
            transfer(&p.snap, &p.root)?;
            command("btrfs", &["filesystem", "sync", &p.root])?;
        }
        require(
            field(&p.recv, "Received UUID")? == uuid
                && copy_matches(&p.snap, &p.recv, p.hash, CopyKind::Received)?,
            "received copy differs",
        )?;
        if folders::identity(&p.dst)?.is_none() {
            command("btrfs", &["subvolume", "snapshot", &p.recv, &p.dst])?;
        }
        command("btrfs", &["filesystem", "sync", &p.root])?;
        require(
            field(&p.dst, "Parent UUID")? == field(&p.recv, "UUID")?
                && copy_matches(&p.snap, &p.dst, p.hash, CopyKind::Writable)?,
            "live target differs",
        )?;
        command("btrfs", &["filesystem", "sync", &p.root])?;
        rename(&p.src, &p.old)?;
        command("btrfs", &["filesystem", "sync", &p.old])?;
    }
    super::snapshots::history(j, p.f, target, super::snapshots::Mode::Finish)?;
    remove(&p.recv)?;
    remove(&p.snap)?;
    Ok(())
}
/// Until the records change, they name the source, so it is put back if it was
/// already set aside. The copies are known by their identity. Their content is
/// never read, because damage in it may be what stopped the move.
pub(super) fn abort(j: &Job) -> Result<()> {
    let step = j.steps.last().ok_or_else(|| invalid("missing transfer"))?;
    let p = paths(j, step)?;
    let Step::Transfer { target, .. } = step else {
        return Err(invalid("wrong step"));
    };
    let aside = !folders::check(&p.src, p.f)?;
    if aside {
        require(folders::check(&p.old, p.f)?, "the folder is missing")?;
        rename(&p.old, &p.src).map_err(|e| {
            invalid(format!(
                "The folder could not be put back in its place. Nothing was deleted. \
                 Its files are in {} and {}. Restart the server and cancel the move again. ({})",
                p.old, p.dst, e.1
            ))
        })?;
    }
    command("btrfs", &["filesystem", "sync", &p.src])?;
    let recv = folders::identity(&p.recv)?;
    if folders::identity(&p.dst)?.is_some() {
        let parent = field(&p.dst, "Parent UUID")?;
        if recv.map_or(aside, |(_, id)| parent == id) {
            discard(&p.dst);
        }
    }
    super::snapshots::history(j, p.f, target, super::snapshots::Mode::Abort)?;
    discard(&p.recv);
    discard_of(&p.snap, &p.f.subvolume_uuid);
    Ok(())
}
/// Delete `path` only if it is a snapshot of the subvolume `of`.
pub(super) fn discard_of(path: &str, of: &str) {
    match folders::identity(path) {
        Ok(None) => (),
        Ok(_) if field(path, "Parent UUID").is_ok_and(|parent| parent == of) => discard(path),
        _ => tracing::warn!(path, "not a copy of this move, so it stays"),
    }
}
/// A copy that can't be deleted only takes space.
pub(super) fn discard(path: &str) {
    if let Err(e) = remove(path) {
        tracing::warn!(path, error = e.1, "a copy of a cancelled move stays");
    }
}
fn rename(from: &str, to: &str) -> Result<()> {
    use nix::fcntl::{AT_FDCWD, RenameFlags, renameat2};
    renameat2(AT_FDCWD, from, AT_FDCWD, to, RenameFlags::RENAME_NOREPLACE).map_err(unavailable)
}
pub(super) fn changed(j: &Job) -> Result<Layout> {
    let Some(
        s @ Step::Transfer {
            target,
            retained,
            until,
            ..
        },
    ) = j.steps.last()
    else {
        return Err(invalid("missing transfer"));
    };
    let p = paths(j, s)?;
    require(observe(j, s)? == Observation::After, "unverified transfer")?;
    let mut next = j.layout.clone();
    let f = next
        .folders
        .iter_mut()
        .find(|f| f.id == p.f.id)
        .ok_or_else(|| invalid("missing source"))?;
    let mut old = f.clone();
    old.retained_from = Some(f.id.clone());
    old.id = retained.clone();
    old.grants.clear();
    old.retained_until = Some(*until);
    f.snapshots = super::snapshots::history(j, p.f, target, super::snapshots::Mode::Check)?;
    f.area = target.clone();
    (f.subvolume_id, f.subvolume_uuid) =
        folders::identity(&p.dst)?.ok_or_else(|| invalid("missing destination"))?;
    next.folders.push(old);
    Ok(next)
}
