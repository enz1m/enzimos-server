//! Geometry in physical extents. A witness describes LVM allocation,
//! never a promise about future filesystem writes.
use super::records::guid;
use super::{Result, invalid, require};
use enzimos_server_protocol::{PresetCapacity, SmartPreset};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

pub const EXTENT: u64 = 4 << 20;
// Release builds always use production geometry. Only the M0 test
// service has a reduced first leg and reserve. Record limits stay real.
const FIXTURE: bool = cfg!(all(feature = "m0-guest", debug_assertions, not(test)));
pub const STEP: u64 = if FIXTURE { 1 << 30 } else { 16 << 30 } / EXTENT;
const METADATA: u64 = if FIXTURE { 256 << 20 } else { 1 << 30 } / EXTENT;
const FLOOR: u64 = if FIXTURE { 512 << 20 } else { 8 << 30 };
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Space {
    pub member: String,
    pub disk_bytes: u64,
    pub free_extents: u64,
    pub reserved_extents: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Leg {
    pub member: String,
    pub extents: u64,
}

pub fn copies(p: SmartPreset) -> usize {
    match p {
        SmartPreset::Fast => 1,
        SmartPreset::Safe => 2,
        SmartPreset::SuperSafe => 3,
    }
}

pub(super) fn available(d: &Space) -> Result<u64> {
    require(
        guid(&d.member)
            && d.free_extents <= d.disk_bytes / EXTENT
            && d.reserved_extents <= d.free_extents,
        "invalid extent ledger",
    )?;
    let recovery = d.disk_bytes.div_ceil(100).max(FLOOR).div_ceil(EXTENT);
    Ok((d.free_extents - d.reserved_extents).saturating_sub(recovery))
}

// With N logical units, each disk contributes at most N copies. This
// condition is also sufficient: lay the chosen counts consecutively in
// rows of length N, so no column selects a physical disk twice.
fn maximum(free: &[u64], width: usize) -> u64 {
    let mut lo = 0;
    let mut hi = free.iter().sum::<u64>() / width as u64;
    while lo < hi {
        let n = lo + (hi - lo).div_ceil(2);
        if free.iter().map(|&v| v.min(n)).sum::<u64>() >= n * width as u64 {
            lo = n
        } else {
            hi = n - 1
        }
    }
    lo
}

/// A striped area grows all logical legs equally. Retain ordinary Safe if
/// using the common depth would leave any otherwise usable pairs behind.
pub(super) fn striped_fits(disks: &[Space]) -> Result<bool> {
    let units = ledger(disks)?
        .into_iter()
        .map(|l| l.extents / STEP)
        .collect::<Vec<_>>();
    Ok(common_depth_covers_pairs(&units))
}

fn common_depth_covers_pairs(units: &[u64]) -> bool {
    let depth = units.iter().copied().min().unwrap_or_default();
    (4..=5).contains(&units.len())
        && depth > 0
        && depth * units.len() as u64 / 2 == maximum(units, 2)
}

#[test]
fn striped_placement_keeps_the_ordinary_pair_budget() {
    assert!(!common_depth_covers_pairs(&[5, 5, 5]));
    assert!(common_depth_covers_pairs(&[5, 5, 5, 5]));
    assert!(common_depth_covers_pairs(&[5, 5, 5, 6]));
    assert!(!common_depth_covers_pairs(&[5, 5, 6, 6]));
    assert!(!common_depth_covers_pairs(&[5, 5, 5, 5, 6]));
    assert!(common_depth_covers_pairs(&[5; 5]));
    for count in 6..=32 {
        assert!(!common_depth_covers_pairs(&vec![5; count]));
    }
}

fn ledger(disks: &[Space]) -> Result<Vec<Leg>> {
    let mut ids = BTreeSet::new();
    require(!disks.is_empty() && disks.len() <= 32, "invalid disk count")?;
    let mut legs = Vec::new();
    for d in disks {
        require(ids.insert(&d.member), "duplicate physical disk")?;
        legs.push(Leg {
            member: d.member.clone(),
            extents: available(d)?,
        });
    }
    legs.sort_by(|a, b| b.extents.cmp(&a.extents).then(a.member.cmp(&b.member)));
    Ok(legs)
}

fn initial_extents(bytes: u64, width: usize, count: usize) -> u64 {
    let per = (bytes.div_ceil(EXTENT) * width as u64).div_ceil(count as u64);
    (per + METADATA).div_ceil(STEP) * STEP
}

pub(super) fn minimum_blank_disk(p: SmartPreset, count: usize, bytes: u64, overhead: u64) -> u64 {
    let initial = initial_extents(bytes, copies(p), count);
    // The reserve is the larger of the fixed floor and 1% of the disk.
    let with_floor = (initial + FLOOR.div_ceil(EXTENT)) * EXTENT + overhead;
    let with_percent = (100 * initial + overhead.div_ceil(EXTENT)).div_ceil(99) * EXTENT + overhead;
    with_floor.max(with_percent)
}

/// Maximum initial size across every selected disk, using the same rounded
/// leg size as placement.
pub(super) fn initial_capacity(p: SmartPreset, disks: &[Space]) -> Result<u64> {
    let legs = ledger(disks)?;
    let width = copies(p);
    let count = legs.len();
    if count < width {
        return Ok(0);
    }
    let smallest = legs[count - 1].extents;
    let bound = u128::from(smallest) * u128::from(EXTENT) * count as u128 / width as u128;
    let mut lo = 0;
    let mut hi = bound.min(u128::from(u64::MAX)) as u64;
    while lo < hi {
        let middle = lo + (hi - lo).div_ceil(2);
        if initial_extents(middle, width, count) <= smallest {
            lo = middle;
        } else {
            hi = middle - 1;
        }
    }
    Ok(lo)
}

/// New areas start on distinct largest-free disks. Charge one metadata
/// reserve per leg and round up to approved growth steps.
pub fn place(p: SmartPreset, disks: &[Space], bytes: u64) -> Result<Vec<Leg>> {
    let mut legs = ledger(disks)?;
    let width = copies(p);
    require(
        legs.len() >= width,
        &format!(
            "This protection needs at least {width} separate disks. Select or add another disk."
        ),
    )?;
    // Prefer a striped Fast area when two suitable disks exist. A
    // smaller unrelated disk must not prevent a larger allocation.
    let max = legs.iter().filter(|l| l.extents >= STEP).count();
    let mut chosen = None;
    for count in (width..=max).rev() {
        let needed = initial_extents(bytes, width, count);
        if legs[count - 1].extents >= needed {
            chosen = Some((count, needed));
            break;
        }
    }
    let (count, needed) = chosen.ok_or_else(|| {
        invalid("Not enough free space on separate disks for this size. Choose a smaller size, or more or larger disks.")
    })?;
    legs.truncate(count);
    for l in &mut legs {
        l.extents = needed;
    }
    Ok(legs)
}

/// Maximum logical allocation under the copy constraints, with physical
/// counts for each disk. Existing filesystem estimates are supplied only
/// after a sync and capped by statfs by the caller.
pub fn capacity(
    p: SmartPreset,
    disks: &[Space],
    estimated: Option<u64>,
) -> Result<(PresetCapacity, Vec<Leg>)> {
    let legs = ledger(disks)?;
    let width = copies(p);
    let raw = maximum(
        &disks
            .iter()
            .map(|d| d.disk_bytes / EXTENT)
            .collect::<Vec<_>>(),
        width,
    );
    let units: Vec<_> = legs.iter().map(|l| l.extents / STEP).collect();
    let n = maximum(&units, width);
    let mut remaining = n * width as u64;
    let mut witness = Vec::new();
    for (mut leg, free) in legs.into_iter().zip(units) {
        let count = free.min(n).min(remaining);
        if count > 0 {
            leg.extents = count * STEP;
            witness.push(leg);
            remaining -= count;
        }
    }
    require(remaining == 0, "incomplete allocation")?;
    let bytes = |v: u64| {
        v.checked_mul(EXTENT)
            .ok_or_else(|| invalid("capacity overflow"))
    };
    let reserved = disks.iter().try_fold(0u64, |sum, d| {
        Ok::<_, crate::operation::Refusal>(sum + d.free_extents - available(d)?)
    })?;
    Ok((
        PresetCapacity {
            preset: p,
            raw_bytes: bytes(raw)?,
            allocatable_bytes: bytes(n * STEP)?,
            reserved_bytes: bytes(reserved)?,
            largest_home_bytes: estimated.unwrap_or(0),
            aggregate_free_bytes: estimated.unwrap_or(0),
            blocked_by: if n == 0 {
                Some("insufficient-independent-extents".into())
            } else if estimated.is_none() {
                Some("writable-estimate-unknown".into())
            } else {
                None
            },
        },
        witness,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn initial_capacity_agrees_with_placement_at_the_limit() {
        let requested = 1 << 30;
        let overhead = 80 << 20;
        for preset in [SmartPreset::Safe, SmartPreset::SuperSafe] {
            let count = copies(preset);
            let minimum = minimum_blank_disk(preset, count, requested, overhead);
            let disks = |size: u64| {
                (0..count)
                    .map(|index| Space {
                        member: format!("00000000-0000-4000-8000-{index:012x}"),
                        disk_bytes: size,
                        free_extents: (size - overhead) / EXTENT,
                        reserved_extents: 0,
                    })
                    .collect::<Vec<_>>()
            };
            let undersized = disks(minimum - 1);
            assert_eq!(initial_capacity(preset, &undersized).unwrap(), 0);
            assert!(place(preset, &undersized, requested).is_err());
            let exact = disks(minimum);
            let limit = initial_capacity(preset, &exact).unwrap();
            assert!(limit >= requested);
            assert_eq!(place(preset, &exact, limit).unwrap().len(), count);
            assert!(place(preset, &exact, limit + 1).is_err());
        }
    }

    fn oracle(counts: &mut [u64], width: usize) -> u64 {
        let mut best = 0;
        for mask in 0u32..1 << counts.len() {
            let selected = |i: usize| mask & (1 << i) != 0;
            if mask.count_ones() as usize != width
                || counts
                    .iter()
                    .enumerate()
                    .any(|(i, &n)| selected(i) && n == 0)
            {
                continue;
            }
            for (i, n) in counts.iter_mut().enumerate() {
                if selected(i) {
                    *n -= 1;
                }
            }
            best = best.max(1 + oracle(counts, width));
            for (i, n) in counts.iter_mut().enumerate() {
                if selected(i) {
                    *n += 1;
                }
            }
        }
        best
    }
    #[test]
    fn witness_matches_independent_small_bin_search() {
        for n in 0..81 {
            let mut v = (0..4).map(|k| n / 3u64.pow(k) % 3).collect::<Vec<_>>();
            let disks = v
                .iter()
                .enumerate()
                .map(|(i, &u)| Space {
                    member: format!("10000000-0000-0000-0000-{i:012x}"),
                    disk_bytes: 128 << 30,
                    free_extents: (u + 1) * STEP,
                    reserved_extents: STEP / 2,
                })
                .collect::<Vec<_>>();
            for p in [SmartPreset::Safe, SmartPreset::SuperSafe, SmartPreset::Fast] {
                let w = copies(p);
                let (c, legs) = capacity(p, &disks, None).unwrap();
                let n = oracle(&mut v, w);
                assert_eq!(c.allocatable_bytes, n * STEP * EXTENT);
                assert_eq!(
                    legs.iter().map(|l| l.extents).sum::<u64>(),
                    n * STEP * w as u64
                );
                for leg in legs {
                    assert!(
                        leg.extents <= n * STEP
                            && leg.extents
                                <= available(
                                    disks.iter().find(|d| d.member == leg.member).unwrap()
                                )
                                .unwrap()
                    );
                }
            }
        }
    }
}

#[test]
fn plans_around_stranded_tails_and_keeps_recovery_space() {
    let mut disks = [20, 64, 96]
        .into_iter()
        .enumerate()
        .map(|(i, gib)| Space {
            member: format!("10000000-0000-0000-0000-{i:012x}"),
            disk_bytes: gib << 30,
            free_extents: (gib << 30) / EXTENT,
            reserved_extents: 0,
        })
        .collect::<Vec<_>>();
    let safe = place(SmartPreset::Safe, &disks, 16 << 30).unwrap();
    assert_eq!(safe.len(), 2);
    assert_eq!(safe[0].extents, 2 * STEP);
    assert!(place(SmartPreset::SuperSafe, &disks, 1).is_err());
    let fast = place(SmartPreset::Fast, &disks, 32 << 30).unwrap();
    assert_eq!(fast.len(), 2);
    disks[0].disk_bytes = 64 << 30;
    disks[0].free_extents = (64 << 30) / EXTENT;
    assert_eq!(place(SmartPreset::Safe, &disks, 1).unwrap().len(), 3);
    disks[0].member = disks[1].member.clone();
    assert!(place(SmartPreset::Safe, &disks, 1).is_err());
}
