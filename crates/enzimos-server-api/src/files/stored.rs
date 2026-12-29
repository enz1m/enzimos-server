//! Writes a ZIP straight into a stream, with its files stored as they are. A file that can't be
//! read to its end is missing from the list that closes the ZIP, and programs go by that list.

use std::io::{self, Read, Write};

use jiff::{Timestamp, tz::TimeZone};

const BLOCK: u64 = 128 * 1024;
const MAX16: u64 = u16::MAX as u64;
const MAX32: u64 = u32::MAX as u64;
/// Sizes follow the file, and names are UTF-8.
const FLAGS: u16 = 0x0808;

struct Entry {
    name: String,
    modified: i64,
    crc: u32,
    size: u64,
    at: u64,
}

impl Entry {
    fn large(&self) -> bool {
        self.size >= MAX32
    }

    /// What both headers of an entry share, up to its checksum.
    fn start(&self, zone: &TimeZone) -> Vec<u8> {
        let version: u16 = if self.large() { 45 } else { 20 };
        let mut head = Vec::new();
        for part in [version, FLAGS, 0] {
            head.extend(part.to_le_bytes());
        }
        head.extend(dos_date(self.modified, zone).to_le_bytes());
        head
    }

    /// The exact time. The other date of an entry has no time zone.
    fn stamp(&self) -> Vec<u8> {
        let Ok(modified) = i32::try_from(self.modified) else {
            return Vec::new();
        };
        let mut field = vec![0x55, 0x54, 5, 0, 1];
        field.extend(modified.to_le_bytes());
        field
    }
}

/// Programs show this date as it is, so it is in the server's time zone.
fn dos_date(modified: i64, zone: &TimeZone) -> u32 {
    let Ok(stamp) = Timestamp::from_second(modified) else {
        return 0x0021_0000;
    };
    let at = zone.to_datetime(stamp);
    let Ok(years @ 0..=127) = u32::try_from(i32::from(at.year()) - 1980) else {
        return 0x0021_0000;
    };
    let parts = [
        at.month(),
        at.day(),
        at.hour(),
        at.minute(),
        at.second() / 2,
    ];
    let [month, day, hour, minute, second] = parts.map(|n| u32::from(n.unsigned_abs()));
    years << 25 | month << 21 | day << 16 | hour << 11 | minute << 5 | second
}

fn sizes(field: &mut Vec<u8>, large: &[u64]) {
    if !large.is_empty() {
        field.extend(1u16.to_le_bytes());
        field.extend((large.len() as u16 * 8).to_le_bytes());
        large.iter().for_each(|n| field.extend(n.to_le_bytes()));
    }
}

pub(super) struct Stored<W> {
    out: W,
    at: u64,
    entries: Vec<Entry>,
    zone: TimeZone,
}

impl<W: Write> Stored<W> {
    pub(super) fn new(out: W, zone: TimeZone) -> Self {
        Self {
            out,
            at: 0,
            entries: Vec::new(),
            zone,
        }
    }

    pub(super) fn folder(&mut self, name: &str, modified: i64) -> io::Result<()> {
        let name = format!("{name}/");
        self.file(name, modified, 0, io::empty()).map(drop)
    }

    /// False when the file couldn't be read whole and is left out.
    pub(super) fn file(
        &mut self,
        name: String,
        modified: i64,
        size: u64,
        mut from: impl Read,
    ) -> io::Result<bool> {
        let mut entry = Entry {
            name,
            modified,
            crc: 0,
            size,
            at: self.at,
        };
        let mut crc = crc32fast::Hasher::new();
        let mut block = vec![0; size.min(BLOCK) as usize];
        let mut left = size;
        loop {
            let want = left.min(BLOCK) as usize;
            let got = match from.read(&mut block[..want]) {
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Ok(got) if got > 0 || left == 0 => got,
                _ => return Ok(false),
            };
            // A file that can't be read at all leaves no trace.
            if left == size {
                self.begin(&entry)?;
            }
            crc.update(&block[..got]);
            self.put(&block[..got])?;
            left -= got as u64;
            if left == 0 {
                break;
            }
        }
        entry.crc = crc.finalize();
        let mut end = b"PK\x07\x08".to_vec();
        end.extend(entry.crc.to_le_bytes());
        for _ in 0..2 {
            if entry.large() {
                end.extend(size.to_le_bytes());
            } else {
                end.extend((size as u32).to_le_bytes());
            }
        }
        self.put(&end)?;
        self.entries.push(entry);
        Ok(true)
    }

    fn begin(&mut self, entry: &Entry) -> io::Result<()> {
        let mut head = b"PK\x03\x04".to_vec();
        head.extend(entry.start(&self.zone));
        head.extend([0; 4]);
        let mut extra = entry.stamp();
        if entry.large() {
            head.extend([0xff; 8]);
            sizes(&mut extra, &[0, 0]);
        } else {
            head.extend([0; 8]);
        }
        head.extend((entry.name.len() as u16).to_le_bytes());
        head.extend((extra.len() as u16).to_le_bytes());
        head.extend(entry.name.as_bytes());
        head.extend(extra);
        self.put(&head)
    }

    pub(super) fn finish(mut self) -> io::Result<()> {
        let start = self.at;
        let entries = std::mem::take(&mut self.entries);
        for entry in &entries {
            let mut head = b"PK\x01\x02".to_vec();
            // Made on Unix, so the permissions below count.
            head.extend([45, 3]);
            head.extend(entry.start(&self.zone));
            head.extend(entry.crc.to_le_bytes());
            let size = entry.size.min(MAX32) as u32;
            head.extend(size.to_le_bytes());
            head.extend(size.to_le_bytes());
            let mut large = Vec::new();
            if entry.large() {
                large.extend([entry.size; 2]);
            }
            if entry.at >= MAX32 {
                large.push(entry.at);
            }
            let mut extra = entry.stamp();
            sizes(&mut extra, &large);
            head.extend((entry.name.len() as u16).to_le_bytes());
            head.extend((extra.len() as u16).to_le_bytes());
            head.extend([0; 6]);
            let mode: u32 = if entry.name.ends_with('/') {
                0o40755 << 16 | 0x10
            } else {
                0o100644 << 16
            };
            head.extend(mode.to_le_bytes());
            head.extend((entry.at.min(MAX32) as u32).to_le_bytes());
            head.extend(entry.name.as_bytes());
            head.extend(extra);
            self.put(&head)?;
        }
        let (count, end) = (entries.len() as u64, self.at);
        let length = end - start;
        let mut tail = Vec::new();
        if count >= MAX16 || length >= MAX32 || start >= MAX32 {
            tail.extend(b"PK\x06\x06");
            tail.extend(44u64.to_le_bytes());
            tail.extend([45, 3, 45, 0]);
            tail.extend([0; 8]);
            for n in [count, count, length, start] {
                tail.extend(n.to_le_bytes());
            }
            tail.extend(b"PK\x06\x07");
            tail.extend([0; 4]);
            tail.extend(end.to_le_bytes());
            tail.extend(1u32.to_le_bytes());
        }
        tail.extend(b"PK\x05\x06");
        tail.extend([0; 4]);
        for _ in 0..2 {
            tail.extend((count.min(MAX16) as u16).to_le_bytes());
        }
        for n in [length, start] {
            tail.extend((n.min(MAX32) as u32).to_le_bytes());
        }
        tail.extend([0; 2]);
        self.put(&tail)?;
        self.out.flush()
    }

    fn put(&mut self, data: &[u8]) -> io::Result<()> {
        self.at += data.len() as u64;
        self.out.write_all(data)
    }
}

#[test]
fn a_zip_holds_more_files_than_its_old_format_can_count() {
    let mut data = Vec::new();
    let mut zip = Stored::new(&mut data, TimeZone::UTC);
    for n in 0..70_000 {
        zip.file(format!("{n}"), 1_700_000_000, 1, &b"x"[..])
            .unwrap();
    }
    zip.finish().unwrap();
    let mut zip = zip::ZipArchive::new(io::Cursor::new(data)).unwrap();
    assert_eq!(zip.len(), 70_000);
    let file = zip.by_name("69999").unwrap();
    assert_eq!(
        file.last_modified().unwrap().to_string(),
        "2023-11-14 22:13:20"
    );
}
