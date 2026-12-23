//! Per-leg CoW reservation and growth decision at an exclusive dispatch
//! boundary. The filesystem baseline must be renewed after every operation.
use super::super::{
    Layout, Result, activation, growth, health, invalid, keep, placement, provision, require,
};
use super::{Capacity, eligible, request::Request};
#[cfg(test)]
use enzimos_server_protocol::SmartPreset;
use std::collections::BTreeMap;

const MIB: u64 = 1 << 20;
const CLUSTER: u64 = 128 << 10;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Charge {
    pub data: u64,
    pub metadata: u64,
    pub(in super::super) allocate: bool,
    /// Only removes files. This may use the metadata that everything else
    /// leaves alone, because a full pool has no other way to get room back.
    pub(in super::super) deletes: bool,
}

/// Count displaced extents under the same fence as dispatch. None means
/// that the caller could not establish the bound, never zero extents.
pub fn reserve(req: &Request, displaced: Option<u64>) -> Result<Charge> {
    let touched = displaced.ok_or_else(|| invalid("unknown displaced extent count"))?;
    let commands = u64::from(req.commands);
    let bytes = req.bytes as u64;
    let overflow = || invalid("unbounded metadata work");
    // Reserve both partial compression clusters per command. A prior
    // allocation or a shared extent does not discount any subsequent write.
    let written = bytes.div_ceil(CLUSTER) * CLUSTER + 2 * CLUSTER * commands;
    // Include checksum, inode, directory and backref paths in addition to
    // the displaced extent paths. These bounds require kernel qualification.
    let metadata = touched
        .checked_add(written.div_ceil(4096))
        .and_then(|n| n.checked_mul(64 << 10))
        .and_then(|n| n.checked_add(4 * MIB * commands))
        .ok_or_else(overflow)?;
    let allocate = req.can_allocate_data();
    Ok(Charge {
        data: if allocate { written } else { 0 },
        metadata,
        allocate,
        deletes: req.deletes(),
    })
}

/// A failed speculative expansion must not consume the last exact step.
pub fn watermark(dirty: u64, peak_per_second: u64, grow_p99_ms: u64) -> Result<u64> {
    let latency = 2000u128 + u128::from(grow_p99_ms);
    let incoming = latency
        .checked_mul(u128::from(peak_per_second))
        .ok_or_else(|| invalid("growth rate overflow"))?
        .div_ceil(1000);
    let needed = 2 * (u128::from(dirty) + incoming);
    let floor = if growth::QUANTUM == 512 * MIB {
        1024 * MIB
    } else {
        16 << 30
    };
    Ok(floor.max(u64::try_from(needed).map_err(invalid)?))
}

/// Live btrfs space telemetry for a fixed-size SMB writer home (Unsafe, Parity p=1,
/// FastMirror, or SSD-cached home) read from the verified mount root.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FixedSpaceTelemetry {
    pub free_data: u64,
    pub free_metadata: u64,
    pub global_reserve: u64,
    pub unallocated_bytes: u64,
    pub statfs_available: u64,
    pub meta_chunk_size: u64,
    pub meta_dup_factor: u64,
    pub data_dup_factor: u64,
}

/// Pure, fail-closed fixed-size capacity evaluator (Follow-up #5).
/// Conservatively accounts for physical chunk backing, profile replication (including DUP
/// metadata where present), shared unallocated space, global reserve, and displaced extents
/// WITHOUT double-counting the same unallocated bytes for both data and metadata.
pub fn assess_fixed_space(t: FixedSpaceTelemetry, charge: Charge) -> Result<Capacity> {
    require(
        (1..=3).contains(&t.meta_dup_factor)
            && (1..=3).contains(&t.data_dup_factor)
            && (MIB..=1 << 30).contains(&t.meta_chunk_size)
            && t.meta_chunk_size.is_multiple_of(64 << 10),
        "unknown fixed-home btrfs allocation telemetry",
    )?;
    // Metadata safety floor: global_reserve + max(8 MiB floor, charge.metadata + 8 MiB slack).
    let meta_floor = 8 * MIB;
    let (_free_meta_usable, meta_deficit) =
        metadata_budget(t.free_metadata, t.global_reserve, meta_floor, charge)?;
    let meta_unalloc_needed = if meta_deficit == 0 {
        0
    } else {
        backing(meta_deficit, t.meta_chunk_size)?
            .checked_mul(t.meta_dup_factor)
            .ok_or_else(|| invalid("fixed-home metadata backing overflow"))?
    };
    if t.unallocated_bytes < meta_unalloc_needed {
        return Ok(Capacity::Full);
    }
    // Single shared pool: subtract metadata backing BEFORE computing remaining data headroom!
    let remaining_unalloc = t.unallocated_bytes - meta_unalloc_needed;
    let logical_unalloc_for_data = remaining_unalloc / t.data_dup_factor;
    // Reserve 8 MiB chunk-rounding slack when allocating new data.
    let data_slack = if charge.allocate { 8 * MIB } else { 0 };
    let usable_data = t
        .free_data
        .saturating_add(logical_unalloc_for_data)
        .min(t.statfs_available)
        .saturating_sub(data_slack);
    if charge.data > usable_data {
        return Ok(Capacity::Full);
    }
    Ok(Capacity::Ready)
}

/// Parse `Device unallocated:` and metadata/data profile replication factors (`DUP` = 2, `single` = 1)
/// from `btrfs filesystem usage -b <mount_dir>`. Unknown output fails closed!
pub fn parse_fixed_usage(usage_out: &str) -> Result<(u64, u64, u64)> {
    let mut unallocated: Option<u64> = None;
    let mut meta_dup: Option<u64> = None;
    let mut data_dup: Option<u64> = None;
    for line in usage_out.lines() {
        let t = line.trim();
        if let Some(rest) = t.strip_prefix("Device unallocated:") {
            let num = rest
                .trim()
                .trim_end_matches("B")
                .trim()
                .parse::<u64>()
                .map_err(invalid)?;
            unallocated = Some(num);
        } else if t.starts_with("Metadata,DUP:") {
            meta_dup = Some(meta_dup.unwrap_or(0).max(2));
        } else if t.starts_with("Metadata,single:") {
            meta_dup = Some(meta_dup.unwrap_or(0).max(1));
        } else if t.starts_with("Metadata,RAID1:") {
            meta_dup = Some(meta_dup.unwrap_or(0).max(2));
        } else if t.starts_with("Metadata,RAID1C3:") {
            meta_dup = Some(meta_dup.unwrap_or(0).max(3));
        } else if t.starts_with("Metadata,") {
            return Err(invalid("unsupported Metadata profile in btrfs usage"));
        } else if t.starts_with("Data,DUP:") {
            data_dup = Some(data_dup.unwrap_or(0).max(2));
        } else if t.starts_with("Data,single:") {
            data_dup = Some(data_dup.unwrap_or(0).max(1));
        } else if t.starts_with("Data,RAID1:") {
            data_dup = Some(data_dup.unwrap_or(0).max(2));
        } else if t.starts_with("Data,RAID1C3:") {
            data_dup = Some(data_dup.unwrap_or(0).max(3));
        } else if t.starts_with("Data,") {
            return Err(invalid("unsupported Data profile in btrfs usage"));
        }
    }
    Ok((
        unallocated.ok_or_else(|| invalid("missing Device unallocated in btrfs usage"))?,
        meta_dup.ok_or_else(|| invalid("missing Metadata profile in btrfs usage"))?,
        data_dup.ok_or_else(|| invalid("missing Data profile in btrfs usage"))?,
    ))
}

/// Live btrfs space telemetry for a multi-tier spanned parity home (`-d single -m raid1`
/// for >= 2 tiers, `-d single -m dup` for 1 tier).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpannedSpaceTelemetry {
    pub free_data: u64,
    pub free_metadata: u64,
    pub global_reserve: u64,
    pub tier_unallocated: Vec<u64>,
    pub statfs_available: u64,
    pub meta_chunk_size: u64,
    pub meta_profile_raid1: bool,
    pub data_dup_factor: u64,
}

/// Pure, fail-closed spanned-home capacity evaluator.
///
/// For >= 2 tiers, metadata is `RAID1` across distinct tiers: every metadata chunk needed
/// to cover `meta_deficit` must fit on two distinct tiers simultaneously. Remaining unallocated
/// space across all tiers then contributes to `Data,single` headroom.
pub fn assess_spanned_space(t: SpannedSpaceTelemetry, charge: Charge) -> Result<Capacity> {
    require(
        !t.tier_unallocated.is_empty()
            && (1..=3).contains(&t.data_dup_factor)
            && (MIB..=1 << 30).contains(&t.meta_chunk_size)
            && t.meta_chunk_size.is_multiple_of(64 << 10),
        "unknown spanned-home btrfs allocation telemetry",
    )?;
    if t.tier_unallocated.len() >= 2 {
        require(
            t.meta_profile_raid1,
            "spanned parity home with >= 2 tiers requires RAID1 metadata across tiers",
        )?;
    }
    let meta_floor = 8 * MIB;
    let (_free_meta_usable, meta_deficit) =
        metadata_budget(t.free_metadata, t.global_reserve, meta_floor, charge)?;
    let mut rem = t.tier_unallocated;
    if meta_deficit > 0 {
        let chunks = backing(meta_deficit, t.meta_chunk_size)? / t.meta_chunk_size;
        if rem.len() >= 2 {
            for _ in 0..chunks {
                rem.sort_unstable_by(|a, b| b.cmp(a));
                if rem[0] < t.meta_chunk_size || rem[1] < t.meta_chunk_size {
                    return Ok(Capacity::Full);
                }
                rem[0] -= t.meta_chunk_size;
                rem[1] -= t.meta_chunk_size;
            }
        } else {
            let need = chunks
                .checked_mul(t.meta_chunk_size)
                .and_then(|v| v.checked_mul(2))
                .ok_or_else(|| invalid("spanned-home DUP metadata overflow"))?;
            if rem[0] < need {
                return Ok(Capacity::Full);
            }
            rem[0] -= need;
        }
    }
    let remaining_unalloc: u64 = rem.into_iter().fold(0u64, u64::saturating_add);
    let logical_unalloc_for_data = remaining_unalloc / t.data_dup_factor;
    let data_slack = if charge.allocate { 8 * MIB } else { 0 };
    let usable_data = t
        .free_data
        .saturating_add(logical_unalloc_for_data)
        .min(t.statfs_available)
        .saturating_sub(data_slack);
    if charge.data > usable_data {
        return Ok(Capacity::Full);
    }
    Ok(Capacity::Ready)
}

/// Parse per-device unallocated bytes from `btrfs device usage -b <mount_dir>`.
pub fn parse_device_unallocated(usage_out: &str) -> Result<BTreeMap<String, u64>> {
    let mut out = BTreeMap::new();
    let mut current_dev: Option<String> = None;
    for line in usage_out.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('/') && trimmed.contains(", ID:") {
            let path = trimmed
                .split(',')
                .next()
                .map(str::trim)
                .unwrap_or_default()
                .to_owned();
            current_dev = (!path.is_empty()).then_some(path);
        } else if let Some(rest) = trimmed.strip_prefix("Unallocated:")
            && let Some(dev) = current_dev.take()
        {
            let bytes = rest
                .trim()
                .trim_end_matches('B')
                .trim()
                .parse::<u64>()
                .map_err(invalid)?;
            out.insert(dev, bytes);
        }
    }
    require(
        !out.is_empty(),
        "missing per-device unallocated bytes in btrfs device usage",
    )?;
    Ok(out)
}

/// Live spanned-home capacity check verifying mounted Btrfs devices match every committed
/// tier of `ps` and requiring RAID1 metadata across >= 2 distinct tiers when spanned.
pub fn assess_spanned_home(
    pool: &str,
    ps: &super::super::records::ParitySet,
    mount_dir: &str,
    charge: Charge,
) -> Result<Capacity> {
    let fs_uuid = &ps.fs_uuid;
    let out = super::super::linux::command("stat", &["-f", "-c", "%a %S", mount_dir])?;
    let (blocks, size) = out
        .trim()
        .split_once(' ')
        .ok_or_else(|| invalid("missing statfs"))?;
    let statfs_available = blocks
        .parse::<u64>()
        .map_err(invalid)?
        .checked_mul(size.parse().map_err(invalid)?)
        .ok_or_else(|| invalid("statfs overflow"))?
        .min(keep::left(fs_uuid));
    let fs_usage =
        super::super::linux::command("btrfs", &["filesystem", "usage", "-b", mount_dir])?;
    let (_agg_unalloc, _meta_dup, data_dup_factor) = parse_fixed_usage(&fs_usage)?;
    let meta_profile_raid1 = fs_usage
        .lines()
        .any(|l| l.trim().starts_with("Metadata,RAID1:"))
        && !fs_usage.lines().any(|l| {
            l.trim().starts_with("Metadata,DUP:") || l.trim().starts_with("Metadata,single:")
        });
    let dev_usage = super::super::linux::command("btrfs", &["device", "usage", "-b", mount_dir])?;
    let parsed = parse_device_unallocated(&dev_usage)?;
    let mut expected_canonical = std::collections::BTreeSet::new();
    for dev in super::super::parity::all_tier_md_paths(pool, ps) {
        let real = std::fs::canonicalize(&dev)
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or(dev);
        expected_canonical.insert(real);
    }
    let mut observed_canonical = std::collections::BTreeSet::new();
    let mut tier_unallocated = Vec::with_capacity(parsed.len());
    for (dev, unalloc) in parsed {
        let real = std::fs::canonicalize(&dev)
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or(dev);
        observed_canonical.insert(real);
        tier_unallocated.push(unalloc);
    }
    require(
        observed_canonical == expected_canonical,
        "mounted spanned Btrfs devices do not match committed parity tiers",
    )?;
    let telemetry = SpannedSpaceTelemetry {
        free_data: growth::chunk_headroom(fs_uuid, "data")?,
        free_metadata: growth::chunk_headroom(fs_uuid, "metadata")?,
        global_reserve: growth::allocation(fs_uuid, "global_rsv_size")?,
        tier_unallocated,
        statfs_available,
        meta_chunk_size: growth::allocation(fs_uuid, "metadata/chunk_size")?,
        meta_profile_raid1,
        data_dup_factor,
    };
    assess_spanned_space(telemetry, charge)
}

/// Live fixed-size capacity check from the verified mount root (never reads raw bare LVs).
pub fn assess_fixed_home(
    pool: &str,
    fs_uuid: &str,
    mount_dir: &str,
    charge: Charge,
) -> Result<Capacity> {
    let out = super::super::linux::command("stat", &["-f", "-c", "%a %S", mount_dir])?;
    let (blocks, size) = out
        .trim()
        .split_once(' ')
        .ok_or_else(|| invalid("missing statfs"))?;
    let statfs_available = blocks
        .parse::<u64>()
        .map_err(invalid)?
        .checked_mul(size.parse().map_err(invalid)?)
        .ok_or_else(|| invalid("statfs overflow"))?
        .min(keep::left(fs_uuid));
    let usage = super::super::linux::command("btrfs", &["filesystem", "usage", "-b", mount_dir])?;
    let (unallocated_bytes, meta_dup_factor, data_dup_factor) = parse_fixed_usage(&usage)?;
    let telemetry = FixedSpaceTelemetry {
        free_data: growth::chunk_headroom(fs_uuid, "data")?,
        free_metadata: growth::chunk_headroom(fs_uuid, "metadata")?,
        global_reserve: growth::allocation(fs_uuid, "global_rsv_size")?,
        unallocated_bytes,
        statfs_available,
        meta_chunk_size: growth::allocation(fs_uuid, "metadata/chunk_size")?,
        meta_dup_factor,
        data_dup_factor,
    };
    let result = assess_fixed_space(telemetry, charge)?;
    if super::super::readiness::qualification_guest() {
        tracing::info!(
            %pool,
            %fs_uuid,
            free_data = telemetry.free_data,
            free_metadata = telemetry.free_metadata,
            unallocated = telemetry.unallocated_bytes,
            meta_dup = telemetry.meta_dup_factor,
            data_charge = charge.data,
            metadata_charge = charge.metadata,
            ?result,
            "Smart fixed-home admission sample"
        );
    }
    Ok(result)
}

pub(super) fn checked_assess(
    store: &super::Store,
    pool: &str,
    layout: &Layout,
    area: &str,
    charge: Charge,
    preferred: u64,
    held: &BTreeMap<String, u64>,
) -> Result<Capacity> {
    let layout = &*super::super::disk_move::others(store, pool, layout)?;
    let probe = || {
        let result = assess(pool, layout, area, charge, preferred, held)?;
        Ok(within_limit(result, keep::enforced(area), charge))
    };
    if let Some(ps) = layout.parity_sets.iter().find(|p| p.fs_uuid == area) {
        super::super::parity::session::validate(&store.journal, pool, ps, probe)
    } else {
        probe()
    }
}

/// The reservation counts far more metadata than a save takes, and may find no
/// place for it until deleted files are cleared. The limit for files already
/// keeps room for metadata, as it does for apps, which reserve nothing.
fn within_limit(result: Capacity, left: Option<u64>, charge: Charge) -> Capacity {
    let enough = charge.data.saturating_add(16 * MIB);
    if result == Capacity::Full && left.is_some_and(|left| left >= enough) {
        return Capacity::Ready;
    }
    result
}

pub fn assess(
    pool: &str,
    layout: &Layout,
    area: &str,
    charge: Charge,
    preferred: u64,
    held: &BTreeMap<String, u64>,
) -> Result<Capacity> {
    require(
        super::home_eligible_static(layout, area),
        "ineligible writer layout",
    )?;
    match super::WriterHome::resolve(layout, area) {
        Some(super::WriterHome::ParitySet { home_id, .. }) => {
            let mount_dir = super::super::parity::mount_path(pool, &home_id);
            require(
                super::super::linux::mounted(&mount_dir, area, 5)?
                    && activation::option(&mount_dir, "rw")?,
                "parity writer home not writable",
            )?;
            let ps = layout
                .parity_sets
                .iter()
                .find(|p| p.home_id == home_id)
                .ok_or_else(|| invalid("missing parity set"))?;
            if ps.is_spanned() {
                return assess_spanned_home(pool, ps, &mount_dir, charge);
            }
            return assess_fixed_home(pool, area, &mount_dir, charge);
        }
        Some(super::WriterHome::FastMirror { home_id, .. }) => {
            let mount_dir = super::super::ssd_tier::fast_mirror_mount_path(pool, &home_id);
            require(
                super::super::linux::mounted(&mount_dir, area, 5)?
                    && activation::option(&mount_dir, "rw")?,
                "FastMirror writer home not writable",
            )?;
            return assess_fixed_home(pool, area, &mount_dir, charge);
        }
        Some(super::WriterHome::Area { .. }) => {}
        None => return Err(invalid("unknown writer home")),
    }
    let home = layout
        .areas
        .iter()
        .find(|a| a.fs_uuid == area)
        .ok_or_else(|| invalid("unknown writer home"))?;
    require(eligible(layout, home), "ineligible writer layout")?;
    activation::home_writable(pool, layout, area)?;
    // Storage without one of its disks keeps its size until the repair.
    if !super::is_growable_area(home)
        || super::home_has_attached_cache(layout, &home.fs_uuid)
        || layout.home_degraded(area)
    {
        return assess_fixed_home(
            pool,
            &home.fs_uuid,
            &activation::path(pool, &home.fs_uuid),
            charge,
        );
    }
    let (mut space, live) = growth::measure(pool, layout, home)?;
    require(live.bindings == home.devices, "changed writer devices")?;
    let mut extendable = Vec::with_capacity(home.legs.len());
    // A new size has to be recorded on every disk of the pool.
    if !layout.local.missing.is_empty() {
        extendable.push(0);
    }
    for id in &home.legs {
        let member = layout
            .members
            .iter()
            .find(|m| &m.records_guid == id)
            .ok_or_else(|| invalid("missing writer PV"))?;
        let (_, free_extents) = provision::report(pool, member)?;
        extendable.push(
            placement::available(&placement::Space {
                member: id.clone(),
                disk_bytes: member.disk.size_bytes,
                free_extents,
                reserved_extents: held.get(id).copied().unwrap_or_default(),
            })? * placement::EXTENT,
        );
    }
    let left = keep::left(area);
    space.statfs_available = space.statfs_available.min(left);
    let (available, floor) = health::data_and_metadata(home.preset, &live.tree, &space)
        .ok_or_else(|| invalid("unverified writer space"))?;
    let available = available.min(left);
    // A data LV extension does not itself allocate Btrfs metadata.
    // Back the larger of the geometry floor and the per-operation charge
    // (plus protected slack), in addition to the global reserve.
    let (metadata, deficit) =
        metadata_budget(space.free_metadata, space.global_reserve, floor, charge)?;
    let tail = health::common_tail(home.preset, &live.tree, &space.device_bytes)?
        .saturating_sub(space.uncommitted);
    let metadata_chunk = growth::allocation(area, "metadata/chunk_size")?;
    let reserve = if deficit == 0 {
        0
    } else {
        backing(deficit, metadata_chunk)?
    };
    let allocated_metadata = metadata;
    let data_cap = if charge.allocate {
        std::fs::read_to_string(format!("/sys/fs/btrfs/{area}/allocation/data/chunk_size"))
            .map_err(super::super::unavailable)?
            .trim()
            .parse::<u64>()
            .map_err(invalid)?
    } else {
        0
    };
    require(
        !charge.allocate || (MIB..=10 << 30).contains(&data_cap),
        "unknown data chunk limit",
    )?;
    let size = home
        .devices
        .values()
        .next()
        .ok_or_else(|| invalid("missing writer devices"))?
        .bytes;
    let forecast = |data| {
        with_chunk_slack(size, home.legs.len() as u64, data_cap, |extra| {
            let combined = reserve
                .checked_add(extra)
                .ok_or_else(|| invalid("writer reservation overflow"))?;
            decision(
                available,
                metadata,
                tail,
                combined,
                Charge { data, ..charge },
                0,
                &extendable,
            )
        })
    };
    let target = preferred.max(charge.data);
    let preferred_result = forecast(target)?;
    // A speculative target may exhaust the last quantum when its own
    // enlarged chunk size is considered. Retry the exact hard minimum.
    let (available, metadata, result, data_slack) =
        if preferred_result.2 == Capacity::Full && target > charge.data {
            forecast(charge.data)?
        } else {
            preferred_result
        };
    let gaps = health::gaps(home.preset, &live.tree, &space);
    let fits = |data| {
        fits_between(
            gaps.as_ref(),
            space.free_data,
            space.statfs_available,
            deficit,
            metadata_chunk,
            Charge { data, ..charge },
        )
    };
    // Storage that was emptied is used again before the home grows.
    let result = match result {
        Capacity::Ready => Capacity::Ready,
        _ if fits(target) => Capacity::Ready,
        Capacity::Full if fits(charge.data) => Capacity::Ready,
        other => other,
    };
    if super::super::readiness::qualification_guest() {
        tracing::info!(%pool,available,metadata,allocated_metadata,deficit,tail,reserve,data_slack,data_charge=charge.data,metadata_charge=charge.metadata,preferred,?result,"Smart admission sample");
    }
    Ok(result)
}

/// Whether the charge fits into the chunks there are and into new ones in the
/// gaps, together with the metadata chunks that are missing.
fn fits_between(
    gaps: Option<&health::Gaps>,
    free_data: u64,
    statfs_available: u64,
    deficit: u64,
    metadata_chunk: u64,
    charge: Charge,
) -> bool {
    let Some(gaps) = gaps else {
        return false;
    };
    let metadata_chunks = deficit.div_ceil(metadata_chunk.clamp(1, gaps.chunk));
    if !charge.allocate {
        return charge.data == 0 && gaps.data_chunks(metadata_chunks).is_some();
    }
    let data = charge.data.saturating_add(8 * MIB);
    if data > statfs_available {
        return false;
    }
    let short = data.saturating_sub(free_data);
    if short == 0 && metadata_chunks == 0 {
        return true;
    }
    // The kernel may start another data chunk even if this one has room left.
    // One more piece stays free for the metadata of what comes later.
    let data_chunks = short.div_ceil(gaps.chunk) + 1;
    gaps.data_chunks(metadata_chunks.saturating_add(1))
        .is_some_and(|room| room >= data_chunks)
}

// A small write can make Btrfs allocate a whole new data block group.
// For equal legs, budget 1/8 of total physical size (rounded
// above the allocator's 10% limit) up to the configured data chunk cap.
// Recompute on the proposed geometry before committing any extension.
fn with_chunk_slack(
    size: u64,
    legs: u64,
    cap: u64,
    mut compute: impl FnMut(u64) -> Result<(u64, u64, Capacity)>,
) -> Result<(u64, u64, Capacity, u64)> {
    let mut delta = 0;
    for _ in 0..32 {
        let extra = size
            .checked_add(delta)
            .and_then(|bytes| bytes.checked_mul(legs))
            .ok_or_else(|| invalid("writer geometry overflow"))?
            .div_ceil(8)
            .min(cap);
        let (data, meta, result) = compute(extra)?;
        match result {
            Capacity::Grow(next) if next > delta => delta = next,
            Capacity::Grow(next) if next != delta => return Err(invalid("nonmonotonic growth")),
            Capacity::Ready if delta != 0 => return Err(invalid("nonmonotonic growth")),
            _ => return Ok((data, meta, result, extra)),
        }
    }
    Err(invalid("unstable writer reservation"))
}

fn metadata_budget(free: u64, global: u64, floor: u64, charge: Charge) -> Result<(u64, u64)> {
    if charge.deletes {
        // The kernel's own reserve is already missing from `free`.
        return Ok((free, charge.metadata.saturating_sub(free)));
    }
    let target = charge
        .metadata
        .checked_add(8 * MIB)
        .and_then(|n| global.checked_add(n.max(floor)))
        .ok_or_else(|| invalid("writer metadata overflow"))?;
    Ok((
        free.saturating_sub(global).saturating_sub(8 * MIB),
        target.saturating_sub(free),
    ))
}

// An LV extension increases unallocated space, never allocated metadata.
// Hold back the entire deficit and a full chunk of rounding slack on EACH
// leg, exclusive of the global reserve and the protected metadata floor.
fn backing(deficit: u64, chunk: u64) -> Result<u64> {
    require(
        (MIB..=1 << 30).contains(&chunk) && chunk.is_multiple_of(64 << 10),
        "unknown metadata chunk limit",
    )?;
    deficit
        .checked_add(chunk)
        .ok_or_else(|| invalid("metadata reservation overflow"))
}

fn decision(
    available: u64,
    metadata: u64,
    tail: u64,
    reserve: u64,
    charge: Charge,
    preferred: u64,
    extendable: &[u64],
) -> Result<(u64, u64, Capacity)> {
    if reserve == 0 {
        require(metadata >= charge.metadata, "unbacked metadata")?;
        return Ok((
            available,
            metadata,
            super::capacity_for_legs(available, charge.data, preferred, extendable),
        ));
    }
    let combined = charge
        .data
        .checked_add(reserve)
        .ok_or_else(|| invalid("combined writer budget overflow"))?;
    // Keep an independent contiguous-tail test. Already allocated data
    // chunks cannot pay a metadata deficit, even with ample statfs space.
    let usable = available.min(tail);
    let goal = preferred.saturating_add(reserve);
    let decision = super::capacity_for_legs(usable, combined, goal, extendable);
    let backed = if tail >= reserve {
        charge.metadata
    } else {
        metadata
    };
    Ok((usable.saturating_sub(reserve), backed, decision))
}

/// Resolve demand only at a drained boundary. The caller must close the
/// previous cohort before acquiring Store. A grow invalidates every old
/// binding, so the returned revision must be reauthorized before dispatch.
pub enum Preparation {
    Ready(super::Revision),
    Full,
}

impl super::Store {
    pub fn prepare_writers(
        &mut self,
        base: &super::Revision,
        area: &str,
        charge: Charge,
        preferred: u64,
        held: &BTreeMap<String, u64>,
    ) -> Result<Preparation> {
        let mut current = base.clone();
        let mut goal = preferred;
        let mut previous = None;
        loop {
            let layout = self.verified_layout(&current.pool)?;
            super::super::jobs::verify_layout(&current, &layout)?;
            require(
                layout.writer_epoch_for(area).is_none()
                    && super::cohort::Cohort::lookup_home(&current.pool, area).is_none(),
                "admission must drain before growth",
            )?;
            match checked_assess(self, &current.pool, &layout, area, charge, goal, held)? {
                Capacity::Ready => return Ok(Preparation::Ready(current)),
                Capacity::Full => return Ok(Preparation::Full),
                Capacity::Grow(delta) => {
                    require(
                        previous.is_none_or(|last| delta < last),
                        "writer growth made no measurable progress",
                    )?;
                    previous = Some(delta);
                    let prev = current.clone();
                    current = self.grow_for_writers(&current, area, delta, held)?;
                    if !super::cohort::Cohort::lookup_all(&current.pool).is_empty() {
                        let next_layout = self.verified_layout(&current.pool)?;
                        super::super::readiness::advance_writers(&prev, &current, &next_layout)?;
                    }
                    super::cohort::Cohort::advance_pool_heads(&current.pool, &current);
                    // One speculative allocation per sample. Never keep
                    // growing to chase an unavailable metadata chunk.
                    goal = 0;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn production_floor_and_global_reserve_are_fully_backed() {
        let other = |metadata| Charge {
            data: 0,
            metadata,
            allocate: false,
            deletes: false,
        };
        let floor = 328 * MIB;
        assert_eq!(
            metadata_budget(256 * MIB, 16 * MIB, floor, other(MIB)).unwrap(),
            (232 * MIB, 88 * MIB)
        );
        assert_eq!(
            metadata_budget(2 * MIB, 4 * MIB, 0, other(MIB)).unwrap(),
            (0, 11 * MIB)
        );
        assert!(metadata_budget(1, u64::MAX, floor, other(0)).is_err());
    }
    #[test]
    fn overwrites_and_namespace_changes_are_charged_independently() {
        let req = Request::parse(
            "SP1 0123456789abcdef0123456789abcdef 11 20000 S-1-5-21-3-4-5-6 2 2 1048576\n",
        )
        .unwrap();
        assert!(reserve(&req, None).is_err());
        assert!(reserve(&req, Some(u64::MAX)).is_err());
        let c = reserve(&req, Some(0)).unwrap();
        assert!(c.data > MIB && reserve(&req, Some(100)).unwrap().metadata > c.metadata);
        let q = growth::QUANTUM;
        assert_eq!(
            decision(c.data, c.metadata, 0, 0, c, 2 * q, &[0, q])
                .unwrap()
                .2,
            Capacity::Ready
        );
        let reserve = backing(1, 1 << 30).unwrap();
        let need = reserve + c.data;
        assert_eq!(
            decision(need, c.metadata - 1, need - 1, reserve, c, 0, &[q, q])
                .unwrap()
                .2,
            Capacity::Grow(q)
        );
        assert_eq!(
            decision(need, c.metadata - 1, need - 1, reserve, c, 0, &[0, q])
                .unwrap()
                .2,
            Capacity::Full
        );
        assert_eq!(
            decision(need, c.metadata - 1, need, reserve, c, 0, &[0, q]).unwrap(),
            (c.data, c.metadata, Capacity::Ready)
        );
        assert!(decision(need, c.metadata - 1, need, 0, c, 0, &[0, q]).is_err());
        assert!(backing(u64::MAX, 1 << 30).is_err());
    }
    #[test]
    fn double_the_whole_dirty_plus_latency_bound() {
        let rate = 2 << 30;
        assert_eq!(
            watermark(MIB, rate, 5500).unwrap(),
            2 * (MIB + 15 * (1 << 30))
        );
        assert!(watermark(u64::MAX, u64::MAX, u64::MAX).is_err());
    }
}

/// Sample submitted bytes over a rolling second, including the current turn.
/// There is only one executing mutation and every completion syncs. Queued
/// payload has its own cap. Using the largest observed growth time also
/// covers a p99 estimated from too few events to be useful.
#[derive(Default)]
pub(in super::super) struct Load {
    samples: std::collections::VecDeque<(std::time::Instant, u64)>,
    recent: u64,
    peak: u64,
    longest_ms: u64,
}

impl Load {
    pub(super) fn observe(&mut self, now: std::time::Instant, bytes: u64) -> Result<u64> {
        while let Some(&(t, n)) = self.samples.front() {
            if now.duration_since(t) < std::time::Duration::from_secs(1) {
                break;
            }
            self.recent -= n;
            self.samples.pop_front();
        }
        self.recent = self
            .recent
            .checked_add(bytes)
            .ok_or_else(|| invalid("writer rate overflow"))?;
        if self.samples.len() >= 1024 {
            // Coalesce into the newest bucket, never expire it early.
            self.samples.clear();
            self.samples.push_back((now, self.recent));
        } else {
            self.samples.push_back((now, bytes));
        }
        self.peak = self.peak.max(self.recent);
        self.target()
    }
    pub(super) fn elapsed(&mut self, duration: std::time::Duration) {
        self.longest_ms = self.longest_ms.max(
            duration
                .as_nanos()
                .div_ceil(1_000_000)
                .min(u64::MAX as u128) as u64,
        );
    }
    pub(in super::super) fn target(&self) -> Result<u64> {
        // The serialized, sync-before-next-turn broker bounds dirty data even
        // when vm.dirty_bytes is zero (ratio-based system policy).
        let dirty = std::fs::read_to_string("/proc/sys/vm/dirty_bytes")
            .map_err(super::super::unavailable)?
            .trim()
            .parse::<u64>()
            .map_err(invalid)?;
        watermark(
            dirty.max(super::admission::MAX_PAYLOAD as u64 + 32 * CLUSTER),
            self.peak,
            self.longest_ms,
        )
    }
}
#[test]
fn burst_measurement_keeps_the_high_watermark_after_idle() {
    let now = std::time::Instant::now();
    let mut load = Load::default();
    load.observe(now, 300).unwrap();
    load.observe(now + std::time::Duration::from_millis(999), 800)
        .unwrap();
    load.observe(now + std::time::Duration::from_secs(2), 1)
        .unwrap();
    assert_eq!((load.recent, load.peak), (1, 1100));
    load.elapsed(std::time::Duration::from_micros(1101));
    load.elapsed(std::time::Duration::from_micros(300));
    assert_eq!(load.longest_ms, 2);
}

#[test]
fn data_chunk_slack_is_recomputed_before_using_the_last_quantum() {
    let q = growth::QUANTUM;
    let cost = |available, required, extendable| {
        with_chunk_slack(4 * q, 2, 10 * q, |extra| {
            Ok((
                available,
                0,
                super::capacity(available, required + extra, 0, [extendable; 2]),
            ))
        })
        .unwrap()
    };
    // With no new chunk slack this would leave 129 MiB while the next
    // block group displaced the metadata reserve in the Dell fill run.
    assert_eq!(cost(2 * q, q + 1, q).2, Capacity::Grow(q));
    assert_eq!(cost(q, q, q).2, Capacity::Full);
    assert_eq!(cost(q, q, 2 * q).2, Capacity::Grow(2 * q));
    assert_eq!(cost(q, 0, q).2, Capacity::Ready);
}

#[test]
fn a_save_that_the_limit_for_files_allows_is_not_refused() {
    let charge = Charge {
        data: 8 * MIB,
        metadata: 400 * MIB,
        allocate: true,
        deletes: false,
    };
    let full = |left| within_limit(Capacity::Full, left, charge);
    assert_eq!(full(Some(24 * MIB)), Capacity::Ready);
    assert_eq!(full(Some(20 * MIB)), Capacity::Full);
    assert_eq!(full(None), Capacity::Full);
}

#[test]
fn truncate_reserves_a_data_chunk_but_unlink_can_reclaim_the_tail() {
    let parse = |op, bytes: u64| {
        let wire = format!(
            "{op} 0123456789abcdef0123456789abcdef 11 20000 S-1-5-21-3-4-5-6 1 1 {bytes}\n"
        );
        let req = Request::parse(&wire).unwrap();
        reserve(&req, Some(req.displacement())).unwrap()
    };
    let truncate = parse("SPW", CLUSTER);
    let unlink = parse("SP1", 0);
    assert!(truncate.allocate && !unlink.allocate);
    assert!(truncate.data >= CLUSTER && truncate.metadata > unlink.metadata);
    let chunk = 1 << 30;
    let tail = chunk + unlink.data;
    let (.., capacity) =
        decision(tail, truncate.metadata, tail, chunk, truncate, 0, &[0, 0]).unwrap();
    assert_eq!(capacity, Capacity::Full);
    assert_eq!(
        decision(tail, truncate.metadata, tail, 0, unlink, 0, &[0, 0])
            .unwrap()
            .2,
        Capacity::Ready
    );
}

#[test]
fn three_leg_supersafe_uses_limiting_third_leg() {
    let q = growth::QUANTUM;
    let c = Charge {
        data: 4 * MIB,
        metadata: 2 * MIB,
        allocate: true,
        deletes: false,
    };
    // Third leg is 0 -> cannot grow even though legs 0 & 1 have ample room!
    assert_eq!(
        decision(0, c.metadata, 0, 0, c, q, &[4 * q, 4 * q, 0])
            .unwrap()
            .2,
        Capacity::Full
    );
    // Third leg has 1 quantum -> grows by exactly 1 quantum.
    assert_eq!(
        decision(0, c.metadata, 0, 0, c, 3 * q, &[4 * q, 4 * q, q])
            .unwrap()
            .2,
        Capacity::Grow(q)
    );
}

#[test]
fn fixed_home_budget_accounts_for_dup_without_double_counting_and_fails_closed() {
    let base = FixedSpaceTelemetry {
        free_data: 0,
        free_metadata: 16 * MIB,
        global_reserve: 16 * MIB,
        unallocated_bytes: 128 * MIB,
        statfs_available: 128 * MIB,
        meta_chunk_size: 32 * MIB,
        meta_dup_factor: 2,
        data_dup_factor: 1,
    };
    // Metadata deficit = (16+10 - 16) = 10 MiB; backing = (10 + 32) * 2 (DUP) = 84 MiB!
    // Remaining unallocated for data = 128 - 84 = 44 MiB; minus 8 MiB data slack = 36 MiB usable.
    let c_fit = Charge {
        data: 36 * MIB,
        metadata: 2 * MIB,
        allocate: true,
        deletes: false,
    };
    assert_eq!(assess_fixed_space(base, c_fit).unwrap(), Capacity::Ready);

    // Asking for 37 MiB data must NOT double-count the 84 MiB reserved for DUP metadata!
    let c_over_data = Charge {
        data: 37 * MIB,
        metadata: 2 * MIB,
        allocate: true,
        deletes: false,
    };
    assert_eq!(
        assess_fixed_space(base, c_over_data).unwrap(),
        Capacity::Full
    );

    // Metadata pressure exhausting unallocated bytes -> Capacity::Full.
    let tight_meta = FixedSpaceTelemetry {
        unallocated_bytes: 80 * MIB,
        ..base
    };
    assert_eq!(
        assess_fixed_space(tight_meta, c_fit).unwrap(),
        Capacity::Full
    );

    // Unknown/invalid telemetry -> fails closed with Err!
    let bad = FixedSpaceTelemetry {
        meta_dup_factor: 0,
        ..base
    };
    assert!(assess_fixed_space(bad, c_fit).is_err());

    // Usage parser extracts DUP metadata & single data and fails closed on missing fields.
    let sample = "\
Overall:
    Device size:                 268435456B
    Device allocated:            134217728B
    Device unallocated:          134217728B
Data,single: Size:67108864B, Used:4194304B (6.25%)
Metadata,DUP: Size:33554432B, Used:262144B (0.78%)
";
    assert_eq!(parse_fixed_usage(sample).unwrap(), (134_217_728, 2, 1));
    assert!(parse_fixed_usage("incomplete output").is_err());
    // Unrecognized additional profile alongside recognized ones must fail closed.
    let unknown_profile = format!("{sample}Data,RAID5: Size:33554432B, Used:0B (0.00%)\n");
    assert!(parse_fixed_usage(&unknown_profile).is_err());
    let unknown_meta = format!("{sample}Metadata,RAID1C4: Size:33554432B, Used:0B (0.00%)\n");
    assert!(parse_fixed_usage(&unknown_meta).is_err());
}

// Cleanup only unlinks pinned entries. It cannot allocate file data, but
// displaced extents still need metadata paths, just as for an SMB unlink.
pub(super) fn deletion(entries: usize, displaced: u64) -> Result<Charge> {
    require((1..=8).contains(&entries), "invalid cleanup batch")?;
    let metadata = displaced
        .checked_mul(64 << 10)
        .and_then(|v| v.checked_add(4 * MIB * entries as u64))
        .ok_or_else(|| invalid("cleanup metadata overflow"))?;
    Ok(Charge {
        data: 0,
        metadata,
        allocate: false,
        deletes: true,
    })
}

#[test]
fn cleanup_needs_metadata_but_no_free_data_chunk() {
    let charge = deletion(1, 2).unwrap();
    let space = FixedSpaceTelemetry {
        free_data: 0,
        free_metadata: 64 * MIB,
        global_reserve: 8 * MIB,
        unallocated_bytes: 0,
        statfs_available: 0,
        meta_chunk_size: 64 * MIB,
        meta_dup_factor: 1,
        data_dup_factor: 1,
    };
    assert!(matches!(
        assess_fixed_space(space, charge).unwrap(),
        Capacity::Ready
    ));
    assert!(matches!(
        assess_fixed_space(
            space,
            Charge {
                data: 8 * MIB,
                allocate: true,
                deletes: false,
                ..charge
            }
        )
        .unwrap(),
        Capacity::Full
    ));
    assert!(deletion(1, u64::MAX).is_err());
    assert!(deletion(9, 0).is_err());
}

#[test]
fn wide_chunk_allowance_scales_with_the_total_physical_size() {
    let measure = |legs| {
        with_chunk_slack(8 << 30, legs, 10 << 30, |_| Ok((0, 0, Capacity::Ready)))
            .unwrap()
            .3
    };
    assert_eq!(measure(3), 3 << 30);
    assert_eq!(measure(4), 4 << 30);
    assert_eq!(measure(32), 10 << 30);
}

#[test]
fn spanned_home_requires_raid1_metadata_across_two_distinct_tiers() {
    let charge = Charge {
        data: 64 * MIB,
        metadata: 64 * MIB,
        allocate: true,
        deletes: false,
    };
    // Multi-tier home without RAID1 metadata MUST fail closed.
    let non_raid1 = SpannedSpaceTelemetry {
        free_data: 0,
        free_metadata: 0,
        global_reserve: 16 * MIB,
        tier_unallocated: vec![4 << 30, 4 << 30],
        statfs_available: 8 << 30,
        meta_chunk_size: 256 * MIB,
        meta_profile_raid1: false,
        data_dup_factor: 1,
    };
    assert!(assess_spanned_space(non_raid1, charge).is_err());

    // Two tiers where Tier 0 has 4 GiB free and Tier 1 has only 128 MiB (< 256 MiB meta chunk)
    // cannot place a RAID1 metadata chunk across 2 distinct tiers -> Capacity::Full!
    let skewed = SpannedSpaceTelemetry {
        free_data: 0,
        free_metadata: 0,
        global_reserve: 16 * MIB,
        tier_unallocated: vec![4 << 30, 128 * MIB],
        statfs_available: 4 << 30,
        meta_chunk_size: 256 * MIB,
        meta_profile_raid1: true,
        data_dup_factor: 1,
    };
    assert!(matches!(
        assess_spanned_space(skewed, charge).unwrap(),
        Capacity::Full
    ));

    // When >= 2 distinct tiers each have >= meta_chunk_size unallocated, RAID1 metadata fits -> Ready.
    let balanced = SpannedSpaceTelemetry {
        free_data: 0,
        free_metadata: 0,
        global_reserve: 16 * MIB,
        tier_unallocated: vec![4 << 30, 512 * MIB],
        statfs_available: 4 << 30,
        meta_chunk_size: 256 * MIB,
        meta_profile_raid1: true,
        data_dup_factor: 1,
    };
    assert!(matches!(
        assess_spanned_space(balanced, charge).unwrap(),
        Capacity::Ready
    ));
}

#[test]
fn room_between_chunks_is_used_and_a_full_home_can_still_delete() {
    const G: u64 = 1 << 30;
    let chunk = |at: u64, bytes: u64, kind: &str| {
        format!(
            "key (FIRST_CHUNK_TREE CHUNK_ITEM {at})\nlength {bytes} owner 2 stripe_len 65536 type {kind}|RAID1\nnum_stripes 2 sub_stripes 1\nstripe 0 devid 1 offset {at}\nstripe 1 devid 2 offset {at}\n"
        )
    };
    // Chunks from end to end, then two in the middle and a small one go away.
    let full: Vec<_> = (1..60).map(|n| (n * G, G)).collect();
    let map = |freed: &[u64]| {
        let left = full.iter().filter(|(at, _)| !freed.contains(&(at / G)));
        let data = left.map(|&(at, bytes)| chunk(at, bytes, "DATA"));
        chunk(MIB, 8 * MIB, "SYSTEM")
            + &chunk(9 * MIB, 1014 * MIB, "METADATA")
            + &data.collect::<String>()
    };
    let space = health::LiveSpace {
        device_bytes: BTreeMap::from([(1, 60 * G), (2, 60 * G)]),
        uncommitted: 0,
        free_data: 0,
        free_metadata: 900 * MIB,
        global_reserve: 5 * MIB,
        statfs_available: 60 * G,
    };
    let save = |data| Charge {
        data,
        metadata: 20 * MIB,
        allocate: true,
        deletes: false,
    };
    let fits = |freed: &[u64], deficit, charge| {
        let gaps = health::gaps(SmartPreset::Safe, &map(freed), &space);
        fits_between(gaps.as_ref(), 0, 60 * G, deficit, G, charge)
    };
    assert!(!fits(&[], 0, save(MIB)));
    assert!(!fits(&[20, 40], 0, save(MIB)), "keeps one for metadata");
    assert!(fits(&[20, 30, 40], 0, save(MIB)));
    assert!(!fits(&[20, 30, 40], 1, save(MIB)));
    assert!(!fits(&[20, 30, 40], 0, save(G)));
    assert!(fits(&[20, 30, 40, 50], 0, save(G)));
    let wrong = map(&[20, 30, 40]).replacen("DATA|RAID1", "DATA|RAID0", 1);
    assert!(health::gaps(SmartPreset::Safe, &wrong, &space).is_none());

    let wire =
        |op| format!("{op} 0123456789abcdef0123456789abcdef 11 20000 S-1-5-21-3-4-5-6 1 1 0\n");
    let charge = |op| reserve(&Request::parse(&wire(op)).unwrap(), Some(64)).unwrap();
    for op in ["SPD", "SP1"] {
        assert_eq!(charge(op).data, 0);
        let short = metadata_budget(16 * MIB, 5 * MIB, 8 * MIB, charge(op))
            .unwrap()
            .1;
        assert_eq!(short == 0, op == "SPD");
        assert_eq!(fits(&[], short, charge(op)), op == "SPD");
    }
}
