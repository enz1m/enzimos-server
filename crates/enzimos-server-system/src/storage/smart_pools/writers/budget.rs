//! Per-leg CoW reservation and growth decision at an exclusive dispatch
//! boundary. The filesystem baseline must be renewed after every operation.
use super::super::{
    Layout, Result, activation, growth, health, invalid, placement, provision, require,
};
use super::{Capacity, capacity, eligible, request::Request};
use std::collections::BTreeMap;

const MIB: u64 = 1 << 20;
const CLUSTER: u64 = 128 << 10;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Charge {
    pub data: u64,
    pub metadata: u64,
    pub(in super::super) allocate: bool,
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
    let data = bytes.div_ceil(CLUSTER) * CLUSTER + 2 * CLUSTER * commands;
    // Include checksum, inode, directory and backref paths in addition to
    // the displaced extent paths. These bounds require kernel qualification.
    let metadata = touched
        .checked_add(data.div_ceil(4096))
        .and_then(|n| n.checked_mul(64 << 10))
        .and_then(|n| n.checked_add(4 * MIB * commands))
        .ok_or_else(overflow)?;
    Ok(Charge {
        data,
        metadata,
        allocate: req.can_allocate_data(),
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

pub fn assess(
    pool: &str,
    layout: &Layout,
    area: &str,
    charge: Charge,
    preferred: u64,
    held: &BTreeMap<String, u64>,
) -> Result<Capacity> {
    let home = layout
        .areas
        .iter()
        .find(|a| a.fs_uuid == area)
        .ok_or_else(|| invalid("unknown writer home"))?;
    require(eligible(layout, home), "ineligible writer layout")?;
    activation::writable(pool, layout)?;
    let (space, live) = growth::measure(pool, layout, home)?;
    require(live.bindings == home.devices, "changed writer devices")?;
    let mut extendable = [0u64; 2];
    for (slot, id) in extendable.iter_mut().zip(&home.legs) {
        let member = layout
            .members
            .iter()
            .find(|m| &m.records_guid == id)
            .ok_or_else(|| invalid("missing writer PV"))?;
        let (_, free_extents) = provision::report(pool, member)?;
        *slot = placement::available(&placement::Space {
            member: id.clone(),
            disk_bytes: member.disk.size_bytes,
            free_extents,
            reserved_extents: held.get(id).copied().unwrap_or_default(),
        })? * placement::EXTENT;
    }
    let (available, floor) = health::data_and_metadata(home.preset, &live.tree, &space)
        .ok_or_else(|| invalid("unverified writer space"))?;
    // A data LV extension does not itself allocate Btrfs metadata.
    // Back the larger of the geometry floor and the per-operation charge
    // (plus protected slack), in addition to the global reserve.
    let (metadata, deficit) = metadata_budget(
        space.free_metadata,
        space.global_reserve,
        floor,
        charge.metadata,
    )?;
    let tail = health::safe_tail(&live.tree, &space.device_bytes)?;
    let reserve = if deficit == 0 {
        0
    } else {
        let chunk = std::fs::read_to_string(format!(
            "/sys/fs/btrfs/{area}/allocation/metadata/chunk_size"
        ))
        .map_err(super::super::unavailable)?
        .trim()
        .parse::<u64>()
        .map_err(invalid)?;
        backing(deficit, chunk)?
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
        with_chunk_slack(size, data_cap, |extra| {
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
                extendable,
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
    if super::super::readiness::qualification_guest() {
        tracing::info!(%pool,available,metadata,allocated_metadata,deficit,tail,reserve,data_slack,data_charge=charge.data,metadata_charge=charge.metadata,preferred,?result,"Smart admission sample");
    }
    Ok(result)
}

// A small write can make Btrfs allocate a whole new data block group.
// For two equal RAID1 legs, budget 1/8 of total physical size (rounded
// above the allocator's 10% limit) up to the configured data chunk cap.
// Recompute on the proposed geometry before committing any extension.
fn with_chunk_slack(
    size: u64,
    cap: u64,
    mut compute: impl FnMut(u64) -> Result<(u64, u64, Capacity)>,
) -> Result<(u64, u64, Capacity, u64)> {
    let mut delta = 0;
    for _ in 0..32 {
        let extra = size
            .checked_add(delta)
            .ok_or_else(|| invalid("writer geometry overflow"))?
            .div_ceil(4)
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

fn metadata_budget(free: u64, global: u64, floor: u64, charge: u64) -> Result<(u64, u64)> {
    let target = charge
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
    extendable: [u64; 2],
) -> Result<(u64, u64, Capacity)> {
    if reserve == 0 {
        require(metadata >= charge.metadata, "unbacked metadata")?;
        return Ok((
            available,
            metadata,
            capacity(available, charge.data, preferred, extendable),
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
    let decision = capacity(usable, combined, goal, extendable);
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
                layout.writers_active.is_none()
                    && super::cohort::Cohort::lookup(&current.pool).is_none(),
                "admission must drain before growth",
            )?;
            match assess(&current.pool, &layout, area, charge, goal, held)? {
                Capacity::Ready => return Ok(Preparation::Ready(current)),
                Capacity::Full => return Ok(Preparation::Full),
                Capacity::Grow(delta) => {
                    require(
                        previous.is_none_or(|last| delta < last),
                        "writer growth made no measurable progress",
                    )?;
                    previous = Some(delta);
                    current = self.grow_for_writers(&current, area, delta, held)?;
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
        let floor = 328 * MIB;
        assert_eq!(
            metadata_budget(256 * MIB, 16 * MIB, floor, MIB).unwrap(),
            (232 * MIB, 88 * MIB)
        );
        assert_eq!(
            metadata_budget(2 * MIB, 4 * MIB, 0, MIB).unwrap(),
            (0, 11 * MIB)
        );
        assert!(metadata_budget(1, u64::MAX, floor, 0).is_err());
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
            decision(c.data, c.metadata, 0, 0, c, 2 * q, [0, q])
                .unwrap()
                .2,
            Capacity::Ready
        );
        let reserve = backing(1, 1 << 30).unwrap();
        let need = reserve + c.data;
        assert_eq!(
            decision(need, c.metadata - 1, need - 1, reserve, c, 0, [q, q])
                .unwrap()
                .2,
            Capacity::Grow(q)
        );
        assert_eq!(
            decision(need, c.metadata - 1, need - 1, reserve, c, 0, [0, q])
                .unwrap()
                .2,
            Capacity::Full
        );
        assert_eq!(
            decision(need, c.metadata - 1, need, reserve, c, 0, [0, q]).unwrap(),
            (c.data, c.metadata, Capacity::Ready)
        );
        assert!(decision(need, c.metadata - 1, need, 0, c, 0, [0, q]).is_err());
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
        with_chunk_slack(4 * q, 10 * q, |extra| {
            Ok((
                available,
                0,
                capacity(available, required + extra, 0, [extendable; 2]),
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
fn truncate_reserves_a_data_chunk_but_unlink_can_reclaim_the_tail() {
    let parse = |op, bytes: u64| {
        let wire = format!(
            "{op} 0123456789abcdef0123456789abcdef 11 20000 S-1-5-21-3-4-5-6 1 1 {bytes}\n"
        );
        let req = Request::parse(&wire).unwrap();
        reserve(&req, Some(req.displacement(|| Ok(8)).unwrap())).unwrap()
    };
    let truncate = parse("SPW", CLUSTER);
    let unlink = parse("SP1", 0);
    assert!(truncate.allocate && !unlink.allocate);
    assert!(truncate.data >= CLUSTER && truncate.metadata > unlink.metadata);
    let chunk = 1 << 30;
    let tail = chunk + unlink.data;
    let (.., capacity) =
        decision(tail, truncate.metadata, tail, chunk, truncate, 0, [0, 0]).unwrap();
    assert_eq!(capacity, Capacity::Full);
    assert_eq!(
        decision(tail, truncate.metadata, tail, 0, unlink, 0, [0, 0])
            .unwrap()
            .2,
        Capacity::Ready
    );
}
