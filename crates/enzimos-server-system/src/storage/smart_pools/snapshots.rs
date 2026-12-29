//! Private immutable history travels with the folder. A received history
//! entry never shares its identifier with the retained original.
use super::conversion::{field, remove, transfer};
use super::jobs::{Job, Observation, Step};
use super::linux::{command, mounted};
use super::manifest::{CopyKind, copy_matches, manifest};
use super::records::{Snapshot, digest};
use super::{Folder, Layout, Result, activation, folders, invalid, require};

pub(super) fn home_root(pool: &str, layout: &Layout, area: &str) -> Result<String> {
    if layout.areas.iter().any(|a| a.fs_uuid == area) {
        Ok(activation::path(pool, area))
    } else if let Some(ps) = layout.parity_sets.iter().find(|ps| ps.fs_uuid == area) {
        Ok(super::parity::mount_path(pool, &ps.home_id))
    } else if let Some(fm) = layout.fast_mirrors.iter().find(|fm| fm.fs_uuid == area) {
        Ok(super::ssd_tier::fast_mirror_mount_path(pool, &fm.home_id))
    } else {
        Err(invalid("bad snapshot home binding"))
    }
}

fn path(pool: &str, layout: &Layout, area: &str, id: &str) -> Result<String> {
    let root = home_root(pool, layout, area)?;
    require(
        crate::operation::valid_id(id) && mounted(&root, area, 5)?,
        "snapshot home not mounted",
    )?;
    Ok(format!("{root}/.history-{id}"))
}
pub(super) fn immutable(p: &str) -> Result<()> {
    require(
        command("btrfs", &["property", "get", "-ts", p, "ro"])?.trim() == "ro=true",
        "snapshot is writable",
    )
}
fn source<'a>(j: &'a Job, s: &Step) -> Result<(&'a Folder, String, String)> {
    let Step::Snapshot {
        area,
        folder,
        target,
        ..
    } = s
    else {
        return Err(invalid("wrong step"));
    };
    let f = j
        .layout
        .folders
        .iter()
        .find(|f| f.id == *folder && f.area == *area && f.retained_until.is_none())
        .ok_or_else(|| invalid("missing snapshot source"))?;
    let src = folders::location(j, area, folder, false)?;
    require(folders::check(&src, f)?, "folder missing")?;
    Ok((f, src, path(&j.pool, &j.layout, area, target)?))
}
pub(super) fn observe(j: &Job, s: &Step) -> Result<Observation> {
    let (f, _, dst) = source(j, s)?;
    if folders::identity(&dst)?.is_none() {
        return Ok(Observation::Before);
    }
    immutable(&dst)?;
    require(
        field(&dst, "Parent UUID")? == f.subvolume_uuid,
        "unexpected snapshot parent",
    )?;
    Ok(Observation::After)
}
pub(super) fn apply(j: &Job, s: &Step) -> Result<()> {
    let (_, src, dst) = source(j, s)?;
    command("btrfs", &["subvolume", "snapshot", "-r", &src, &dst])?;
    command("btrfs", &["filesystem", "sync", &src])?;
    Ok(())
}
/// Delete the snapshot of a job that never reached the records.
pub(super) fn discard(j: &Job, area: &str, id: &str) -> Result<()> {
    remove(&path(&j.pool, &j.layout, area, id)?)
}
pub(super) fn binding(j: &Job, s: &Step) -> Result<Snapshot> {
    let Step::Snapshot {
        target,
        created,
        automatic,
        ..
    } = s
    else {
        return Err(invalid("wrong snapshot step"));
    };
    require(observe(j, s)? == Observation::After, "snapshot missing")?;
    let (_, _, p) = source(j, s)?;
    let (subvolume_id, subvolume_uuid) =
        folders::identity(&p)?.ok_or_else(|| invalid("missing snapshot"))?;
    Ok(Snapshot {
        id: target.clone(),
        created: *created,
        subvolume_id,
        subvolume_uuid,
        automatic: automatic.clone(),
    })
}
/// Snapshots of recorded folders that no record names. An interrupted
/// removal leaves them behind, and nothing else would free their space.
pub(super) fn unrecorded(
    pool: &str,
    layout: &Layout,
    area: &str,
) -> Result<Vec<(String, Snapshot)>> {
    let root = home_root(pool, layout, area)?;
    require(mounted(&root, area, 5)?, "snapshot home not mounted")?;
    let mut found = Vec::new();
    // Each line: ID N gen N top level N parent_uuid UUID uuid UUID path PATH
    for line in command("btrfs", &["subvolume", "list", "-qur", &root])?.lines() {
        let value = |key: &str| {
            let mut words = line.split_whitespace();
            words.find(|w| *w == key).and_then(|_| words.next())
        };
        let Some(id) = value("path")
            .and_then(|p| p.strip_prefix(".history-"))
            .filter(|id| crate::operation::valid_id(id))
        else {
            continue;
        };
        let of = layout
            .folders
            .iter()
            .find(|f| f.area == area && value("parent_uuid") == Some(f.subvolume_uuid.as_str()));
        let recorded = layout.folders.iter().flat_map(|f| &f.snapshots);
        let (Some(f), Some(uuid)) = (of, value("uuid")) else {
            continue;
        };
        if recorded.into_iter().any(|s| s.id == id) {
            continue;
        }
        found.push((
            f.id.clone(),
            Snapshot {
                id: id.into(),
                created: 0,
                subvolume_id: value("ID")
                    .and_then(|n| n.parse().ok())
                    .ok_or_else(|| invalid("unreadable subvolume list"))?,
                subvolume_uuid: uuid.into(),
                automatic: Default::default(),
            },
        ));
    }
    Ok(found)
}
/// Delete a snapshot that the records no longer name.
pub(super) fn delete(pool: &str, layout: &Layout, area: &str, s: &Snapshot) -> Result<()> {
    checked_in(pool, layout, area, s)?.map_or(Ok(()), |p| remove(&p))
}
fn checked(pool: &str, layout: &Layout, f: &Folder, s: &Snapshot) -> Result<Option<String>> {
    checked_in(pool, layout, &f.area, s)
}
fn checked_in(pool: &str, layout: &Layout, area: &str, s: &Snapshot) -> Result<Option<String>> {
    let p = path(pool, layout, area, &s.id)?;
    let Some((id, uuid)) = folders::identity(&p)? else {
        return Ok(None);
    };
    require(
        id == s.subvolume_id && uuid == s.subvolume_uuid,
        "snapshot binding changed",
    )?;
    immutable(&p)?;
    Ok(Some(p))
}
/// Where the snapshots of a folder that still exist are.
pub(super) fn paths(j: &Job, f: &Folder) -> Result<Vec<String>> {
    let mut found = Vec::new();
    for s in &f.snapshots {
        found.extend(checked(&j.pool, &j.layout, f, s)?);
    }
    Ok(found)
}
pub(super) fn bound(pool: &str, layout: &Layout, f: &Folder, mut bytes: u64) -> Result<u64> {
    for s in &f.snapshots {
        let p = checked(pool, layout, f, s)?.ok_or_else(|| invalid("historical copy missing"))?;
        bytes = bytes
            .checked_add(manifest(&p)?.1)
            .ok_or_else(|| invalid("history exceeds transfer limit"))?;
    }
    Ok(bytes)
}
// btrfs send forwards the original stream identity when a read-only
// clone carries a Received UUID. A local snapshot uses its own UUID.
fn stream_id(local: &str, received: &str) -> Result<String> {
    let id = if received == "-" { local } else { received };
    require(super::records::guid(id), "invalid send lineage")?;
    Ok(id.to_owned())
}
#[test]
fn sends_preserve_received_lineage_across_round_trips() {
    let a = "10000000-0000-0000-0000-000000000001";
    let b = "20000000-0000-0000-0000-000000000002";
    assert_eq!(stream_id(a, "-").unwrap(), a);
    assert_eq!(stream_id(b, a).unwrap(), a);
    assert!(stream_id(b, "").is_err());
}
pub(super) enum Mode {
    Send,
    Check,
    Abort,
    Finish,
}
pub(super) fn history(j: &Job, f: &Folder, target: &str, mode: Mode) -> Result<Vec<Snapshot>> {
    let mut result = Vec::new();
    for s in &f.snapshots {
        let id = digest(format!("{}{}", j.id, s.id).as_bytes())[..32].to_owned();
        let temp = path(&j.pool, &j.layout, &f.area, &id)?;
        let dest = path(&j.pool, &j.layout, target, &id)?;
        if matches!(mode, Mode::Abort) {
            // Nothing but this job writes to the target.
            super::conversion::discard(&dest);
            super::conversion::discard_of(&temp, &s.subvolume_uuid);
            continue;
        }
        let src = checked(&j.pool, &j.layout, f, s)?.ok_or_else(|| invalid("snapshot missing"))?;
        let root = home_root(&j.pool, &j.layout, target)?;
        // Everything was compared before the source was set aside.
        let content = match mode {
            Mode::Send => Some(manifest(&src)?.0),
            _ => None,
        };
        let same = |path: &str| match &content {
            Some(content) if path == dest => copy_matches(&src, path, content, CopyKind::Received),
            Some(content) => manifest(path).map(|(found, _)| found == *content),
            None => Ok(true),
        };
        if matches!(mode, Mode::Send)
            && folders::identity(&temp)?.is_none()
            && folders::identity(&dest)?.is_none()
        {
            command("btrfs", &["subvolume", "snapshot", "-r", &src, &temp])?;
            command("btrfs", &["filesystem", "sync", &temp])?;
        }
        let clone = folders::identity(&temp)?;
        if clone.is_some() {
            immutable(&temp)?;
            require(
                field(&temp, "Parent UUID")? == s.subvolume_uuid && same(&temp)?,
                "source snapshot changed",
            )?;
        }
        if folders::identity(&dest)?.is_some() && field(&dest, "Received UUID")? == "-" {
            require(
                clone.is_some() && !matches!(mode, Mode::Check),
                "unexpected partial history",
            )?;
            remove(&dest)?;
        }
        if matches!(mode, Mode::Send) && folders::identity(&dest)?.is_none() {
            transfer(&temp, &root)?;
            command("btrfs", &["filesystem", "sync", &root])?;
        }
        if let Some((subvolume_id, subvolume_uuid)) = folders::identity(&dest)? {
            immutable(&dest)?;
            let received = field(&dest, "Received UUID")?;
            let expected = clone
                .as_ref()
                .map(|(_, local)| stream_id(local, &field(&temp, "Received UUID")?))
                .transpose()?;
            require(
                super::records::guid(&received)
                    && (!matches!(mode, Mode::Send) || clone.is_some())
                    && expected.as_ref().is_none_or(|uuid| uuid == &received)
                    && same(&dest)?,
                "history verification failed",
            )?;
            result.push(Snapshot {
                id,
                subvolume_id,
                subvolume_uuid,
                ..s.clone()
            });
        } else {
            return Err(invalid("history missing"));
        }
        if clone.is_some() && matches!(mode, Mode::Finish) {
            remove(&temp)?
        }
    }
    Ok(result)
}
