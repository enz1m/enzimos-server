//! Reads a file whose blocks lie across several disks. If a read covers more
//! than one stripe, Btrfs can lose the error of one of them. It then returns
//! success with zeros or other data, and does not always count the error.
use linux_raw_sys::ioctl::{
    FIEMAP_EXTENT_LAST, FIEMAP_EXTENT_MERGED, FIEMAP_EXTENT_SHARED, FIEMAP_EXTENT_UNWRITTEN,
    FIEMAP_FLAG_SYNC, FS_IOC_FIEMAP,
};
use rustix::fs::{Advice, fadvise};
use std::fs::File;
use std::num::NonZeroU64;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{FileExt, MetadataExt};

const STRIPE: u64 = 64 << 10;
const BLOCK: u64 = 4 << 10;

/// `struct fiemap` with room for some extents.
#[repr(C)]
struct Map {
    start: u64,
    length: u64,
    flags: u32,
    mapped: u32,
    count: u32,
    reserved: u32,
    extents: [Extent; 64],
}

/// `struct fiemap_extent`.
#[repr(C)]
struct Extent {
    logical: u64,
    physical: u64,
    length: u64,
    reserved: [u64; 2],
    flags: u32,
    reserved2: [u32; 3],
}

pub(in super::super) struct Stripes<'a> {
    file: &'a File,
    /// Start and end in the file, and the address if it is known. Nothing is
    /// stored between them.
    extents: Vec<(u64, u64, Option<u64>)>,
    changed: Option<(i64, i64)>,
}

impl<'a> Stripes<'a> {
    pub(in super::super) fn new(file: &'a File) -> Self {
        let _ = fadvise(file, 0, None, Advice::DontNeed);
        let _ = fadvise(file, 0, None, Advice::Random);
        Self {
            file,
            extents: vec![],
            changed: None,
        }
    }

    /// Reads from the disks, and at most to the end of the stripe.
    pub(in super::super) fn read_at(&mut self, buf: &mut [u8], at: u64) -> std::io::Result<usize> {
        let len = self.left(at).min(buf.len() as u64);
        let _ = fadvise(self.file, at, NonZeroU64::new(len), Advice::DontNeed);
        self.file.read_at(&mut buf[..len as usize], at)
    }

    fn left(&mut self, at: u64) -> u64 {
        let meta = self.file.metadata().ok();
        let changed = meta.map(|m| (m.ctime(), m.ctime_nsec()));
        if self.changed != changed || self.extents.last().is_none_or(|e| e.1 <= at) {
            self.changed = changed;
            self.extents = extents(self.file, at);
        }
        left(&self.extents, at)
    }
}

/// How much can be read from here within one stripe. A block never crosses one.
fn left(extents: &[(u64, u64, Option<u64>)], at: u64) -> u64 {
    let next = extents.partition_point(|e| e.1 <= at);
    match extents.get(next) {
        Some((start, ..)) if *start > at => start - at,
        Some((start, end, Some(address))) => {
            let address = address + (at - start);
            (end - at).min(STRIPE - address % STRIPE)
        }
        _ => BLOCK - at % BLOCK,
    }
}

#[allow(unsafe_code, reason = "FIEMAP uses a fixed-size in/out buffer")]
fn extents(file: &File, at: u64) -> Vec<(u64, u64, Option<u64>)> {
    // SAFETY: These are kernel UAPI structures of integers, for which zero is
    // valid.
    let mut map: Map = unsafe { std::mem::zeroed() };
    map.start = at;
    map.length = u64::MAX - at;
    map.flags = FIEMAP_FLAG_SYNC;
    map.count = map.extents.len() as u32;
    // SAFETY: The file stays open and the kernel writes at most the announced
    // number of extents after the header.
    let rc = unsafe { libc::ioctl(file.as_raw_fd(), FS_IOC_FIEMAP as _, &mut map) };
    if rc != 0 {
        return vec![(at, at + BLOCK, None)];
    }
    let plain = FIEMAP_EXTENT_LAST | FIEMAP_EXTENT_MERGED | FIEMAP_EXTENT_SHARED;
    let found = map.extents.iter().take(map.mapped as usize);
    let stored = found.filter(|e| e.flags & FIEMAP_EXTENT_UNWRITTEN == 0);
    let mut extents: Vec<_> = stored
        .map(|e| {
            let address = (e.flags & !plain == 0).then_some(e.physical);
            (e.logical, e.logical + e.length, address)
        })
        .collect();
    if extents.is_empty() {
        let next = map.extents.iter().take(map.mapped as usize).next_back();
        let next = match next {
            Some(e) if e.flags & FIEMAP_EXTENT_LAST == 0 => e.logical + e.length,
            _ => u64::MAX,
        };
        extents.push((next, next, None));
    }
    extents
}

#[test]
fn no_read_crosses_a_stripe() {
    const K: u64 = 1024;
    let known = [
        (0, 100, Some(60 * K)),
        (128, 192, Some(K * K)),
        (192, 256, None),
    ];
    let known = known.map(|(start, end, address)| (start * K, end * K, address));
    let reads = [(0, 4), (4, 64), (68, 32), (100, 28), (128, 64), (192, 4)];
    for (at, len) in reads {
        assert_eq!(left(&known, at * K), len * K);
    }
}
