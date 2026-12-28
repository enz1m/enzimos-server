//! What a disk that comes back has to get again. md marks a part on every disk
//! before it writes there. It takes the mark away on a disk only after that disk
//! wrote its cache out, but the disks don't wait for each other. So the disks
//! that stayed can have fewer marks than the one that went away with its cache,
//! and only all of their marks together are enough.
use super::super::checksums::read_direct;
use super::super::{Result, require, unavailable};
use super::rebuild;
use std::collections::BTreeSet;

const BLOCK: u64 = 4096;

/// md's marks as one disk holds them.
#[derive(Debug, PartialEq)]
pub(super) struct Marks {
    /// The count at the last change of the array that this disk took part in.
    pub events: u64,
    /// Saves that a disk missed after this count are marked.
    since: u64,
    pub sectors: u64,
    pub chunk: u32,
    pub parts: BTreeSet<u64>,
    /// md was still rebuilding the parts that it had marked for this disk.
    pub filling: bool,
}

fn number(from: &[u8]) -> u64 {
    from.iter().rev().fold(0, |n, b| n << 8 | u64::from(*b))
}

impl Marks {
    /// From the open volume of a disk in an array that is not running.
    pub fn read(device: &str) -> Result<Self> {
        let head = read_direct(device, BLOCK, BLOCK as usize)?;
        let at = BLOCK + number(&head[96..100]) * 512;
        let first = read_direct(device, at, BLOCK as usize)?;
        let len = Self::len(&first)?;
        let map = read_direct(device, at, len)?;
        require(
            first[40..48] == map[40..48] && first[52..56] == map[52..56],
            "the marks changed size",
        )?;
        Self::parse(&head, &map)
    }

    fn len(map: &[u8]) -> Result<usize> {
        let (size, chunk) = (number(&map[40..48]), number(&map[52..56]) / 512);
        require(chunk > 0 && size.div_ceil(chunk) < 1 << 24, "invalid marks")?;
        Ok(256 + size.div_ceil(chunk).div_ceil(8) as usize)
    }

    fn parse(head: &[u8], map: &[u8]) -> Result<Self> {
        let events = number(&head[200..208]);
        require(
            head[..4] == 0xa92b_4efc_u32.to_le_bytes()
                && head[8] & 1 == 1
                // While md fills all of a disk, the marks say nothing about it.
                && matches!(head[8] & 0x82, 0 | 0x82)
                && map[..4] == *b"bitm"
                && number(&map[4..8]) == 4
                && map[8..24] == head[16..32]
                && number(&map[48..52]) == 0
                // The two are written one after the other.
                && number(&map[24..32]).abs_diff(events) <= 1,
            "no valid marks on this disk",
        )?;
        // The size in the md member header is in sectors, like bitmap sync_size.
        let sectors = number(&head[80..88]);
        let chunk = number(&map[52..56]) as u32;
        require(
            sectors != 0
                && number(&map[40..48]) == sectors
                && chunk.is_power_of_two()
                && chunk >= 512
                && Self::len(map)? == map.len(),
            "the marks do not cover the member",
        )?;
        let bits = &map[256..];
        let marked = |n: &u64| bits[*n as usize / 8] >> (n % 8) & 1 == 1;
        Ok(Self {
            events,
            since: number(&map[32..40]),
            sectors,
            chunk,
            parts: (0..bits.len() as u64 * 8).filter(marked).collect(),
            filling: head[8] & 2 != 0,
        })
    }

    /// Whether these name all that was saved without a disk of this count.
    pub fn cover(&self, events: u64) -> bool {
        self.since <= events && events <= self.events
    }
}

/// Has md rebuild these parts of the disk that is added next. The array is
/// running with only the `others`, and nobody uses it.
pub(super) fn mark(
    md: &str,
    others: &[String],
    parts: &BTreeSet<u64>,
    sectors: u64,
    chunk: u32,
) -> Result<()> {
    if parts.is_empty() {
        return Ok(());
    }
    let write = |key: &str, value: &str| {
        let path = rebuild::sysfs(md, key)?;
        std::fs::write(path, value).map_err(unavailable)
    };
    write("sync_action", "frozen")?;
    let list: Vec<_> = parts.iter().map(u64::to_string).collect();
    let marked = (list.chunks(200)).try_for_each(|c| write("bitmap_set_bits", &c.join(" ")));
    // md now takes the array for one that was cut off, and would refuse to start
    // it with a disk missing. Its disks don't say so yet.
    let clean = write("resync_start", "none");
    write("sync_action", "idle")?;
    marked.and(clean)?;
    // They have to be there also after a power cut from here on.
    for device in others {
        let saved = Marks::read(device)?;
        let kept =
            saved.sectors == sectors && saved.chunk == chunk && saved.parts.is_superset(parts);
        require(kept, "the marks were not saved")?;
    }
    Ok(())
}

#[test]
fn a_disk_tells_which_parts_it_can_have_lost() {
    let mut head = vec![0; BLOCK as usize];
    head[..4].copy_from_slice(&0xa92b_4efc_u32.to_le_bytes());
    head[8] = 1;
    head[16..32].fill(7);
    head[200] = 90;
    let mut map = vec![0; 256 + 2];
    map[..4].copy_from_slice(b"bitm");
    map[4] = 4;
    map[8..24].fill(7);
    map[24] = 90;
    map[32] = 80;
    // Ten parts of 64 MiB, and the last one is not full.
    map[40..48].copy_from_slice(&(9 * 131_072 + 8_u64).to_le_bytes());
    map[52..56].copy_from_slice(&(64_u32 << 20).to_le_bytes());
    (map[256], map[257]) = (0b1000_0001, 0b10);

    head[80..88].copy_from_slice(&map[40..48]);
    let mut short = map.clone();
    short[40..48].copy_from_slice(&(8 * 131_072_u64).to_le_bytes());
    assert!(Marks::parse(&head, &short[..257]).is_err());
    let marks = Marks::parse(&head, &map).unwrap();
    assert_eq!(marks.parts, BTreeSet::from([0, 7, 9]));
    assert!(marks.cover(80) && marks.cover(90));
    assert!(!marks.cover(79) && !marks.cover(91));

    for (features, filling) in [(0x83, Some(true)), (3, None), (0, None)] {
        let mut head = head.clone();
        head[8] = features;
        assert_eq!(Marks::parse(&head, &map).ok().map(|m| m.filling), filling);
    }
    // Of another array, out of date, or far from the array's own count.
    for (at, other) in [(8, 1), (48, 2), (24, 80)] {
        let mut map = map.clone();
        map[at] = other;
        assert!(Marks::parse(&head, &map).is_err());
    }
}
