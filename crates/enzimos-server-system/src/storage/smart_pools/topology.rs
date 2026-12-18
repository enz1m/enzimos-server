//! Evacuation and replace operate only on enrolled PVs. A replacement
//! target is a previously enrolled spare, never a caller-provided path.
use super::jobs::{Job, Observation, Provider, Step};
use super::linux::{area_path, command, lvm, member, mounted};
use super::{
    Area, Layout, RecordDisk, Result, Store, activation, health, invalid, placement, provision,
    require, unavailable,
};
use enzimos_server_protocol::{SmartOperation, SmartOperation::*, SmartPreset};
use serde_json::Value;
use std::collections::BTreeSet;

pub(super) fn plan(l: &Layout, p: &Value, kind: &str) -> Result<(SmartOperation, Vec<Step>)> {
    let source = p["member"]
        .as_str()
        .ok_or_else(|| invalid("missing source"))?;
    let old = l
        .members
        .iter()
        .chain(&l.retired)
        .find(|m| m.records_guid == source)
        .ok_or_else(|| invalid("unknown disk"))?;
    require(
        p["confirm"] == old.disk.serial && !old.disk.serial.is_empty(),
        "type the source serial",
    )?;
    let retired = l.retired.contains(old);
    let op = match kind {
        "smart-pool-disk-remove" if !retired => SmartPoolDiskRemove,
        "smart-pool-disk-replace" => SmartPoolDiskReplace,
        "smart-pool-disk-rejoin" if retired => SmartPoolDiskRejoin,
        _ => return Err(invalid("unexpected membership transition")),
    };
    require(
        retired || l.members.len() > 1,
        "cannot remove the last disk",
    )?;
    let target = if op == SmartPoolDiskRemove {
        None
    } else {
        let m = l
            .members
            .iter()
            .find(|m| p["target"] == m.records_guid)
            .ok_or_else(|| invalid("enroll a spare first"))?;
        require(
            m.records_guid != source && !l.areas.iter().any(|a| a.legs.contains(&m.records_guid)),
            "target is not a spare",
        )?;
        if op == SmartPoolDiskRejoin {
            require(
                m.disk.id == old.disk.id,
                "rejoin requires the re-enrolled disk",
            )?;
        }
        Some(m.records_guid.clone())
    };
    let mut steps = Vec::new();
    for a in l.areas.iter().filter(|a| a.devices.contains_key(source)) {
        let n = a.legs.len() - usize::from(target.is_none());
        health::profiles(a.preset, n)?;
        require(
            !retired || a.preset != SmartPreset::Fast,
            "lost Fast data cannot be rebuilt",
        )?;
        for f in l
            .folders
            .iter()
            .filter(|f| f.area == a.fs_uuid && f.retained_until.is_none())
        {
            steps.push(Step::Fence {
                folder: f.id.clone(),
            });
            steps.push(Step::UnmountFolder {
                folder: f.id.clone(),
            });
        }
        steps.push(Step::Reconfigure {
            area: a.fs_uuid.clone(),
            source: source.into(),
            target: target.clone(),
        });
        steps.push(Step::Scrub {
            area: a.fs_uuid.clone(),
        });
    }
    require(
        !steps.is_empty() || op == SmartPoolDiskRemove,
        "source has no live legs",
    )?;
    steps.push(Step::RetireMember {
        source: source.into(),
    });
    Ok((op, steps))
}
fn area<'a>(j: &'a Job, id: &str) -> Result<&'a Area> {
    j.layout
        .areas
        .iter()
        .find(|a| a.fs_uuid == id)
        .ok_or_else(|| invalid("area not recorded"))
}
fn projected(a: &Area, source: &str, target: Option<&str>) -> Result<Area> {
    let mut next = a.clone();
    let d = next
        .devices
        .remove(source)
        .ok_or_else(|| invalid("missing source binding"))?;
    next.legs.retain(|id| id != source);
    if let Some(t) = target {
        next.legs.push(t.into());
        require(
            next.devices.insert(t.into(), d).is_none(),
            "target already present",
        )?;
    }
    health::profiles(a.preset, next.legs.len())?;
    Ok(next)
}
fn present(path: &str, fs: &str, devid: u64) -> Result<Option<String>> {
    if command("wipefs", &["--noheadings", "--output", "TYPE", path])?
        .trim()
        .is_empty()
    {
        return Ok(None);
    }
    let (id, uuid) = activation::super_identity(
        &command("btrfs", &["inspect-internal", "dump-super", path])?,
        fs,
    )?;
    require(id == devid, "wrong btrfs devid")?;
    Ok(Some(uuid))
}
fn matching(j: &Job, a: &Area, root: &str) -> Result<bool> {
    let mut want = BTreeSet::new();
    for id in &a.legs {
        let m = member(j, id)?;
        let lv = activation::lv_path(&j.pool, m, &a.fs_uuid);
        let d = &a.devices[id];
        want.insert((d.devid, std::fs::canonicalize(lv).map_err(unavailable)?));
    }
    let text = command("btrfs", &["filesystem", "show", "--raw", root])?;
    let mut got = BTreeSet::new();
    for line in text.lines() {
        let cols = line.split_whitespace().collect::<Vec<_>>();
        if cols.first() == Some(&"devid") {
            require(
                cols.len() == 8 && cols[6] == "path",
                "incomplete btrfs membership",
            )?;
            require(
                got.insert((
                    cols[1].parse().map_err(invalid)?,
                    std::fs::canonicalize(cols[7]).map_err(unavailable)?,
                )),
                "duplicate btrfs membership",
            )?;
        }
    }
    Ok(want == got && !text.contains("missing"))
}
fn outcome(j: &Job, a: &Area, source: &str, target: Option<&str>) -> Result<Option<Area>> {
    let mut next = projected(a, source, target)?;
    let dir = area_path(j, &a.fs_uuid)?;
    if !mounted(&dir, &a.fs_uuid, 5)? {
        return Ok(None);
    }
    if let Some(t) = target {
        let m = member(j, t)?;
        let lv = activation::lv_path(&j.pool, m, &a.fs_uuid);
        if !std::path::Path::new(&lv)
            .try_exists()
            .map_err(unavailable)?
        {
            return Ok(None);
        }
        let d = next
            .devices
            .get_mut(t)
            .ok_or_else(|| invalid("no target"))?;
        let Some(uuid) = present(&lv, &a.fs_uuid, d.devid)? else {
            return Ok(None);
        };
        d.uuid = uuid;
    }
    if !matching(j, &next, &dir)? {
        return Ok(None);
    }
    let verified = activation::probe(&j.pool, &j.layout, &next)?;
    require(verified.status.readable, "post-change area not readable")?;
    Ok(Some(next))
}
pub(super) fn observe(j: &Job, step: &Step) -> Result<Observation> {
    match step {
        Step::RetireMember { .. } => Ok(Observation::After),
        Step::Reconfigure {
            source,
            target,
            area: id,
        } => {
            let a = area(j, id)?;
            if let Some(after) = outcome(j, a, source, target.as_deref())?
                && activation::probe(&j.pool, &j.layout, &after)?
                    .status
                    .writable
            {
                Ok(Observation::After)
            } else {
                Ok(Observation::Before)
            }
        }
        _ => Ok(Observation::Ambiguous),
    }
}
fn convert(dir: &str, a: &Area) -> Result<()> {
    let (data, meta) = health::profiles(a.preset, a.legs.len())?;
    command(
        "btrfs",
        &[
            "balance",
            "start",
            "-f",
            &format!("-dconvert={data},soft"),
            &format!("-mconvert={meta},soft"),
            &format!("-sconvert={meta},soft"),
            dir,
        ],
    )?;
    command("btrfs", &["filesystem", "sync", dir])?;
    Ok(())
}
pub(super) fn apply(j: &Job, step: &Step) -> Result<()> {
    let Step::Reconfigure {
        area: id,
        source,
        target,
    } = step
    else {
        return Err(invalid("bad evacuation"));
    };
    let a = area(j, id)?;
    let root = area_path(j, id)?;
    require(mounted(&root, id, 5)?, "area unavailable for relocation")?;
    let next = projected(a, source, target.as_deref())?;
    if outcome(j, a, source, target.as_deref())?.is_none() {
        let verified = activation::probe(&j.pool, &j.layout, a)?;
        require(verified.status.readable, "source not readable")?;
        let src = &a.devices[source];
        let devid = src.devid.to_string();
        let missing = j.layout.retired.iter().any(|m| &m.records_guid == source);
        if !missing {
            require(matching(j, a, &root)?, "source membership differs")?;
        }
        if let Some(t) = target {
            let m = member(j, t)?;
            let lv = activation::lv_path(&j.pool, m, id);
            let (_, free) = provision::report(&j.pool, m)?;
            if !std::path::Path::new(&lv)
                .try_exists()
                .map_err(unavailable)?
            {
                require(free >= src.bytes / placement::EXTENT, "spare too small")?;
                super::linux::mutate_pv(
                    m,
                    "lvcreate",
                    &[
                        "--type",
                        "linear",
                        "--yes",
                        "--wipesignatures",
                        "y",
                        "--addtag",
                        "enz_lv",
                        "-n",
                        &format!("a{id}"),
                        "-l",
                        &(src.bytes / placement::EXTENT).to_string(),
                        &provision::vg(&j.pool, m),
                    ],
                )?;
            }
            require(
                command("blockdev", &["--getsize64", &lv])?.trim() == src.bytes.to_string()
                    && present(&lv, id, src.devid)?.is_none(),
                "ambiguous replacement target",
            )?;
            if missing {
                require(
                    a.preset != SmartPreset::Fast
                        && a.legs
                            .iter()
                            .filter(|leg| j.layout.retired.iter().any(|m| &m.records_guid == *leg))
                            .count()
                            == 1,
                    "ambiguous missing source",
                )?;
                command("umount", &[&root])?;
                verified.mount("rw,degraded,nodev,nosuid,noexec,subvolid=5", &root)?;
                require(mounted(&root, id, 5)?, "administrative mount failed")?;
            }
            command("btrfs", &["replace", "start", "-B", &devid, &lv, &root])?;
        } else {
            command(
                "btrfs",
                &["balance", "start", "-dusage=0", "-musage=0", &root],
            )?;
            convert(&root, &next)?;
            command("btrfs", &["device", "remove", &devid, &root])?;
        }
        command("btrfs", &["filesystem", "sync", &root])?;
    }
    convert(&root, &next)?;
    // btrfs can finish with the outgoing superblock invalidations and
    // secondary superblocks on surviving legs still in volatile caches.
    // The removed leg is no longer covered by syncfs on the live mount.
    for m in &j.layout.members {
        if a.legs.contains(&m.records_guid) || next.legs.contains(&m.records_guid) {
            super::linux::open_pv(m)?.sync_all().map_err(unavailable)?;
        }
    }
    Ok(())
}
impl Store {
    pub(super) fn run_topology(&mut self, j: &Job, provider: &mut impl Provider) -> Result<()> {
        require(
            matches!(self.reconcile(&j.pool)?,super::Assembly::Fenced(ref id) if id==&j.id),
            "topology not fenced",
        )?;
        let Step::RetireMember { source } = j
            .steps
            .last()
            .ok_or_else(|| invalid("missing retirement"))?
        else {
            return Err(invalid("bad retirement"));
        };
        let mut next = j.layout.clone();
        let h = self.history(&j.pool)?;
        if h.tip() == j.base.as_ref() {
            for m in &j.layout.members {
                provision::report(&j.pool, m)?;
                lvm(
                    "vgchange",
                    &[
                        "-ay",
                        "--activationmode",
                        "complete",
                        &provision::vg(&j.pool, m),
                    ],
                )?;
            }
            for step in &j.steps {
                if let Step::Reconfigure {
                    area: id,
                    source,
                    target,
                } = step
                {
                    let a = area(j, id)?;
                    let root = area_path(j, id)?;
                    if !mounted(&root, id, 5)? {
                        let mut done = projected(a, source, target.as_deref())?;
                        let missing = j.layout.retired.iter().any(|m| &m.records_guid == source);
                        let mut replacement = false;
                        if let Some(t) = target
                            && let Some(uuid) = std::path::Path::new(&activation::lv_path(
                                &j.pool,
                                member(j, t)?,
                                id,
                            ))
                            .try_exists()
                            .map_err(unavailable)?
                            .then(|| {
                                present(
                                    &activation::lv_path(&j.pool, member(j, t)?, id),
                                    id,
                                    a.devices[source].devid,
                                )
                            })
                            .transpose()?
                            .flatten()
                        {
                            replacement = true;
                            done.devices
                                .get_mut(t)
                                .ok_or_else(|| invalid("missing target"))?
                                .uuid = uuid;
                        }
                        // Never mount the former device when a replacement
                        // carrying the same devid also survived the cut.
                        let old = !missing
                            && present(
                                &activation::lv_path(&j.pool, member(j, source)?, id),
                                id,
                                a.devices[source].devid,
                            )?
                            .is_some();
                        let completed =
                            relocation_complete(old, replacement, missing, target.is_some())?;
                        let v = activation::probe(
                            &j.pool,
                            &j.layout,
                            if completed { &done } else { a },
                        )?;
                        require(v.status.readable, "no authoritative source")?;
                        activation::private_dir(&root)?;
                        let opts = if missing && !completed {
                            "ro,degraded,rescue=nologreplay,nodev,nosuid,noexec,subvolid=5"
                        } else {
                            "rw,nodev,nosuid,noexec,subvolid=5"
                        };
                        v.mount(opts, &root)?;
                    }
                }
            }
            self.execute(j, provider)?;
        } else {
            // The decision and all provider steps may have survived a reset
            // before end_job. No mounted filesystem is required to close it.
            let head = h
                .head
                .as_ref()
                .ok_or_else(|| invalid("missing relocation head"))?;
            let disks = head
                .required
                .iter()
                .cloned()
                .map(RecordDisk::open)
                .collect::<Result<Vec<_>>>()?;
            let (_, decided) = self.resolution(&j.pool, &disks)?;
            for step in &j.steps {
                if let Step::Reconfigure {
                    area: id,
                    source,
                    target,
                } = step
                {
                    let a = next
                        .areas
                        .iter_mut()
                        .find(|a| &a.fs_uuid == id)
                        .ok_or_else(|| invalid("unknown relocation area"))?;
                    *a = projected(a, source, target.as_deref())?;
                    if let Some(t) = target {
                        let found = decided
                            .areas
                            .iter()
                            .find(|x| &x.fs_uuid == id)
                            .and_then(|x| x.devices.get(t))
                            .ok_or_else(|| invalid("missing decided target"))?;
                        a.devices
                            .get_mut(t)
                            .ok_or_else(|| invalid("missing target"))?
                            .uuid = found.uuid.clone();
                    }
                }
            }
            if let Some(index) = next.members.iter().position(|m| m.records_guid == *source) {
                next.retired.push(next.members.remove(index));
            }
            return self.finish_folder(j, &next, &disks);
        }
        for step in &j.steps {
            if let Step::Reconfigure {
                area: id,
                source,
                target,
            } = step
            {
                let a = next
                    .areas
                    .iter_mut()
                    .find(|a| a.fs_uuid == *id)
                    .ok_or_else(|| invalid("unknown area"))?;
                *a = outcome(j, a, source, target.as_deref())?
                    .ok_or_else(|| invalid("relocation not verified"))?;
            }
        }
        if let Some(index) = next.members.iter().position(|m| m.records_guid == *source) {
            next.retired.push(next.members.remove(index));
        }
        let disks = next
            .members
            .iter()
            .cloned()
            .map(RecordDisk::open)
            .collect::<Result<Vec<_>>>()?;
        self.finish_folder(j, &next, &disks)
    }
}

fn relocation_complete(
    old: bool,
    replacement: bool,
    missing: bool,
    replacing: bool,
) -> Result<bool> {
    require(
        !(old && replacement),
        "ambiguous old and replacement signatures",
    )?;
    if replacing {
        require(
            old || missing || replacement,
            "neither replacement leg is verified",
        )?;
        Ok(replacement)
    } else {
        Ok(!old)
    }
}
#[test]
fn relocation_recovery_requires_an_unambiguous_device_map() {
    assert!(relocation_complete(true, true, false, true).is_err());
    assert!(relocation_complete(false, false, false, true).is_err());
    assert!(!relocation_complete(true, false, false, true).unwrap());
    assert!(relocation_complete(false, true, false, true).unwrap());
    assert!(!relocation_complete(false, false, true, true).unwrap());
    assert!(relocation_complete(false, true, true, true).unwrap());
    assert!(relocation_complete(false, false, false, false).unwrap());
    assert!(!relocation_complete(true, false, false, false).unwrap());
}
