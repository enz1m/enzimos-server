//! Evaluate every data, system and metadata chunk against the physical
//! inventory. Unknown profiles and truncated output never imply health.
use super::{Area, Result, invalid, require, unavailable};
use enzimos_server_protocol::{Salvage, SmartArea, SmartPreset};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy)]
pub(super) struct Geometry {
    preset: SmartPreset,
    striped: bool,
}
impl From<&Area> for Geometry {
    fn from(a: &Area) -> Self {
        Self {
            preset: a.preset,
            striped: a.striped(),
        }
    }
}
#[cfg(test)]
impl From<SmartPreset> for Geometry {
    fn from(preset: SmartPreset) -> Self {
        Self {
            preset,
            striped: false,
        }
    }
}
impl Geometry {
    fn profiles(self, n: usize) -> Result<(&'static str, &'static str)> {
        if self.striped {
            require(
                (3..=32).contains(&n) && self.preset == SmartPreset::Safe,
                "striped Safe requires 3 to 32 disks",
            )?;
            Ok(("raid10", "raid1c3"))
        } else {
            profiles(self.preset, n)
        }
    }
}

pub(super) fn area_profiles(a: &Area, n: usize) -> Result<(&'static str, &'static str)> {
    Geometry::from(a).profiles(n)
}

pub fn profiles(p: SmartPreset, n: usize) -> Result<(&'static str, &'static str)> {
    require(
        (super::placement::copies(p)..=32).contains(&n),
        "invalid profile width",
    )?;
    let data = match p {
        SmartPreset::SuperSafe => "raid1c3",
        SmartPreset::Safe => "raid1",
        SmartPreset::Fast if n == 1 => "single",
        SmartPreset::Fast => "raid0",
    };
    Ok((
        data,
        match n {
            1 => "dup",
            2 => "raid1",
            _ => "raid1c3",
        },
    ))
}

#[derive(Debug)]
pub(super) struct Chunk {
    pub(super) kind: String,
    pub(super) profile: String,
    pub(super) stripes: Vec<(u64, u64)>,
    pub(super) length: u64,
    /// Where it starts. A new chunk always comes behind all others.
    pub(super) logical: u64,
}

impl Chunk {
    fn physical_length(&self) -> u64 {
        if self.profile == "raid10" {
            self.length / (self.stripes.len() as u64 / 2)
        } else if self.profile == "raid0" {
            self.length / self.stripes.len() as u64
        } else {
            self.length
        }
    }
}

// Charge every allocated stripe, including metadata and system chunks.
// Keep existing stripes charged until a complete replacement chunk fits.
pub(super) fn evacuation(a: &Area, source: &str, tree: &str) -> Result<()> {
    let old = a.devices[source].devid;
    let n = a.legs.len() - 1;
    let (data, meta) = area_profiles(a, n)?;
    let mut free = BTreeMap::new();
    let reserve = if super::placement::STEP * super::placement::EXTENT == 1 << 30 {
        64 << 20
    } else {
        1 << 30
    };
    if a.striped() && n == 3 {
        return striped::evacuate(a, old, tree, reserve);
    }
    for d in a.devices.values().filter(|d| d.devid != old) {
        free.insert(d.devid, d.bytes.saturating_sub(reserve + (1 << 20)));
    }
    let mut incoming = 0u64;
    for c in complete_chunks(tree, a.striped())? {
        let profile = if c.kind == "DATA" { data } else { meta };
        let stripe = c.physical_length();
        for &(id, _) in &c.stripes {
            if id != old {
                let left = free.get_mut(&id).ok_or_else(|| invalid("unknown stripe"))?;
                *left = left
                    .checked_sub(stripe)
                    .ok_or_else(|| invalid("insufficient relocation workspace"))?;
            }
        }
        if c.profile != profile || c.stripes.iter().any(|&(id, _)| id == old) {
            let bytes = match profile {
                "raid0" => c.length.div_ceil(n as u64),
                "dup" => c
                    .length
                    .checked_mul(2)
                    .ok_or_else(|| invalid("chunk overflow"))?,
                _ => c.length,
            };
            incoming = incoming
                .checked_add(bytes)
                .ok_or_else(|| invalid("allocation overflow"))?;
        }
    }
    require(
        free.len() == n && free.values().all(|n| *n >= incoming),
        "insufficient evacuation capacity including metadata",
    )
}

fn number(s: &str) -> Result<u64> {
    s.parse().map_err(invalid)
}
/// Leaves out the keys that only lead to other blocks. btrfs prints those as
/// well once the tree has more than one block. It reports success even when it
/// can't read a block, so every block must have been printed.
fn items(tree: &str) -> Result<String> {
    let mut printed = BTreeSet::new();
    let mut linked = BTreeSet::new();
    let mut out = String::new();
    for line in tree.lines() {
        if let Some((_, to)) = line.split_once(") block ") {
            linked.insert(to.split_whitespace().next().unwrap_or_default());
            continue;
        }
        if let ["node" | "leaf", at, "level" | "items", ..] =
            line.split_whitespace().collect::<Vec<_>>()[..]
        {
            printed.insert(at);
        }
        out.push_str(line);
        out.push('\n');
    }
    if !linked.is_subset(&printed) || !out.contains("CHUNK_ITEM") {
        return Err(unavailable(
            "the chunk list could not be read from the disks",
        ));
    }
    Ok(out)
}

pub(super) fn parse(tree: &str) -> Result<Vec<Chunk>> {
    complete_chunks(tree, false)
}

fn complete_chunks(tree: &str, striped: bool) -> Result<Vec<Chunk>> {
    let chunks = read_chunks(tree, striped)?;
    let kinds: BTreeSet<&str> = chunks.iter().map(|c| c.kind.as_str()).collect();
    require(kinds.len() == 3, "incomplete chunk tree")?;
    Ok(chunks)
}

/// The chunks of a list that need not name all of them.
pub(super) fn listed(tree: &str) -> Result<Vec<Chunk>> {
    read_chunks(tree, false)
}

mod striped;
pub(super) use striped::missing_pairs;

fn read_chunks(tree: &str, striped_safe: bool) -> Result<Vec<Chunk>> {
    let mut chunks = Vec::new();
    let mut logical = BTreeSet::new();
    let items = items(tree)?;
    for block in items.split("key (FIRST_CHUNK_TREE CHUNK_ITEM ").skip(1) {
        let (key, body) = block
            .split_once(')')
            .ok_or_else(|| invalid("missing chunk key"))?;
        let start = number(key)?;
        require(logical.insert(start), "duplicate chunk")?;
        let mut length = None;
        let mut profile = None;
        let mut count = None;
        let mut pairs = false;
        let mut unit = false;
        let mut stripes = Vec::new();
        for line in body.lines() {
            let fields = line.split_whitespace().collect::<Vec<_>>();
            match fields.as_slice() {
                ["length", n, "owner", _, "stripe_len", size, "type", t, ..] => {
                    unit = *size == "65536";
                    require(
                        length.replace(number(n)?).is_none(),
                        "duplicate chunk length",
                    )?;
                    profile = Some(*t);
                }
                ["num_stripes", n, rest @ ..] => {
                    pairs = rest == ["sub_stripes", "2"];
                    require(
                        count.replace(number(n)?).is_none(),
                        "duplicate stripe count",
                    )?;
                }
                ["stripe", idx, "devid", d, "offset", offset, ..] => {
                    require(
                        number(idx)? == stripes.len() as u64 && number(d)? > 0,
                        "invalid stripe order",
                    )?;
                    stripes.push((number(d)?, number(offset)?));
                }
                ["stripe" | "length" | "num_stripes", ..] => {
                    return Err(invalid("malformed chunk"));
                }
                _ => (),
            }
        }
        let length = length.ok_or_else(|| invalid("missing chunk length"))?;
        let ty = profile.ok_or_else(|| invalid("missing profile"))?;
        let (kind, p) = ty.split_once('|').unwrap_or((ty, "SINGLE"));
        require(
            matches!(kind, "DATA" | "METADATA" | "SYSTEM")
                && count == Some(stripes.len() as u64)
                && length > 0,
            "invalid chunk shape",
        )?;
        let distinct = stripes
            .iter()
            .map(|(d, _)| d)
            .collect::<BTreeSet<_>>()
            .len();
        let n = stripes.len();
        require(
            match p {
                "DUP" => n == 2 && distinct == 1 && stripes[0] != stripes[1],
                "SINGLE" | "single" => n == 1,
                // On one disk if only that one had room.
                "RAID0" => distinct == n && n >= 1 && length.is_multiple_of(n as u64),
                "RAID1" => distinct == 2 && n == 2,
                "RAID10" => {
                    striped_safe
                        && kind == "DATA"
                        && n >= 2
                        && n.is_multiple_of(2)
                        && distinct == n
                        && pairs
                        && unit
                        && length.is_multiple_of(n as u64 / 2 * 65536)
                }
                "RAID1C3" => distinct == 3 && n == 3,
                _ => false,
            },
            "unsupported or ambiguous profile",
        )?;
        chunks.push(Chunk {
            kind: kind.into(),
            profile: p.to_ascii_lowercase(),
            stripes,
            length,
            logical: start,
        });
    }
    require(
        items.matches("CHUNK_ITEM").count() == chunks.len(),
        "incomplete chunk tree",
    )?;
    Ok(chunks)
}

/// Device numbers must come from the verified filesystem, with a unique
/// records partition behind each. Never infer them from leg order.
pub fn assess(
    area: &Area,
    tree: &str,
    devices: &BTreeMap<u64, String>,
    present: &BTreeSet<String>,
    scrubbed: bool,
) -> SmartArea {
    assess_sizes(area, tree, devices, present, scrubbed, None)
}

pub(super) fn assess_sizes(
    area: &Area,
    tree: &str,
    devices: &BTreeMap<u64, String>,
    present: &BTreeSet<String>,
    scrubbed: bool,
    growing: Option<&BTreeMap<u64, u64>>,
) -> SmartArea {
    let mut result = SmartArea {
        id: area.fs_uuid.clone(),
        preset: area.preset,
        readable: false,
        writable: false,
        redundancy: 0,
        salvage: Salvage::Unknown,
    };
    if area.striped() {
        if area.validate_striped().is_err()
            || devices.len() != area.legs.len()
            || area
                .devices
                .iter()
                .any(|(member, d)| devices.get(&d.devid) != Some(member))
        {
            return result;
        }
        let sizes = area.devices.values().map(|d| (d.devid, d.bytes)).collect();
        let live: BTreeSet<_> = devices
            .iter()
            .filter_map(|(&d, m)| present.contains(m).then_some(d))
            .collect();
        if let Ok(c) = striped::coverage(tree, growing.unwrap_or(&sizes), &live) {
            result.salvage = Salvage::Known;
            result.readable = c.copies > 0;
            // Only a single absent member may admit edits. Coverage alone
            // cannot prove the kernel can allocate new metadata.
            result.writable = result.readable && live.len() + 1 >= devices.len();
            if scrubbed {
                result.redundancy = c.copies.saturating_sub(1) as u8;
            }
        }
        return result;
    }
    let (Ok(chunks), Ok((data, meta))) = (parse(tree), profiles(area.preset, area.legs.len()))
    else {
        return result;
    };
    if devices.len() != area.legs.len()
        || devices.values().collect::<BTreeSet<_>>().len() != devices.len()
        || devices.values().any(|id| !area.legs.contains(id))
    {
        return result;
    }
    let count = devices.values().filter(|id| present.contains(*id)).count();
    let lost = count < devices.len();
    let mut readable = true;
    let mut matches = true;
    let mut redundancy = u8::MAX;
    for c in chunks {
        let mut live = BTreeSet::new();
        for (d, _) in &c.stripes {
            let Some(id) = devices.get(d) else {
                return result;
            };
            if present.contains(id) {
                live.insert(id);
            }
        }
        // Without all of its disks btrfs adds chunks with fewer copies.
        matches &= c.profile == if c.kind == "DATA" { data } else { meta }
            || lost && matches!(c.profile.as_str(), "raid1" | "single" | "dup");
        let striped = c.profile == "raid0";
        readable &= if striped {
            live.len() == c.stripes.len()
        } else {
            !live.is_empty()
        };
        redundancy = redundancy.min(if striped {
            0
        } else {
            live.len().saturating_sub(1) as u8
        });
    }
    let min = match meta {
        "raid1c3" => 3,
        "raid1" => 2,
        _ => 1,
    };
    result.salvage = Salvage::Known;
    result.readable = readable;
    result.writable = readable && matches && (lost || count >= min);
    result.redundancy = if scrubbed && readable { redundancy } else { 0 };
    result
}

pub struct LiveSpace {
    pub device_bytes: BTreeMap<u64, u64>,
    /// Bytes per device in chunks the tree does not list yet.
    pub uncommitted: u64,
    pub free_data: u64,
    pub free_metadata: u64,
    pub global_reserve: u64,
    pub statfs_available: u64,
}

/// Most bytes per device that new chunks took since `tree` was committed.
pub(super) fn uncommitted(
    striped: bool,
    tree: &str,
    total: impl Fn(&str) -> Result<u64>,
) -> Result<u64> {
    let mut listed = BTreeMap::new();
    for c in complete_chunks(tree, striped)? {
        *listed.entry(c.kind.to_lowercase()).or_insert(0u64) += c.length;
    }
    let mut sum = 0;
    for kind in ["data", "metadata", "system"] {
        // A striped chunk lies on one device if only that one had room.
        sum += total(kind)?.saturating_sub(listed.get(kind).copied().unwrap_or(0));
    }
    Ok(sum)
}

/// Common suffix after the last physical stripe on every participating
/// device. Even when a chunk uses only a subset, budget for any placement.
/// Call after data_and_metadata validates the ranges for overlap.
pub(super) fn common_tail(
    preset: impl Into<Geometry>,
    tree: &str,
    sizes: &BTreeMap<u64, u64>,
) -> Result<u64> {
    require(sizes.len() >= 2, "expected multiple devices")?;
    let geometry = preset.into();
    let (data, meta) = geometry.profiles(sizes.len())?;
    let mut end = BTreeMap::new();
    for (&id, &size) in sizes {
        let start = [1 << 20, 65 << 20, (256u64 << 30) + (1 << 20)]
            .into_iter()
            .filter(|x| *x <= size)
            .max()
            .ok_or_else(|| invalid("invalid device size"))?;
        end.insert(id, start);
    }
    for c in complete_chunks(tree, geometry.striped)? {
        let expected = if c.kind == "DATA" { data } else { meta };
        // parse() already requires distinct device IDs and the exact stripe
        // count for each replicated profile.
        require(c.profile == expected, "unexpected physical profile")?;
        let stripe_bytes = c.physical_length();
        for (id, offset) in c.stripes {
            let last = end
                .get_mut(&id)
                .ok_or_else(|| invalid("unknown physical stripe"))?;
            *last = (*last).max(
                offset
                    .checked_add(stripe_bytes)
                    .ok_or_else(|| invalid("invalid physical stripe"))?,
            );
        }
    }
    let mut tail = u64::MAX;
    for (id, offset) in end {
        let aligned = offset
            .checked_next_multiple_of(1 << 20)
            .ok_or_else(|| invalid("stripe overflow"))?;
        tail = tail.min(sizes[&id].saturating_sub(aligned));
    }
    Ok(tail)
}

#[cfg(test)]
pub(super) fn safe_tail(tree: &str, sizes: &BTreeMap<u64, u64>) -> Result<u64> {
    common_tail(SmartPreset::Safe, tree, sizes)
}

/// The room for new chunks between and behind the allocated ones, in pieces of
/// the size the kernel gives a chunk on each disk. What is smaller isn't
/// counted, and neither is the start of a disk, which the kernel leaves out.
pub(super) struct Gaps {
    /// Whole pieces on each disk, fewest first.
    pieces: Vec<u64>,
    /// How many disks one data chunk and one metadata chunk use.
    data: usize,
    metadata: usize,
    /// The least that one new chunk holds.
    pub(super) chunk: u64,
}

impl Gaps {
    /// How many data chunks fit for certain beside `metadata` chunks, whichever
    /// disks the kernel picks. New chunks stop fitting once too few disks have
    /// a piece left, so only those with the fewest count.
    pub(super) fn data_chunks(&self, metadata: u64) -> Option<u64> {
        [self.data, self.metadata]
            .into_iter()
            .map(|copies| {
                let scarce = self.pieces.len() + 1 - copies;
                let left: u64 = self.pieces[..scarce].iter().sum();
                let taken = metadata.checked_mul(self.metadata.min(scarce) as u64)?;
                Some(left.checked_sub(taken)? / self.data.min(scarce) as u64)
            })
            .collect::<Option<Vec<_>>>()?
            .into_iter()
            .min()
    }
}

/// None if the chunks aren't all of the current layout, or overlap.
pub(super) fn gaps(p: impl Into<Geometry>, tree: &str, space: &LiveSpace) -> Option<Gaps> {
    const M: u64 = 1 << 20;
    let n = space.device_bytes.len();
    let geometry: Geometry = p.into();
    let (data, meta) = geometry.profiles(n).ok()?;
    if n < 2 {
        return None;
    }
    let total = space
        .device_bytes
        .values()
        .try_fold(0u64, |sum, size| sum.checked_add(*size))?;
    // The kernel keeps a chunk below a tenth of all disks, and its part on one
    // disk below 1 GiB.
    let chunk = (total / 10).min(1 << 30);
    let piece = chunk.checked_next_multiple_of(16 * M)?;
    if chunk < 16 * M {
        return None;
    }
    let mut used: BTreeMap<_, _> = space
        .device_bytes
        .iter()
        .map(|(&id, &size)| (id, vec![(0, M), (size, size)]))
        .collect();
    for c in complete_chunks(tree, geometry.striped).ok()? {
        if c.profile != if c.kind == "DATA" { data } else { meta } {
            return None;
        }
        let size = c.physical_length();
        for (id, start) in c.stripes {
            used.get_mut(&id)?.push((start, start.checked_add(size)?));
        }
    }
    let striped = matches!(data, "raid0" | "raid10");
    // Each chunk the tree doesn't list yet can break one more piece than it
    // fills, and a striped one can be as small as a piece split over all disks.
    let parts = if striped { n.max(2) } else { 2 } as u64;
    let unlisted = space.uncommitted.checked_mul(parts)?.div_ceil(piece);
    let mut pieces = Vec::new();
    for runs in used.values_mut() {
        runs.sort_unstable();
        let mut whole = 0;
        for pair in runs.windows(2) {
            whole += pair[1].0.checked_sub(pair[0].1)? / piece;
        }
        pieces.push(whole.saturating_sub(unlisted));
    }
    pieces.sort_unstable();
    let copies = |profile| match profile {
        "raid1c3" => 3,
        "raid1" => 2,
        _ => n,
    };
    Some(Gaps {
        pieces,
        data: copies(data),
        metadata: copies(meta),
        chunk,
    })
}

/// Bound dashboard space by complete runs, including room for three-copy
/// metadata. Count only one logical piece per possible narrow allocation.
/// With fewer than three live legs, no new metadata chunk is assured.
pub(super) fn striped_free(a: &Area, tree: &str, live: usize, s: &LiveSpace) -> Option<u64> {
    const M: u64 = 1 << 20;
    let runs = gaps(a, tree, s)?;
    let inside = s.free_data.min(s.statfs_available);
    let room = s.free_metadata.saturating_sub(s.global_reserve);
    if live < 3 {
        return Some(
            inside
                .min(room.saturating_sub(8 * M).saturating_mul(100))
                .saturating_sub(8 * M),
        );
    }
    // Reserve against the upper bound before deducting the metadata pieces.
    let upper = s
        .free_data
        .checked_add(runs.data_chunks(0)?.checked_mul(runs.chunk)?)?;
    let needed = (upper.div_ceil(100) + 8 * M)
        .checked_add(s.global_reserve)?
        .saturating_sub(s.free_metadata);
    let count = runs.data_chunks(needed.div_ceil(runs.chunk));
    match count {
        Some(n) => Some(
            s.free_data
                .checked_add(n.checked_mul(runs.chunk)?)?
                .saturating_sub(8 * M)
                .min(s.statfs_available),
        ),
        None => Some(
            inside
                .min(room.saturating_sub(8 * M).saturating_mul(100))
                .saturating_sub(8 * M),
        ),
    }
}

/// Estimate only the geometries qualified by the fill tests. Physical gaps
/// never span an allocated range, even if aggregate space is ample.
pub(super) fn estimate(p: impl Into<Geometry>, tree: &str, space: &LiveSpace) -> Option<u64> {
    let (data, floor) = data_and_metadata(p, tree, space)?;
    (space.free_metadata.checked_sub(space.global_reserve)? >= floor).then_some(data)
}

/// The dashboard can promise only currently allocated metadata. Admission
/// can instead reserve the shortfall in verified, paired physical tails.
/// Neither path may skip the stripe, overlap and statfs checks below.
pub(super) fn data_and_metadata(
    p: impl Into<Geometry>,
    tree: &str,
    space: &LiveSpace,
) -> Option<(u64, u64)> {
    const M: u64 = 1 << 20;
    let n = space.device_bytes.len();
    let p = p.into();
    let width = if p.preset == SmartPreset::SuperSafe {
        3
    } else {
        2
    };
    let geometry = p;
    let (data, meta) = geometry.profiles(n).ok()?;
    if n < 2 || space.device_bytes.values().min() != space.device_bytes.values().max() {
        return None;
    }
    if space
        .device_bytes
        .values()
        .any(|&v| !(M..=1 << 50).contains(&v))
    {
        return None;
    }
    let mut spans = BTreeMap::new();
    let mut total = 0u64;
    for (&d, &size) in &space.device_bytes {
        total = total.checked_add(size)?;
        spans.insert(d, vec![(0, M), (size, size)]);
    }
    for c in complete_chunks(tree, geometry.striped).ok()? {
        if c.profile != if c.kind == "DATA" { data } else { meta } {
            return None;
        }
        let size = c.physical_length();
        for (d, start) in c.stripes {
            spans.get_mut(&d)?.push((start, start.checked_add(size)?));
        }
    }
    // Wider homes can mix distinct data and metadata stripe sets.
    // Never use aggregate free space to promise a contiguous allocation.
    if n > width || p.preset == SmartPreset::Fast {
        for runs in spans.values_mut() {
            runs.sort();
            if runs.windows(2).any(|pair| pair[0].1 > pair[1].0) {
                return None;
            }
        }
        let tail = common_tail(p, tree, &space.device_bytes)
            .ok()?
            .saturating_sub(space.uncommitted);
        let between = gaps(p, tree, space)
            .and_then(|g| g.data_chunks(0)?.checked_mul(g.chunk))
            .unwrap_or(0);
        // A striped area may allocate just one pair even on four disks.
        // Count only what is safe with that narrower allocation.
        let logical = space.free_data.checked_add(tail.max(between))?;
        return Some((
            logical.saturating_sub(8 * M).min(space.statfs_available),
            logical / 100 + 8 * M,
        ));
    }
    let mut gaps = Vec::new();
    for runs in spans.values_mut() {
        runs.sort();
        let mut free = std::collections::BinaryHeap::new();
        for pair in runs.windows(2) {
            free.push(pair[1].0.checked_sub(pair[0].1)? / (64 << 10));
        }
        gaps.push(free);
    }
    let limit = if width == 3 {
        total.div_ceil(160 * M).min(64) * 256
    } else {
        u64::MAX
    };
    let mut logical = space.free_data;
    loop {
        gaps.sort_by_key(|h| std::cmp::Reverse(h.peek().copied()));
        let units = limit.min(*gaps[width - 1].peek()?);
        if units == 0 {
            break;
        }
        for heap in &mut gaps[..width] {
            let left = heap.pop()? - units;
            heap.push(left);
        }
        logical = logical.checked_add(units.checked_mul(if p.preset == SmartPreset::Fast {
            128 << 10
        } else {
            64 << 10
        })?)?;
    }
    let taken = if p.preset == SmartPreset::Fast { 2 } else { 1 } * space.uncommitted;
    let logical = logical.saturating_sub(taken);
    let data = ((logical / (4 * M)).saturating_sub(2) * 4 * M).min(space.statfs_available);
    Some((data, logical / 100 + 8 * M))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn tree(data: &str) -> String {
        let mut out = String::new();
        for (i, k) in ["DATA", "METADATA", "SYSTEM"].iter().enumerate() {
            let p = if i == 0 { data } else { "RAID1" };
            let off = (i + 1) << 20;
            out += &format!(
                "key (FIRST_CHUNK_TREE CHUNK_ITEM {off})\nlength 1048576 owner 2 stripe_len 65536 type {k}|{p}\nnum_stripes 2 sub_stripes 1\nstripe 0 devid 1 offset {off}\nstripe 1 devid 2 offset {off}\n"
            );
        }
        out
    }
    #[test]
    fn a_chunk_tree_of_several_levels_is_read_completely() {
        let many = tree("RAID1");
        let (first, rest) = many.split_at(many[1..].find("key").unwrap() + 1);
        let link = |to| format!("\tkey (FIRST_CHUNK_TREE CHUNK_ITEM 1048576) block {to} gen 9\n");
        let whole = format!(
            "node 1 level 2 items 2\n{}{}node 2 level 1 items 1\n{}leaf 4 items 1\n{first}node 3 level 1 items 1\n{}leaf 5 items 2\n{rest}",
            link(2),
            link(3),
            link(4),
            link(5),
        );
        assert_eq!(parse(&whole).unwrap().len(), 3);
        for unread in [&whole.replace("leaf 5 items 2\n", ""), "btrfs-progs v7\n"] {
            assert_eq!(parse(unread).err().unwrap().0, "storage-state-unavailable");
        }
    }
    #[test]
    fn wide_safe_checks_two_data_copies_and_three_metadata_copies() {
        let mut map = tree("RAID1");
        for i in [2, 3] {
            let offset = i << 20;
            let old = format!(
                "RAID1\nnum_stripes 2 sub_stripes 1\nstripe 0 devid 1 offset {offset}\nstripe 1 devid 2 offset {offset}"
            );
            map = map.replace(&old, &format!("RAID1C3\nnum_stripes 3 sub_stripes 1\nstripe 0 devid 1 offset {offset}\nstripe 1 devid 2 offset {offset}\nstripe 2 devid 3 offset {offset}"));
        }
        for n in [3, 4] {
            let space = LiveSpace {
                device_bytes: (1..=n).map(|id| (id, 1 << 30)).collect(),
                uncommitted: 0,
                free_data: 0,
                free_metadata: 64 << 20,
                global_reserve: 8 << 20,
                statfs_available: 1 << 30,
            };
            assert!(estimate(SmartPreset::Safe, &map, &space).is_some());
            assert!(estimate(SmartPreset::Safe, &tree("RAID1"), &space).is_none());
            assert!(
                estimate(
                    SmartPreset::Safe,
                    &map.replace("devid 3", "devid 2"),
                    &space
                )
                .is_none()
            );
            assert!(
                estimate(
                    SmartPreset::Safe,
                    &map.replace("offset 3145728", "offset 2097152"),
                    &space
                )
                .is_none()
            );
        }
    }

    #[test]
    fn only_a_paired_physical_suffix_can_fund_more_metadata() {
        let sizes = BTreeMap::from([(1, 1024 << 20), (2, 1024 << 20)]);
        let map = tree("RAID1").replace("devid 2 offset 3145728", "devid 2 offset 805306368");
        assert_eq!(safe_tail(&map, &sizes).unwrap(), 255 << 20);
        assert!(safe_tail(&tree("RAID0"), &sizes).is_err());
    }
    #[test]
    fn a_mirror_goes_on_without_a_disk_and_stripes_do_not() {
        let mut a = Area {
            devices: Default::default(),
            fs_uuid: "test".into(),
            legs: vec!["a".into(), "b".into()],
            preset: SmartPreset::Safe,
            policy: None,
            striped: None,
            exclusive_folder: None,
        };
        let ids = BTreeMap::from([(1, "a".into()), (2, "b".into())]);
        let live = BTreeSet::from(["a".into()]);
        let h = assess(&a, &tree("RAID1"), &ids, &live, true);
        assert!(h.readable && h.writable && h.redundancy == 0);
        let all = BTreeSet::from(["a".into(), "b".into()]);
        let h = assess(&a, &tree("RAID1"), &ids, &all, true);
        assert!(h.writable && h.redundancy == 1);
        a.preset = SmartPreset::Fast;
        assert!(!assess(&a, &tree("RAID0"), &ids, &live, true).readable);
        assert_eq!(
            assess(
                &a,
                &tree("RAID0").replace("devid 2", "devid 1"),
                &ids,
                &all,
                true
            )
            .salvage,
            Salvage::Unknown
        );
    }
    #[test]
    fn production_growth_keeps_the_metadata_target_separate_from_data() {
        let s = LiveSpace {
            device_bytes: BTreeMap::from([(1, 32 << 30), (2, 32 << 30)]),
            uncommitted: 0,
            free_data: 0,
            free_metadata: 256 << 20,
            global_reserve: 16 << 20,
            statfs_available: 31 << 30,
        };
        let map = tree("RAID1");
        assert_eq!(estimate(SmartPreset::Safe, &map, &s), None);
        let (bytes, floor) = data_and_metadata(SmartPreset::Safe, &map, &s).unwrap();
        assert_eq!(bytes, s.statfs_available);
        assert!(floor > s.free_metadata);
        assert!(data_and_metadata(SmartPreset::Safe, &tree("RAID0"), &s).is_none());
        let overlap = map.replace("offset 3145728", "offset 2097152");
        assert!(data_and_metadata(SmartPreset::Safe, &overlap, &s).is_none());
    }
    #[test]
    fn chunks_the_tree_does_not_list_yet_are_not_offered_again() {
        let map = tree("RAID1");
        let new = uncommitted(false, &map, |kind| {
            Ok(if kind == "data" { 41 << 20 } else { 1 << 20 })
        })
        .unwrap();
        assert_eq!(new, 40 << 20);
        let mut s = LiveSpace {
            device_bytes: BTreeMap::from([(1, 128 << 20), (2, 128 << 20)]),
            uncommitted: 0,
            free_data: 0,
            free_metadata: 32 << 20,
            global_reserve: 1 << 20,
            statfs_available: 1 << 30,
        };
        let before = estimate(SmartPreset::Safe, &map, &s).unwrap();
        s.uncommitted = new;
        assert_eq!(estimate(SmartPreset::Safe, &map, &s), Some(before - new));
    }

    #[test]
    fn single_chunks_after_degraded_mount_are_readable_but_never_healthy_mirrors() {
        let text = tree("single")
            .replacen("num_stripes 2", "num_stripes 1", 1)
            .replacen("stripe 1 devid 2 offset 1048576\n", "", 1);
        let chunks = parse(&text).unwrap();
        assert_eq!(chunks[0].profile, "single");
        assert!(parse(&tree("single")).is_err());
    }
}
