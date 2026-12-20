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
            m.records_guid != source && !member_in_use(l, &m.records_guid),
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
    // Blocker #5: Stage A disk retirement/replacement must never silently retire a
    // parity-set member or an Exact-pinned member without explicit parity/pin handling.
    require(
        !l.parity_sets
            .iter()
            .any(|ps| ps.members.iter().any(|pm| pm.member_guid == source)),
        "disk participates in a parity set; replace or evacuate the parity set first",
    )?;
    require(
        !l.fast_mirrors
            .iter()
            .any(|fm| fm.ssd_side.contains(source) || fm.hdd_side.contains(source)),
        "disk participates in a Fast mirror; replace the Fast mirror side first",
    )?;
    require(
        !l.cache_attachments
            .iter()
            .any(|ca| ca.cache_members.contains(source)),
        "disk participates in an SSD cache attachment; detach or replace the cache first",
    )?;
    if target.is_none() {
        require(
            !l.areas.iter().any(|a| {
                matches!(
                    &a.policy,
                    Some(pol) if matches!(&pol.scope, super::policy::DiskScope::Exact { members } if members.contains(source))
                )
            }),
            "disk is pinned by an Exact folder policy; update that folder's disks first",
        )?;
    }
    let mut steps = Vec::new();
    for a in l.areas.iter().filter(|a| a.devices.contains_key(source)) {
        let n = a.legs.len() - usize::from(target.is_none());
        health::profiles(a.preset, n)?;
        require(
            !retired || a.preset != SmartPreset::Fast,
            "lost Fast data cannot be rebuilt",
        )?;
        let missing = a
            .legs
            .iter()
            .filter(|id| l.retired.iter().any(|m| &m.records_guid == *id))
            .count();
        require(
            missing == 0
                || (retired
                    && (missing == 1 || (missing == 2 && a.preset == SmartPreset::SuperSafe))),
            "unsupported missing device map",
        )?;
        if missing == 2 {
            require(
                p["acceptSingleSurvivor"] == true,
                "confirm replacement from a single surviving copy",
            )?;
        }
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
pub(super) fn fits(space: &placement::Space, mut legs: impl Iterator<Item = u64>) -> Result<()> {
    let need = legs.try_fold(0u64, |sum, n| {
        sum.checked_add(n.div_ceil(placement::EXTENT))
            .ok_or_else(|| invalid("size overflow"))
    })?;
    require(
        placement::available(space)? >= need,
        "aggregate replacement exceeds spare or recovery reserve",
    )
}

// Probe all affected filesystems even when no spare is present. A failed
// probe is not evidence that a larger disk would fix the problem.
pub(super) fn replacement_legs(pool: &str, l: &Layout, source: &str) -> Result<Vec<u64>> {
    let mut legs = Vec::new();
    for a in l
        .areas
        .iter()
        .filter(|a| a.legs.iter().any(|id| id == source))
    {
        let dir = activation::path(pool, &a.fs_uuid);
        require(mounted(&dir, &a.fs_uuid, 5)?, "relocation area offline")?;
        let v = activation::probe(pool, l, a)?;
        require(
            v.bindings == a.devices && v.status.readable,
            "relocation binding changed",
        )?;
        health::profiles(a.preset, a.legs.len())?;
        let missing = a
            .legs
            .iter()
            .filter(|id| l.retired.iter().any(|m| m.records_guid == **id))
            .count();
        require(
            a.preset != SmartPreset::Fast
                && (missing == 1 || (missing == 2 && a.preset == SmartPreset::SuperSafe)),
            "unsupported survivor map",
        )?;
        legs.push(
            a.devices
                .get(source)
                .ok_or_else(|| invalid("missing source binding"))?
                .bytes,
        );
    }
    require(!legs.is_empty(), "no verified replacement legs")?;
    Ok(legs)
}

pub(super) fn capacity(pool: &str, l: &Layout, steps: &[Step]) -> Result<()> {
    let mut legs = Vec::new();
    let mut spare = None;
    for step in steps {
        if let Step::Reconfigure {
            area,
            source,
            target,
        } = step
        {
            let a = l
                .areas
                .iter()
                .find(|a| &a.fs_uuid == area)
                .ok_or_else(|| invalid("unknown relocation area"))?;
            let dir = activation::path(pool, area);
            require(mounted(&dir, area, 5)?, "relocation area offline")?;
            if target.is_none() {
                command("btrfs", &["filesystem", "sync", &dir])?;
            }
            let v = activation::probe(pool, l, a)?;
            require(
                v.bindings == a.devices && v.status.readable,
                "relocation binding changed",
            )?;
            if let Some(t) = target {
                spare = Some(
                    l.members
                        .iter()
                        .find(|m| &m.records_guid == t)
                        .ok_or_else(|| invalid("missing spare"))?,
                );
                // Replace the entire device, including metadata and system allocation.
                legs.push(a.devices[source].bytes);
            } else {
                require(v.status.writable, "cannot evacuate degraded area")?;
                health::evacuation(a, source, &v.tree)?;
            }
        }
    }
    if let Some(m) = spare {
        let (_, free) = provision::report(pool, m)?;
        fits(
            &placement::Space {
                member: m.records_guid.clone(),
                disk_bytes: m.disk.size_bytes,
                free_extents: free,
                reserved_extents: 0,
            },
            legs.into_iter(),
        )?;
    }
    Ok(())
}

#[test]
fn aggregate_includes_recovery_reserve() {
    let mut space = placement::Space {
        member: "deadbeef-0000-0000-0000-000000000001".into(),
        disk_bytes: 100 << 30,
        free_extents: 2048 + 511,
        reserved_extents: 0,
    };
    assert!(fits(&space, [1 << 30, 1 << 30].into_iter()).is_err());
    space.free_extents += 1;
    fits(&space, [1 << 30, 1 << 30].into_iter()).unwrap();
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
    let missing = missing_ids(j, a);
    let mut want = BTreeSet::new();
    for id in &a.legs {
        if missing.contains(&a.devices[id].devid) {
            continue;
        }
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
            let devid = cols
                .get(1)
                .ok_or_else(|| invalid("missing devid"))?
                .parse::<u64>()
                .map_err(invalid)?;
            // btrfs-progs prints missing legs without a usable path.
            // Verify their exact IDs against the kernel below.
            if missing.contains(&devid) {
                continue;
            }
            require(
                cols.len() == 8 && cols[6] == "path",
                "incomplete btrfs membership",
            )?;
            require(
                got.insert((devid, std::fs::canonicalize(cols[7]).map_err(unavailable)?)),
                "duplicate btrfs membership",
            )?;
        }
    }
    if want != got {
        return Ok(false);
    }
    let mut actual = BTreeSet::new();
    for entry in
        std::fs::read_dir(format!("/sys/fs/btrfs/{}/devinfo", a.fs_uuid)).map_err(unavailable)?
    {
        let entry = entry.map_err(unavailable)?;
        let id = entry
            .file_name()
            .to_string_lossy()
            .parse::<u64>()
            .map_err(invalid)?;
        let absent = std::fs::read_to_string(entry.path().join("missing")).map_err(unavailable)?;
        require(matches!(absent.trim(), "0" | "1"), "unknown device state")?;
        if absent.trim() == "1" {
            actual.insert(id);
        }
    }
    Ok(actual == missing)
}
fn missing_ids(j: &Job, a: &Area) -> BTreeSet<u64> {
    a.legs
        .iter()
        .filter(|id| j.layout.retired.iter().any(|m| &m.records_guid == *id))
        .map(|id| a.devices[id].devid)
        .collect()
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
pub(super) fn scrub_paths(j: &Job, id: &str) -> Result<Vec<String>> {
    if let Some(Step::Reconfigure { source, target, .. }) = j
        .steps
        .iter()
        .find(|step| matches!(step,Step::Reconfigure{area,..} if area==id))
    {
        let a = area(j, id)?;
        let after = outcome(j, a, source, target.as_deref())?
            .ok_or_else(|| invalid("replacement changed before scrub"))?;
        let missing = missing_ids(j, &after);
        if !missing.is_empty() {
            return after
                .legs
                .iter()
                .filter(|m| !missing.contains(&after.devices[*m].devid))
                .map(|m| Ok(activation::lv_path(&j.pool, member(j, m)?, id)))
                .collect();
        }
    }
    Ok(vec![area_path(j, id)?])
}
pub(super) fn observe(j: &Job, step: &Step) -> Result<Observation> {
    match step {
        Step::KeepSource { .. } | Step::RetireMember { .. } => Ok(Observation::After),
        Step::Reconfigure {
            source,
            target,
            area: id,
        } => {
            let a = area(j, id)?;
            if let Some(after) = outcome(j, a, source, target.as_deref())?
                && (activation::probe(&j.pool, &j.layout, &after)?
                    .status
                    .writable
                    || (!missing_ids(j, &after).is_empty()
                        && after.preset == SmartPreset::SuperSafe
                        && target.is_some()))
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
// Preserve previously scrubbed relocations. Never retire the source or
// clear the fence unless the interrupted area still has its original map.
pub(super) fn verify_stop(j: &Job, cursor: usize) -> Result<()> {
    let Some(Step::Reconfigure {
        area: id,
        target: None,
        ..
    }) = j.steps.get(cursor)
    else {
        return Err(invalid("removal already applied"));
    };
    let a = area(j, id)?;
    let dir = area_path(j, id)?;
    require(
        mounted(&dir, id, 5)? && matching(j, a, &dir)?,
        "device map changed",
    )?;
    require(
        command("btrfs", &["balance", "status", &dir])?.starts_with("No balance found"),
        "balance active",
    )?;
    let v = activation::probe(&j.pool, &j.layout, a)?;
    require(
        v.bindings == a.devices && v.status.writable && matching(j, a, &dir)?,
        "original profile unavailable",
    )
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
                fits(
                    &placement::Space {
                        member: t.clone(),
                        disk_bytes: m.disk.size_bytes,
                        free_extents: free,
                        reserved_extents: 0,
                    },
                    std::iter::once(src.bytes),
                )?;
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
                    a.preset != SmartPreset::Fast && !missing_ids(j, a).is_empty(),
                    "invalid missing map",
                )?;
                command("umount", &[&root])?;
                verified.mount("rw,degraded,nodev,nosuid,noexec,subvolid=5", &root)?;
                require(mounted(&root, id, 5)?, "administrative mount failed")?;
                super::pause("repair");
            }
            super::pause("before-replace");
            let replace = super::failpoint("repair")
                .and_then(|_| command("btrfs", &["replace", "start", "-B", &devid, &lv, &root]));
            replace?;
        } else {
            command(
                "btrfs",
                &["balance", "start", "-dusage=0", "-musage=0", &root],
            )?;
            super::failpoint("enospc")?;
            convert(&root, &next)?;
            command("btrfs", &["device", "remove", &devid, &root])?;
        }
        command("btrfs", &["filesystem", "sync", &root])?;
    }
    if missing_ids(j, &next).is_empty() {
        convert(&root, &next)?;
    }
    super::failpoint("relocate")
}
impl Store {
    pub(super) fn run_topology(
        &mut self,
        j: &Job,
        provider: &mut (impl Provider + Send),
    ) -> Result<()> {
        let encrypted = j.layout.members.iter().any(|m| m.luks.is_some());
        if !j.degraded_repair() && !encrypted {
            return self.relocate(j, provider);
        }
        let pool = &j.pool;
        require(
            matches!(self.reconcile(pool)?,super::Assembly::Fenced(ref id) if id==&j.id),
            "unverified repair",
        )?;
        if encrypted && self.history(pool)?.tip() == j.base.as_ref() {
            let base = j
                .base
                .as_ref()
                .ok_or_else(|| invalid("missing relocation base"))?;
            super::jobs::verify_layout(base, &j.layout)?;
            super::crypto::open_members(&self.journal, pool, &j.layout.members)?;
        }
        let ids = j
            .steps
            .iter()
            .filter_map(|s| {
                if let Step::Reconfigure { area, .. } = s {
                    Some(area.as_str())
                } else {
                    None
                }
            })
            .collect::<Vec<_>>();
        let result = activation::isolated(pool, &ids, || self.relocate(j, provider));
        if result.is_ok() {
            self.after_repair(pool)?;
        } else if j.degraded_repair()
            && self.history(pool)?.tip() == j.base.as_ref()
            && let Err(e) = mount_maps(j, true)
        {
            tracing::warn!(%pool,%e,"repair remains offline");
        }
        result
    }

    fn relocate(&mut self, j: &Job, provider: &mut impl Provider) -> Result<()> {
        require(
            matches!(self.reconcile(&j.pool)?,super::Assembly::Fenced(ref id) if id==&j.id),
            "topology not fenced",
        )?;
        let keep = matches!(j.steps.last(), Some(Step::KeepSource { .. }));
        let (Step::RetireMember { source } | Step::KeepSource { source }) = j
            .steps
            .last()
            .ok_or_else(|| invalid("missing retirement"))?
        else {
            return Err(invalid("bad retirement"));
        };
        let mut next = j.layout.clone();
        let h = self.history(&j.pool)?;
        if h.tip() == j.base.as_ref() {
            mount_maps(j, false)?;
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
            if !keep
                && let Some(index) = next.members.iter().position(|m| m.records_guid == *source)
            {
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
                let mut updated = outcome(j, a, source, target.as_deref())?
                    .ok_or_else(|| invalid("relocation not verified"))?;
                if let Some(pol) = &mut updated.policy
                    && let super::policy::DiskScope::Exact { members } = &mut pol.scope
                    && members.remove(source)
                    && let Some(t) = target
                {
                    members.insert(t.clone());
                }
                *a = updated;
            }
        }
        if !keep && let Some(index) = next.members.iter().position(|m| m.records_guid == *source) {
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

pub(super) fn member_in_use(l: &Layout, guid: &str) -> bool {
    l.areas.iter().any(|a| {
        a.legs.iter().any(|leg| leg == guid)
            || matches!(
                &a.policy,
                Some(pol) if matches!(&pol.scope, super::policy::DiskScope::Exact { members } if members.contains(guid))
            )
    }) || l
        .parity_sets
        .iter()
        .any(|ps| ps.members.iter().any(|pm| pm.member_guid == guid))
        || l.fast_mirrors
            .iter()
            .any(|fm| fm.ssd_side.contains(guid) || fm.hdd_side.contains(guid))
        || l.cache_attachments
            .iter()
            .any(|ca| ca.cache_members.contains(guid))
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

pub(super) fn mount_maps(j: &Job, recovery: bool) -> Result<()> {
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
            if recovery && mounted(&root, id, 5)? {
                activation::protect(&root, id)?;
            }
            if !mounted(&root, id, 5)? {
                let mut done = projected(a, source, target.as_deref())?;
                let missing = j.layout.retired.iter().any(|m| &m.records_guid == source);
                let mut replacement = false;
                if let Some(t) = target
                    && let Some(uuid) =
                        std::path::Path::new(&activation::lv_path(&j.pool, member(j, t)?, id))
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
                let completed = relocation_complete(old, replacement, missing, target.is_some())?;
                let v = activation::probe(&j.pool, &j.layout, if completed { &done } else { a })?;
                require(v.status.readable, "no authoritative source")?;
                activation::private_dir(&root)?;
                let opts = if recovery || (missing && !completed) {
                    "ro,degraded,rescue=nologreplay,nodev,nosuid,noexec,subvolid=5"
                } else if !missing_ids(j, &done).is_empty() {
                    "rw,degraded,nodev,nosuid,noexec,subvolid=5"
                } else {
                    "rw,nodev,nosuid,noexec,subvolid=5"
                };
                v.mount(opts, &root)?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod parity_retirement_tests {
    use super::*;
    use crate::storage::smart_pools::policy::{DiskScope, LayoutPolicy, MediaFilter, Recipe};
    use crate::storage::smart_pools::records::{ParityMember, ParitySet, ParitySetState};
    use std::collections::BTreeSet;

    #[test]
    fn member_in_use_blocks_retiring_parity_members_and_exact_pins() {
        let m1 = super::super::tests::member(1);
        let m2 = super::super::tests::member(2);
        let m3 = super::super::tests::member(3);
        let m4 = super::super::tests::member(4);
        let parity_policy = LayoutPolicy {
            recipe: Recipe::Parity { p: 1 },
            scope: DiskScope::Exact {
                members: BTreeSet::from([
                    m1.records_guid.clone(),
                    m2.records_guid.clone(),
                    m3.records_guid.clone(),
                ]),
            },
            media: MediaFilter::Any,
            cache: None,
        };
        let layout = Layout {
            writers_active: None,
            active_writer_homes: Default::default(),
            name: "p".into(),
            members: vec![m1.clone(), m2.clone(), m3.clone(), m4.clone()],
            retired: vec![],
            areas: vec![],
            fast_mirrors: vec![],
            cache_attachments: vec![],
            parity_sets: vec![ParitySet {
                home_id: "0123456789abcdef0123456789abcdef".into(),
                md_uuid: "00000000:00000000:00000000:00000001".into(),
                fs_uuid: "00000000-0000-0000-0000-000000000099".into(),
                data_offset_sectors: 262_144,
                chunk_bytes: 128 << 10,
                member_bytes: 512 << 20,
                state: ParitySetState::Ready,
                policy: parity_policy,
                members: vec![
                    m1.records_guid.clone(),
                    m2.records_guid.clone(),
                    m3.records_guid.clone(),
                ]
                .into_iter()
                .map(|g| ParityMember {
                    member_guid: g,
                    lv_uuid: "a".into(),
                    dm_uuid: "b".into(),
                    provided_data_sectors: 1000,
                    sector_size: 4096,
                    tag_size: 4,
                    journal_size: 8 << 20,
                    verified: true,
                })
                .collect(),
                extra_tiers: vec![],
            }],
            folders: vec![],
        };
        assert!(member_in_use(&layout, &m1.records_guid));
        assert!(!member_in_use(&layout, &m4.records_guid));
        // Stage A disk-remove must refuse to retire a disk held by a parity set.
        let remove_params = serde_json::json!({
            "member": m1.records_guid,
            "confirm": m1.disk.serial,
        });
        assert!(plan(&layout, &remove_params, "smart-pool-disk-remove").is_err());
    }
}
