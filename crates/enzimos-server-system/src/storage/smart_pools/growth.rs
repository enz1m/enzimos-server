//! An entire reviewed cohort is reserved in Start before any LV changes.
//! Use absolute targets. A crash between LV and filesystem resize is normal.
use super::jobs::{Job, Observation, Step};
use super::linux::{command, mounted};
use super::placement::{self, EXTENT, Space};
use super::{Area, Layout, Member, Result, activation, health, invalid, require, unavailable};
use std::collections::BTreeMap;

pub(super) const QUANTUM: u64 = if super::placement::STEP * EXTENT == 1 << 30 {
    512 << 20
} else {
    16 << 30
};
fn charge(bytes: u64) -> Result<u64> {
    require(
        bytes > 0 && bytes <= super::records::MAX_EPOCH,
        "bad write budget",
    )?;
    Ok((bytes + (512 << 20)).div_ceil(QUANTUM) * QUANTUM)
}
pub(super) fn field(out: &str, key: &str) -> Result<u64> {
    let mut rows = out
        .lines()
        .map(str::split_whitespace)
        .filter(|r| r.clone().next() == Some(key));
    let n = rows
        .next()
        .and_then(|mut r| r.nth(1))
        .ok_or_else(|| invalid("missing device field"))?;
    require(rows.next().is_none(), "ambiguous device field")?;
    n.parse().map_err(invalid)
}
fn sizes(pool: &str, m: &Member, area: &str, devid: u64) -> Result<(u64, u64)> {
    let lv = activation::lv_path(pool, m, area);
    let fs = command("btrfs", &["inspect-internal", "dump-super", &lv])?;
    require(
        field(&fs, "dev_item.devid")? == devid
            && fs.lines().any(|l| l.split_whitespace().eq(["fsid", area])),
        "leg changed",
    )?;
    let size = command("blockdev", &["--getsize64", &lv])?
        .trim()
        .parse()
        .map_err(invalid)?;
    Ok((size, field(&fs, "dev_item.total_bytes")?))
}
fn leg<'a>(layout: &'a Layout, id: &str) -> Result<&'a Member> {
    layout
        .members
        .iter()
        .find(|m| m.records_guid == id)
        .ok_or_else(|| invalid("unknown leg"))
}
fn online(pool: &str, a: &Area) -> Result<String> {
    let path = activation::path(pool, &a.fs_uuid);
    require(mounted(&path, &a.fs_uuid, 5)?, "area offline")?;
    Ok(path)
}

pub(super) fn estimate(pool: &str, layout: &Layout, a: &Area) -> Result<u64> {
    budget(pool, layout, a, false)
}
pub(super) fn transfer_budget(pool: &str, layout: &Layout, a: &Area) -> Result<u64> {
    budget(pool, layout, a, true)
}
pub(super) fn allocation(fs_uuid: &str, key: &str) -> Result<u64> {
    std::fs::read_to_string(format!("/sys/fs/btrfs/{fs_uuid}/allocation/{key}"))
        .map_err(unavailable)?
        .trim()
        .parse()
        .map_err(invalid)
}
/// Bytes left in the chunks already allocated to `kind`. The counters change
/// between reads while files are written, and metadata reservations may exceed
/// the allocated chunks, so charges above the total mean nothing is left.
pub(super) fn chunk_headroom(fs_uuid: &str, kind: &str) -> Result<u64> {
    headroom(|key| allocation(fs_uuid, &format!("{kind}/{key}")))
}
fn headroom(read: impl Fn(&str) -> Result<u64>) -> Result<u64> {
    let mut left = read("total_bytes")?;
    for key in [
        "bytes_used",
        "bytes_reserved",
        "bytes_may_use",
        "bytes_pinned",
        "bytes_readonly",
    ] {
        left = left.saturating_sub(read(key)?);
    }
    Ok(left)
}
#[test]
fn reservations_above_the_allocated_chunks_leave_no_headroom() {
    let sample = |may_use: u64| {
        headroom(move |key| {
            Ok(match key {
                "total_bytes" => 1024,
                "bytes_used" => 600,
                "bytes_may_use" => may_use,
                _ => 0,
            })
        })
        .unwrap()
    };
    assert_eq!(sample(100), 324);
    assert_eq!(sample(900), 0);
}
/// Use the already verified live tree and the recorded device sizes. A
/// pending grow can only reduce the advertised bound. Do not rescan disks
/// for every inventory refresh.
pub(super) fn striped_free(a: &Area, tree: &str, live: usize, available: u64) -> Result<u64> {
    let space = health::LiveSpace {
        device_bytes: a.devices.values().map(|d| (d.devid, d.bytes)).collect(),
        uncommitted: health::uncommitted(true, tree, |kind| {
            allocation(&a.fs_uuid, &format!("{kind}/total_bytes"))
        })?,
        free_data: chunk_headroom(&a.fs_uuid, "data")?,
        free_metadata: chunk_headroom(&a.fs_uuid, "metadata")?,
        global_reserve: allocation(&a.fs_uuid, "global_rsv_size")?,
        statfs_available: available,
    };
    health::striped_free(a, tree, live, &space).ok_or_else(|| invalid("unknown striped capacity"))
}

pub(super) fn measure(
    pool: &str,
    layout: &Layout,
    a: &Area,
) -> Result<(health::LiveSpace, activation::VerifiedArea)> {
    let path = online(pool, a)?;
    let v = activation::probe(pool, layout, a)?;
    require(v.status.writable, "area not writable")?;
    // The chunk tree on disk is one commit behind. Read the live totals after
    // it, and count what they have more as taken from the unallocated space.
    let uncommitted = health::uncommitted(a.striped(), &v.tree, |kind| {
        allocation(&a.fs_uuid, &format!("{kind}/total_bytes"))
    })?;
    let mut device_bytes = BTreeMap::new();
    for (&id, member) in &v.devices {
        let (lv, size) = sizes(pool, leg(layout, member)?, &a.fs_uuid, id)?;
        require(lv == size, "resize pending")?;
        device_bytes.insert(id, size);
    }
    let out = command("stat", &["-f", "-c", "%a %S", &path])?;
    let (blocks, size) = out
        .trim()
        .split_once(' ')
        .ok_or_else(|| invalid("missing statfs"))?;
    let statfs_available = blocks
        .parse::<u64>()
        .map_err(invalid)?
        .checked_mul(size.parse().map_err(invalid)?)
        .ok_or_else(|| invalid("statfs overflow"))?;
    let space = health::LiveSpace {
        device_bytes,
        uncommitted,
        free_data: chunk_headroom(&a.fs_uuid, "data")?,
        free_metadata: chunk_headroom(&a.fs_uuid, "metadata")?,
        global_reserve: allocation(&a.fs_uuid, "global_rsv_size")?,
        statfs_available,
    };
    Ok((space, v))
}
fn budget(pool: &str, layout: &Layout, a: &Area, already_allocated: bool) -> Result<u64> {
    let (space, v) = measure(pool, layout, a)?;
    // A fenced transfer can also fit entirely inside existing chunks.
    // This says nothing about further allocation on wider geometries.
    health::estimate(a, &v.tree, &space)
        .or_else(|| {
            if already_allocated && a.striped() {
                health::data_and_metadata(a, &v.tree, &space)
                    .and_then(|(data, _)| transfer_limit(&space, data))
                    .or_else(|| existing_budget(&space))
            } else if already_allocated {
                existing_budget(&space)
            } else {
                None
            }
        })
        .ok_or_else(|| invalid("no qualified estimate"))
}
/// A grow may make the data budget larger than the metadata already
/// allocated can cover. A smaller fenced transfer still fits. Keep the
/// same 1% and 8 MiB floor and never spend the global reserve.
fn transfer_limit(space: &health::LiveSpace, data: u64) -> Option<u64> {
    let room = space
        .free_metadata
        .checked_sub(space.global_reserve)?
        .checked_sub(8 << 20)?;
    Some(data.min(room.saturating_mul(100)))
}

fn existing_budget(space: &health::LiveSpace) -> Option<u64> {
    let data = space
        .free_data
        .min(space.statfs_available)
        .checked_sub(8 << 20)?;
    (space.free_metadata.checked_sub(space.global_reserve)? >= (8 << 20) + data.div_ceil(100))
        .then_some(data)
}
#[test]
fn transfer_fallback_does_not_spend_unallocated_chunks_or_reserves() {
    let mut s = health::LiveSpace {
        device_bytes: BTreeMap::new(),
        uncommitted: 0,
        free_data: 32 << 20,
        statfs_available: 24 << 20,
        free_metadata: 32 << 20,
        global_reserve: 4 << 20,
    };
    assert_eq!(existing_budget(&s), Some(16 << 20));
    assert_eq!(transfer_limit(&s, 80 << 30), Some(2000 << 20));
    assert_eq!(transfer_limit(&s, 1 << 30), Some(1 << 30));
    s.global_reserve = 25 << 20;
    assert_eq!(transfer_limit(&s, 1 << 30), None);
    s.global_reserve = 4 << 20;
    s.free_data = 7 << 20;
    assert_eq!(existing_budget(&s), None);
    s.free_data = 32 << 20;
    s.global_reserve = 24 << 20;
    assert_eq!(existing_budget(&s), None);
}
pub(super) fn plan(pool: &str, l: &Layout, p: &serde_json::Value) -> Result<Vec<Step>> {
    let a = l
        .areas
        .iter()
        .find(|a| p["area"] == a.fs_uuid)
        .ok_or_else(|| invalid("missing area"))?;
    require(
        !super::writers::home_has_attached_cache(l, &a.fs_uuid),
        "These folders have an SSD cache. Remove the cache first, then add the space.",
    )?;
    exact_steps(pool, l, a, requested(p)?, &BTreeMap::new())
}

/// What each disk of the storage gives for the space a person asked for.
pub(super) fn requested(p: &serde_json::Value) -> Result<u64> {
    charge(
        p["bytes"]
            .as_u64()
            .ok_or_else(|| invalid("missing budget"))?,
    )
}

// The automatic path already charged CoW, metadata and protected slack.
// Do not pass an exact step back through charge() and round it twice.
pub(super) fn exact_steps(
    pool: &str,
    l: &Layout,
    a: &Area,
    delta: u64,
    held: &BTreeMap<String, u64>,
) -> Result<Vec<Step>> {
    require(
        delta > 0 && delta.is_multiple_of(QUANTUM),
        "invalid growth quantum",
    )?;
    online(pool, a)?;
    require(
        !super::compact::interrupted(&a.fs_uuid)?,
        "The pool is still finishing an earlier change. Try again in a minute.",
    )?;
    let v = activation::probe(pool, l, a)?;
    require(v.status.writable, "area frozen")?;
    let mut steps = Vec::new();
    let mut resize = Vec::new();
    for (devid, member) in v.devices {
        let m = leg(l, &member)?;
        let (_, free_extents) = super::provision::report(pool, m)?;
        let free = placement::available(&Space {
            member: member.clone(),
            disk_bytes: m.disk.size_bytes,
            free_extents,
            reserved_extents: held.get(&member).copied().unwrap_or_default(),
        })?;
        let (from, fs) = sizes(pool, m, &a.fs_uuid, devid)?;
        require(
            from == fs && from % EXTENT == 0 && delta / EXTENT <= free,
            "The folder may already be growing, or the disks may not have enough room. Wait for any growth to finish, then try a smaller increase.",
        )?;
        let to = from
            .checked_add(delta)
            .ok_or_else(|| invalid("target overflow"))?;
        steps.push(Step::Extend {
            member: member.clone(),
            area: a.fs_uuid.clone(),
            from,
            to,
        });
        resize.push(Step::Resize {
            member,
            area: a.fs_uuid.clone(),
            devid,
            from,
            to,
        });
    }
    steps.extend(resize);
    Ok(steps)
}
fn classify(lv: u64, fs: u64, from: u64, to: u64, resize: bool) -> Observation {
    use Observation::*;
    match (lv, fs) {
        (x, y) if x == to && y == to => After,
        (x, y) if x == to && y == from => {
            if resize {
                Before
            } else {
                After
            }
        }
        (x, y) if x == from && y == from && !resize => Before,
        _ => Ambiguous,
    }
}
/// Between resize and publication only the fenced plan authorizes sizes
/// above the record. A larger LV alone never authorizes a chunk.
pub(super) fn verify_interrupted_size(
    j: &Job,
    pool: &str,
    a: &Area,
    member: &str,
    devid: u64,
    lv: u64,
    fs: u64,
) -> Result<()> {
    let d = a
        .devices
        .get(member)
        .ok_or_else(|| invalid("missing growth binding"))?;
    let mut targets = j.steps.iter().filter_map(|s| match s {
        Step::Resize {
            member: m,
            area,
            devid: id,
            from,
            to,
        } if m == member && area == &a.fs_uuid && *id == devid && *from == d.bytes => Some(*to),
        _ => None,
    });
    let to = targets
        .next()
        .ok_or_else(|| invalid("missing resize target"))?;
    let extension = Step::Extend {
        member: member.to_owned(),
        area: a.fs_uuid.clone(),
        from: d.bytes,
        to,
    };
    require(
        j.pool == pool
            && j.operation == enzimos_server_protocol::SmartOperation::SmartPoolGrow
            && j.layout.areas.contains(a)
            && targets.next().is_none()
            && to > d.bytes
            && to.is_multiple_of(EXTENT)
            && j.steps.contains(&extension)
            && classify(lv, fs, d.bytes, to, false) != Observation::Ambiguous,
        "unrecognized interrupted resize",
    )
}

pub(super) fn run(j: &Job, step: &Step, apply: bool) -> Result<Observation> {
    let (member, area, from, to, resize) = match step {
        Step::Extend {
            member,
            area,
            from,
            to,
        } => (member, area, *from, *to, false),
        Step::Resize {
            member,
            area,
            from,
            to,
            ..
        } => (member, area, *from, *to, true),
        _ => return Err(invalid("wrong resize step")),
    };
    let devid = j
        .steps
        .iter()
        .find_map(|s| match s {
            Step::Resize {
                member: m,
                area: a,
                devid,
                from: f,
                to: t,
            } if m == member && a == area && *f == from && *t == to => Some(*devid),
            _ => None,
        })
        .ok_or_else(|| invalid("missing device binding"))?;
    let m = leg(&j.layout, member)?;
    let path = activation::path(&j.pool, area);
    require(
        mounted(&path, area, 5)? && from < to && to % EXTENT == 0,
        "bad growth target",
    )?;
    let (lv, fs) = sizes(&j.pool, m, area, devid)?;
    let state = classify(lv, fs, from, to, resize);
    if apply {
        require(state == Observation::Before, "growth state changed")?;
        if resize {
            super::compact::forget_interrupted(&path, area)?;
            command(
                "btrfs",
                &["filesystem", "resize", &format!("{devid}:{to}"), &path],
            )?;
            super::failpoint("resize")?;
            command("btrfs", &["filesystem", "sync", &path])?;
            if let Err(e) = super::keep::renew(&path) {
                tracing::warn!(area, %e, "limit for files not raised yet");
            }
        } else {
            super::provision::report(&j.pool, m)?;
            super::linux::mutate_pv(
                m,
                "lvextend",
                &[
                    "-l",
                    &(to / EXTENT).to_string(),
                    &activation::lv_path(&j.pool, m, area),
                ],
            )?;
        }
    }
    Ok(state)
}
#[test]
fn targets_are_absolute_and_replay_distinguishes_both_layers() {
    use Observation::*;
    assert_eq!(charge(QUANTUM + 1).unwrap(), 2 * QUANTUM);
    assert!(charge(u64::MAX).is_err());
    assert_eq!(classify(1, 1, 1, 2, false), Before);
    assert_eq!(classify(2, 1, 1, 2, false), After);
    assert_eq!(classify(2, 1, 1, 2, true), Before);
    assert_eq!(classify(2, 2, 1, 2, true), After);
    assert_eq!(classify(3, 2, 1, 2, true), Ambiguous);
    assert_eq!(classify(1, 2, 1, 2, true), Ambiguous);
}
