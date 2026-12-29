//! Reads what a power cut can have left different on the two sides of a
//! mirror, or without right checksums, while the volumes are closed. The
//! kernel would take whatever a marked area holds as right, and md would copy
//! it to the other side.
use super::super::writers::cohort::stopping;
use super::super::{Result, invalid, require, unavailable};
use super::{Block, FEW, Header, PATIENCE, read_blocks, wrong};
use crate::operation::Refusal;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::os::unix::fs::{FileExt, OpenOptionsExt};
use std::time::{Duration, Instant};

const BLOCK: usize = 4096;
/// The blocks whose checksums are in one block, and their sectors.
const WINDOW: usize = BLOCK / 4;
const WINDOW_SECTORS: u64 = WINDOW as u64 * 8;

const fn table() -> [[u32; 256]; 8] {
    let mut t = [[0; 256]; 8];
    let mut i = 0;
    while i < 256 {
        let (mut c, mut bit) = (i as u32, 0);
        while bit < 8 {
            c = (c >> 1) ^ (0x82f6_3b78 & (c & 1).wrapping_neg());
            bit += 1;
        }
        t[0][i] = c;
        i += 1;
    }
    let mut n = 1;
    while n < 8 {
        let mut i = 0;
        while i < 256 {
            t[n][i] = (t[n - 1][i] >> 8) ^ t[0][(t[n - 1][i] & 255) as usize];
            i += 1;
        }
        n += 1;
    }
    t
}

fn add(crc: u32, bytes: &[u8]) -> u32 {
    static T: [[u32; 256]; 8] = table();
    let (eights, rest) = bytes.as_chunks::<8>();
    let crc = eights.iter().fold(crc, |crc, eight| {
        let v = u64::from_le_bytes(*eight) ^ u64::from(crc);
        (0..8).fold(0, |c, i| c ^ T[7 - i][(v >> (8 * i) & 255) as usize])
    });
    rest.iter().fold(crc, |crc, b| {
        (crc >> 8) ^ T[0][((crc ^ u32::from(*b)) & 255) as usize]
    })
}

pub(in super::super) fn crc32c(bytes: &[u8]) -> u32 {
    !add(!0, bytes)
}

/// Memory that the disks can be read to directly.
struct Buffer(Vec<u8>, usize);

impl Buffer {
    fn new(len: usize) -> Self {
        let room = vec![0; len + BLOCK];
        let at = room.as_ptr().align_offset(BLOCK);
        Self(room, at)
    }

    fn get(&self) -> &[u8] {
        &self.0[self.1..self.0.len() - BLOCK + self.1]
    }

    fn get_mut(&mut self) -> &mut [u8] {
        let end = self.0.len() - BLOCK + self.1;
        &mut self.0[self.1..end]
    }

    fn block(&self, i: usize) -> &[u8] {
        &self.get()[i * BLOCK..][..BLOCK]
    }
}

/// Reads what a device holds, past what the system remembers of it.
pub(in super::super) fn read_direct(device: &str, at: u64, len: usize) -> Result<Vec<u8>> {
    let file = super::direct(device, false).map_err(unavailable)?;
    let mut room = Buffer::new(len.next_multiple_of(BLOCK));
    file.read_exact_at(room.get_mut(), at)
        .map_err(unavailable)?;
    Ok(room.get()[..len].to_vec())
}

/// What the checksums of a mirror can't say about its blocks. The server keeps
/// it, because a disk can't: any contents can be somebody's file.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(in super::super) struct Notes {
    /// Parts of the array, `DOUBTFUL` sectors each, with a block for which no
    /// side was right. They are read once the files are there.
    pub doubtful: BTreeSet<u64>,
    /// By side and first sector in its volume.
    wrong: BTreeMap<String, BTreeMap<u64, Wrong>>,
    /// The side that was left out because its disk answers too slowly.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slow: Option<String>,
    /// The side whose own disks failed while it was made again on them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failed: Option<String>,
}

pub(in super::super) const DOUBTFUL: u64 = 2048;

/// Blocks in a row that aren't right even if their checksums are. It ends when
/// one of them is written again.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Wrong {
    blocks: u64,
    /// Of the checksums that go with what they hold.
    sum: u32,
    /// Holds nothing. Otherwise it is what was there when nothing else was.
    gone: bool,
}

fn sum_of(sums: &[u32]) -> u32 {
    !(sums.iter()).fold(!0, |crc, sum| add(crc, &sum.to_le_bytes()))
}

impl Notes {
    pub fn is_empty(&self) -> bool {
        self.doubtful.is_empty()
            && self.wrong.is_empty()
            && self.slow.is_none()
            && self.failed.is_none()
    }

    /// Windows with blocks that the other side may have right.
    fn unsettled(&self) -> impl Iterator<Item = u64> {
        (self.wrong.values().flatten())
            .filter(|(_, w)| !w.gone)
            .map(|(sector, _)| sector / WINDOW_SECTORS)
    }

    pub fn compare_again(&self) -> bool {
        self.unsettled().next().is_some()
    }

    fn of(&self, side: &str, window: u64) -> impl Iterator<Item = (usize, &Wrong)> {
        let start = window * WINDOW_SECTORS;
        (self.wrong.get(side).into_iter())
            .flat_map(move |w| w.range(start..start + WINDOW_SECTORS))
            .map(move |(sector, w)| (((sector - start) / 8) as usize, w))
    }

    fn set(&mut self, side: &str, window: u64, with: BTreeMap<u64, Wrong>) {
        let all = self.wrong.entry(side.into()).or_default();
        all.retain(|sector, _| sector / WINDOW_SECTORS != window);
        all.extend(with);
        if all.is_empty() {
            self.wrong.remove(side);
        }
    }
}

struct Side<'a> {
    name: &'a str,
    file: File,
    header: Header,
    bad: usize,
    data: Buffer,
    checksums: Buffer,
    lost: BTreeSet<usize>,
    /// Lost ones that are known to hold nothing.
    gone: BTreeSet<usize>,
    /// What the checksum of each block has to be, and whether it was that.
    sums: Vec<u32>,
    right: Vec<bool>,
    /// How long reading took, and how long it may take.
    spent: Duration,
    limit: Option<Duration>,
}

impl<'a> Side<'a> {
    fn open(name: &'a str, path: &str, limit: Option<Duration>) -> Result<Self> {
        Ok(Self {
            name,
            // Fails while the kernel uses the volume.
            file: File::options()
                .read(true)
                .write(true)
                .custom_flags(libc::O_CLOEXEC | libc::O_DIRECT | libc::O_EXCL)
                .open(path)
                .map_err(unavailable)?,
            header: Header::read(path)?.ok_or_else(|| invalid("no checksums"))?,
            bad: 0,
            data: Buffer::new(WINDOW * BLOCK),
            checksums: Buffer::new(BLOCK),
            lost: BTreeSet::new(),
            gone: BTreeSet::new(),
            sums: Vec::new(),
            right: Vec::new(),
            spent: Duration::ZERO,
            limit,
        })
    }

    /// The kernel's marks, one bit for each area, and how many there are.
    fn marks(&self) -> Result<Option<(Buffer, u64)>> {
        let Some(area) = self.header.marked() else {
            return Ok(None);
        };
        require(
            area.is_multiple_of(WINDOW_SECTORS),
            "unknown size of the marks",
        )?;
        let areas = self.header.provided.div_ceil(area);
        let mut map = Buffer::new((areas as usize).div_ceil(8 * BLOCK) * BLOCK);
        (self.file.read_exact_at(map.get_mut(), BLOCK as u64)).map_err(unavailable)?;
        Ok(Some((map, areas)))
    }

    /// The windows that were marked when the power failed.
    fn windows(&self) -> Result<BTreeSet<u64>> {
        let Some((map, areas)) = self.marks()? else {
            return Ok(BTreeSet::new());
        };
        let marked = |n: &u64| map.get()[*n as usize / 8] >> (n % 8) & 1 == 1;
        let last = self.header.provided.div_ceil(WINDOW_SECTORS);
        let each = self.header.area_sectors / WINDOW_SECTORS;
        Ok((0..areas)
            .filter(marked)
            .flat_map(|n| n * each..((n + 1) * each).min(last))
            .collect())
    }

    /// Where the array starts in this volume, as its superblock says.
    fn offset(&self) -> Result<u64> {
        let mut head = Block([0; BLOCK]);
        let at = (self.header.part(0)?.1 + 1) * BLOCK as u64;
        (self.file.read_exact_at(&mut head.0, at)).map_err(unavailable)?;
        require(
            head.0[..4] == 0xa92b_4efc_u32.to_le_bytes(),
            "no array in this volume",
        )?;
        let offset = head.0[128..136].iter().rev();
        Ok(offset.fold(0, |n, b| n << 8 | u64::from(*b)))
    }

    /// Where the checksums and the data of a window are, and its blocks.
    fn place(&self, window: u64) -> Result<(u64, u64, usize)> {
        let sector = window * WINDOW_SECTORS;
        let (checksums, data, _) = self.header.part(sector)?;
        let within = sector % self.header.interleave_sectors;
        let count = self.header.provided.saturating_sub(sector);
        let count = count.min(WINDOW_SECTORS) / 8;
        Ok((
            checksums + within / WINDOW_SECTORS,
            data + within / 8,
            count as usize,
        ))
    }

    fn sum(&self, window: u64, i: usize, block: &[u8]) -> u32 {
        let sector = window * WINDOW_SECTORS + i as u64 * 8;
        let salted = self.header.salt.iter().fold(!0, |crc, salt| add(crc, salt));
        !add(add(salted, &sector.to_le_bytes()), block)
    }

    fn read(&mut self, window: u64, notes: &Notes) -> Result<()> {
        let (checksums, data, count) = self.place(window)?;
        self.lost.clear();
        self.gone.clear();
        self.sums.clear();
        self.right.clear();
        if count == 0 {
            return Ok(());
        }
        let known = read_blocks(&self.file, checksums, self.checksums.get_mut(), false)?.is_empty();
        for (n, part) in self.data.get_mut()[..count * BLOCK]
            .chunks_mut(1 << 20)
            .enumerate()
        {
            let since = Instant::now();
            let first = n * (1 << 20) / BLOCK;
            let bad = read_blocks(&self.file, data + first as u64, part, self.bad > FEW)?;
            self.bad += bad.len();
            self.lost.extend(bad.iter().map(|b| (b - data) as usize));
            self.spent += since.elapsed();
            if let Some(limit) = &mut self.limit {
                // 4 MB/s are slower than any disk that works.
                *limit += Duration::from_millis(250);
                if self.spent >= *limit {
                    return Err(Refusal(SLOW, "the disk answers too slowly".into()));
                }
            }
        }
        self.sums = (0..count)
            .map(|i| self.sum(window, i, self.data.block(i)))
            .collect();
        self.right = (self.sums.iter().enumerate())
            .map(|(i, sum)| {
                let is = &self.checksums.get()[i * 4..][..4];
                known && !self.lost.contains(&i) && is == sum.to_le_bytes()
            })
            .collect();
        for (first, wrong) in notes.of(self.name, window) {
            let blocks = first..first + wrong.blocks as usize;
            let same = (self.sums.get(blocks.clone())).is_some_and(|s| sum_of(s) == wrong.sum);
            if same && !blocks.clone().any(|i| self.lost.contains(&i)) {
                self.right[blocks.clone()].fill(false);
                if wrong.gone {
                    self.gone.extend(blocks);
                }
            }
        }
        self.lost.extend(&self.gone);
        for i in &self.lost {
            self.sums[*i] = !self.sums[*i];
        }
        if !known {
            // Written again below.
            self.checksums.get_mut().fill(0);
        }
        Ok(())
    }

    fn write(&self, window: u64, i: usize) -> Result<()> {
        let at = (self.place(window)?.1 + i as u64) * BLOCK as u64;
        (self.file.write_all_at(self.data.block(i), at)).map_err(write_error)
    }

    /// Takes over a block from the other side. It still has to be written.
    fn take(&mut self, window: u64, i: usize, from: &Side) {
        self.data.get_mut()[i * BLOCK..][..BLOCK].copy_from_slice(from.data.block(i));
        self.lost.remove(&i);
        self.gone.remove(&i);
        self.sums[i] = self.sum(window, i, self.data.block(i));
    }

    /// Leaves a block that no disk has any more with a wrong checksum, so that
    /// nobody ever reads something else in its place. It still has to be
    /// written.
    fn give_up(&mut self, window: u64, i: usize) -> Result<()> {
        self.data.get_mut()[i * BLOCK..][..BLOCK].copy_from_slice(&wrong()?);
        self.sums[i] = !self.sum(window, i, self.data.block(i));
        Ok(())
    }

    fn wrong(&self, window: u64, unsure: &[usize]) -> BTreeMap<u64, Wrong> {
        let mut all = BTreeMap::new();
        let mut note = |blocks: &[usize], gone: bool| {
            let sums: Vec<u32> = (blocks.iter())
                .map(|i| if gone { !self.sums[*i] } else { self.sums[*i] })
                .collect();
            let wrong = Wrong {
                blocks: blocks.len() as u64,
                sum: sum_of(&sums),
                gone,
            };
            all.insert(window * WINDOW_SECTORS + blocks[0] as u64 * 8, wrong);
        };
        let lost: Vec<usize> = self.lost.iter().copied().collect();
        for (blocks, gone) in [(unsure, false), (&lost, true)] {
            for run in blocks.chunk_by(|a, b| a + 1 == *b) {
                note(run, gone);
            }
        }
        all
    }

    fn write_checksums(&mut self, window: u64) -> Result<()> {
        let mut now = self.checksums.get().to_vec();
        for (sum, to) in self.sums.iter().zip(now.as_chunks_mut::<4>().0) {
            *to = sum.to_le_bytes();
        }
        if now != self.checksums.get() {
            self.checksums.get_mut().copy_from_slice(&now);
            let at = self.place(window)?.0 * BLOCK as u64;
            (self.file.write_all_at(self.checksums.get(), at)).map_err(write_error)?;
        }
        Ok(())
    }

    /// Everything has its right checksum. The volume still counts as marked:
    /// parts of its old journal are behind the marks, and only the kernel can
    /// make a new one.
    fn clear_marks(&self) -> Result<()> {
        let Some((mut map, areas)) = self.marks()? else {
            return Ok(());
        };
        for n in 0..areas {
            map.get_mut()[n as usize / 8] &= !(1 << (n % 8));
        }
        (self.file.write_all_at(map.get(), BLOCK as u64)).map_err(write_error)?;
        self.file.sync_all().map_err(write_error)
    }
}

const WRITE_ERROR: &str = "smart-mirror-write-error";

fn write_error(e: std::io::Error) -> Refusal {
    if e.raw_os_error() == Some(libc::EIO) {
        Refusal(WRITE_ERROR, e.to_string())
    } else {
        unavailable(e)
    }
}

#[derive(PartialEq)]
pub(in super::super) struct FailedSide {
    pub index: usize,
    pub write_error: bool,
}

const SLOW: &str = "smart-disk-slow";

enum Stopped {
    /// This side can't be read or written.
    Side(usize, Refusal),
    Other(Refusal),
}

impl From<Refusal> for Stopped {
    fn from(e: Refusal) -> Self {
        Self::Other(e)
    }
}

/// Makes the marked areas of one closed volume, or of both sides of a mirror,
/// complete again. Where the sides differ, the block with the right checksum
/// goes to both, and the first side's if both are right. `save` keeps the
/// notes before anything changes that they are about. Returns the side that
/// can't be used, if there is one. A slow disk is one if `limited`, and then
/// it is in the notes too.
pub(in super::super) fn read_marked(
    volumes: &[(&str, &str)],
    notes: &mut Notes,
    save: &mut dyn FnMut(&Notes) -> Result<()>,
    limited: bool,
) -> Result<Option<FailedSide>> {
    notes.slow = None;
    match compare(volumes, notes, save, limited.then_some(PATIENCE)) {
        Ok(()) => Ok(None),
        Err(Stopped::Side(i, e)) => {
            tracing::warn!(volume = volumes[i].1, %e, "a side of the mirror can't be used");
            if e.0 == SLOW {
                notes.slow = Some(volumes[i].0.into());
            }
            Ok(Some(FailedSide {
                index: i,
                write_error: e.0 == WRITE_ERROR,
            }))
        }
        Err(Stopped::Other(e)) => Err(e),
    }
}

fn compare(
    volumes: &[(&str, &str)],
    notes: &mut Notes,
    save: &mut dyn FnMut(&Notes) -> Result<()>,
    limit: Option<Duration>,
) -> std::result::Result<(), Stopped> {
    let at = |i: usize| move |e: Refusal| Stopped::Side(i, e);
    let since = Instant::now();
    let mut sides = Vec::new();
    let mut offsets = BTreeSet::new();
    let mut windows = BTreeSet::new();
    // A busy volume or a failed header read says nothing about which copy
    // to use. Only attribute failures to a side once the comparison starts.
    for (name, path) in volumes {
        let side = Side::open(name, path, limit)?;
        windows.extend(side.windows()?);
        offsets.insert(side.offset()?);
        sides.push(side);
    }
    if sides.len() == 2 {
        windows.extend(notes.unsettled());
    }
    let [offset] = offsets.into_iter().collect::<Vec<_>>()[..] else {
        return Err(invalid("the sides are laid out differently").into());
    };
    let (mut copied, mut doubts, mut settled) = ([0; 2], 0, Vec::new());
    for window in &windows {
        require(!stopping(), "the server is stopping")?;
        let known = &*notes;
        std::thread::scope(|s| {
            let reads: Vec<_> = (sides.iter_mut())
                .map(|side| s.spawn(move || side.read(*window, known)))
                .collect();
            (reads.into_iter().enumerate()).try_for_each(|(i, r)| {
                (r.join().unwrap_or_else(|_| Err(unavailable("not read")))).map_err(at(i))
            })
        })?;
        let sector = |i: usize| window * WINDOW_SECTORS + i as u64 * 8;
        for (n, side) in sides.iter().enumerate() {
            if side.lost.iter().any(|i| sector(*i) < offset) {
                let e = invalid("what the array keeps for itself is unreadable");
                return Err(Stopped::Side(n, e));
            }
        }
        let mut next = notes.clone();
        let mut doubt = Vec::new();
        let mut write = vec![Vec::new(); sides.len()];
        match &mut sides[..] {
            [a, b] => {
                let shared = a.sums.len().min(b.sums.len());
                for i in (0..shared).filter(|i| sector(*i) >= offset) {
                    let (sure, other) = (a.right[i], b.right[i]);
                    if !sure && !other && !(a.gone.contains(&i) && b.gone.contains(&i)) {
                        let lost = a.lost.contains(&i) || b.lost.contains(&i);
                        if lost || a.data.block(i) != b.data.block(i) {
                            doubt.push(i);
                        }
                    }
                    let lost = [a.lost.contains(&i), b.lost.contains(&i)];
                    if lost == [false; 2] && a.data.block(i) == b.data.block(i) {
                        continue;
                    }
                    if sure || !other && !lost[0] {
                        b.take(*window, i, a);
                        write[1].push(i);
                        copied[0] += 1;
                    } else if !lost[1] {
                        a.take(*window, i, b);
                        write[0].push(i);
                        copied[1] += 1;
                    } else {
                        for (side, write) in [&mut *a, &mut *b].into_iter().zip(&mut write) {
                            if !side.gone.contains(&i) {
                                side.give_up(*window, i)?;
                                write.push(i);
                            }
                        }
                    }
                }
                for side in [a, b] {
                    let now = side.wrong(*window, &[]);
                    let old = notes.of(side.name, *window);
                    let mut all: BTreeMap<_, _> =
                        old.map(|(i, w)| (sector(i), w.clone())).collect();
                    // The old ones count until the blocks are written.
                    if !all.is_empty() || !now.is_empty() {
                        settled.push((side.name, *window, now.clone()));
                    }
                    all.extend(now);
                    next.set(side.name, *window, all);
                }
            }
            [only] => {
                doubt = (0..only.sums.len())
                    .filter(|i| sector(*i) >= offset && !only.right[*i])
                    .filter(|i| !only.gone.contains(i))
                    .collect();
                for i in only
                    .lost
                    .difference(&only.gone)
                    .copied()
                    .collect::<Vec<_>>()
                {
                    only.give_up(*window, i)?;
                    write[0].push(i);
                }
                let unsure: Vec<usize> = (doubt.iter().copied())
                    .filter(|i| !only.lost.contains(i))
                    .collect();
                next.set(only.name, *window, only.wrong(*window, &unsure));
            }
            _ => return Err(invalid("a mirror has two sides").into()),
        }
        doubts += doubt.len();
        (next.doubtful).extend(doubt.iter().map(|i| (sector(*i) - offset) / DOUBTFUL));
        if next != *notes {
            save(&next)?;
            *notes = next;
        }
        for (n, (side, write)) in sides.iter_mut().zip(write).enumerate() {
            (write.into_iter())
                .try_for_each(|i| side.write(*window, i))
                .and_then(|()| side.write_checksums(*window))
                .map_err(at(n))?;
        }
    }
    for (i, side) in sides.iter().enumerate() {
        (side.file.sync_all().map_err(write_error)).map_err(at(i))?;
    }
    for (i, side) in sides.iter().enumerate() {
        side.clear_marks().map_err(at(i))?;
    }
    let mut next = notes.clone();
    for (side, window, wrong) in settled {
        next.set(side, window, wrong);
    }
    if next != *notes {
        save(&next)?;
        *notes = next;
    }
    if !windows.is_empty() {
        tracing::info!(
            ?volumes,
            megabytes = windows.len() * 4,
            from_first = copied[0],
            from_second = copied[1],
            doubts,
            seconds = since.elapsed().as_secs(),
            "marked areas read after a power cut"
        );
    }
    Ok(())
}

#[cfg(test)]
#[test]
fn the_right_block_goes_to_both_sides_of_a_mirror() {
    assert_eq!(crc32c(b"123456789"), 0xe306_9283);
    // (block, content on each side, whether its checksum is right)
    let blocks = [
        (3, [30, 30], [false, false]),
        (4, [41, 40], [false, true]),
        (5, [51, 50], [true, true]),
        (6, [60, 61], [true, false]),
        (7, [71, 70], [false, false]),
        (8, [super::WRONG; 2], [true, true]),
    ];
    // Another time the second side is only there later.
    for first_alone in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let paths = ["ssd", "hdd"].map(|name| dir.path().join(name).display().to_string());
        let volumes = [("ssd", &*paths[0]), ("hdd", &*paths[1])];
        for (n, (name, path)) in volumes.into_iter().enumerate() {
            let file = File::create(path).unwrap();
            file.set_len(2200 * BLOCK as u64).unwrap();
            let mut head = [0; 64];
            head[..8].copy_from_slice(b"integrt\0");
            (head[9], head[10], head[12]) = (13, 4, 1);
            (head[17], head[24], head[28], head[29]) = (0x40, 22, 3, 10);
            head[48..].fill(n as u8 + 1);
            file.write_all_at(&head, 0).unwrap();
            file.write_all_at(&[5], BLOCK as u64).unwrap();
            let mut side = Side::open(name, path, None).unwrap();
            for window in [0, 1] {
                let array = &mut side.data.get_mut()[BLOCK..];
                array[..4].copy_from_slice(&0xa92b_4efc_u32.to_le_bytes());
                array[128] = 16;
                for (i, content, _) in blocks {
                    side.data.get_mut()[i * BLOCK..][..BLOCK].fill(content[n]);
                }
                side.sums = (0..WINDOW)
                    .map(|i| side.sum(window, i, side.data.block(i)))
                    .collect();
                for (i, _, right) in blocks {
                    side.sums[i] ^= u32::from(!right[n]);
                }
                for i in 0..WINDOW {
                    side.write(window, i).unwrap();
                }
                side.write_checksums(window).unwrap();
            }
        }
        let mut notes = Notes::default();
        let mut read = |volumes| {
            let read = read_marked(volumes, &mut notes, &mut |_| Ok(()), true);
            assert!(read.unwrap().is_none());
        };
        if first_alone {
            read(&volumes[..1]);
        }
        read(&volumes);
        assert_eq!(notes.doubtful, [0].into());
        assert!(notes.wrong.is_empty());
        for (n, (name, path)) in volumes.into_iter().enumerate() {
            let mut side = Side::open(name, path, None).unwrap();
            let (marks, areas) = side.marks().unwrap().unwrap();
            assert_eq!((marks.get()[0], areas), (4, 2));
            side.read(0, &notes).unwrap();
            assert!(side.right.iter().all(|right| *right));
            for (i, to) in [
                (3, 30),
                (4, 40),
                (5, 51),
                (6, 60),
                (7, 71),
                (8, super::WRONG),
            ] {
                assert_eq!(side.data.block(i), [to; BLOCK]);
            }
            // Nothing was marked here.
            side.read(1, &notes).unwrap();
            for (i, content, right) in blocks {
                assert_eq!(side.data.block(i), [content[n]; BLOCK]);
                assert_eq!(side.right[i], right[n]);
            }
        }
    }
}
