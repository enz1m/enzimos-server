//! Whether the disks of an array kept what was saved.
//!
//! md goes on when a disk does not answer a flush, so a save can look finished
//! although part of it is lost. Only the kernel log tells.
use super::super::{Result, invalid, require, unavailable};
use super::{ParitySet, span};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{File, OpenOptions};
use std::io::{ErrorKind, Read, Seek, SeekFrom};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::sync::{Mutex, PoisonError};

struct Log {
    lines: Option<File>,
    /// Devices that did not answer a flush.
    failed: BTreeSet<String>,
    errors: BTreeMap<String, Errors>,
}

static LOG: Mutex<Log> = Mutex::new(Log {
    lines: None,
    failed: BTreeSet::new(),
    errors: BTreeMap::new(),
});

// A reused dm number must never inherit evidence from the previous mapping.
struct Errors {
    sequence: u64,
    count: u64,
    highest: u64,
}

impl Errors {
    fn covers(&self, sequence: u64, total: u64, offset: u64) -> bool {
        self.sequence == sequence && self.count == total && self.highest < offset
    }
}

fn checksum(errors: &mut BTreeMap<String, Errors>, line: &str) -> Option<()> {
    // Only kernel facility messages, never a userspace copy or the duplicate audit record.
    let (_, text) = line.strip_prefix("3,")?.split_once(';')?;
    let (dev, at) = text
        .strip_prefix("device-mapper: integrity: ")?
        .split_once(": Checksum failed at sector 0x")?;
    let sector = u64::from_str_radix(at.trim_end(), 16).ok()?;
    let e = errors.get_mut(dev)?;
    e.count += 1;
    e.highest = e.highest.max(sector);
    Some(())
}

pub(super) fn metadata_sequence(md: &Path, dm: &str, total: u64) -> Result<Option<u64>> {
    let sequence = super::Repaired::sequence(dm)?;
    let path = std::fs::canonicalize(format!("/dev/mapper/{dm}")).map_err(unavailable)?;
    let dev = path
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| invalid("invalid dm device"))?;
    let offset = super::md_field(md, &format!("dev-{dev}/offset"))?
        .parse()
        .map_err(invalid)?;
    let mut log = LOG.lock().unwrap_or_else(PoisonError::into_inner);
    log.catch_up()?;
    Ok(log
        .errors
        .get(dev)
        .filter(|e| e.covers(sequence, total, offset))
        .map(|e| e.sequence))
}

fn failed_flush(line: &str) -> Option<&str> {
    let (_, text) = line.split_once(';')?;
    let (dev, _) = text.strip_prefix("md: ")?.split_once(" flush io error")?;
    Some(dev)
}

impl Log {
    /// Reads what the kernel reported since the last call. False if some of it
    /// is lost.
    fn catch_up(&mut self) -> Result<bool> {
        let mut whole = true;
        if self.lines.is_none() {
            let mut log = OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_NONBLOCK)
                .open("/dev/kmsg")
                .map_err(unavailable)?;
            log.seek(SeekFrom::End(0)).map_err(unavailable)?;
            self.lines = Some(log);
            whole = false;
        }
        let Some(log) = &mut self.lines else {
            return Ok(false);
        };
        let mut buf = [0; 8192];
        loop {
            match log.read(&mut buf) {
                Ok(n) => {
                    let line = String::from_utf8_lossy(&buf[..n]);
                    checksum(&mut self.errors, &line);
                    self.failed.extend(failed_flush(&line).map(str::to_owned));
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => return Ok(whole),
                Err(e) if e.raw_os_error() == Some(libc::EPIPE) => {
                    self.errors.clear();
                    whole = false;
                }
                Err(e) => return Err(unavailable(e)),
            }
        }
    }
}

fn members(md: &Path) -> Result<Vec<String>> {
    let slaves = std::fs::read_dir(md.join("slaves")).map_err(unavailable)?;
    slaves
        .map(|d| {
            let name = d.map_err(unavailable)?.file_name();
            name.into_string()
                .map_err(|_| invalid("unexpected disk name"))
        })
        .collect()
}

/// Whether every disk of an array answered all flushes since it was opened.
pub(super) fn flushed(md: &Path) -> Result<()> {
    let members = members(md)?;
    let mut log = LOG.lock().unwrap_or_else(PoisonError::into_inner);
    if !log.catch_up()? {
        // A disk behind dm-integrity goes on failing once it did.
        for dev in &members {
            let disk = File::open(Path::new("/dev").join(dev)).map_err(unavailable)?;
            disk.sync_all().map_err(unavailable)?;
        }
    }
    require(
        !members.iter().any(|dev| log.failed.contains(dev)),
        "a disk did not write its last data",
    )
}

/// Starts anew for a set that was opened. Names of closed devices are used
/// again.
pub(super) fn opened(pool: &str, set: &ParitySet) -> Result<()> {
    let known = super::REPAIRED.lock().map_err(unavailable)?.0.clone();
    let mut log = LOG.lock().unwrap_or_else(PoisonError::into_inner);
    log.catch_up()?;
    for md in span::all_tier_md_paths(pool, set) {
        let real = std::fs::canonicalize(md).map_err(unavailable)?;
        let name = real
            .file_name()
            .ok_or_else(|| invalid("invalid md device"))?;
        for dev in members(&Path::new("/sys/block").join(name))? {
            let disk = File::open(Path::new("/dev").join(&dev)).map_err(unavailable)?;
            disk.sync_all().map_err(unavailable)?;
            log.failed.remove(&dev);
            let name = super::md_field(&Path::new("/sys/block").join(&dev), "dm/name")?;
            let sequence = super::Repaired::sequence(&name)?;
            let count = known
                .get(&name)
                .filter(|e| e.0 == sequence)
                .map_or(0, |e| e.1);
            log.errors.insert(
                dev,
                Errors {
                    sequence,
                    count,
                    highest: 0,
                },
            );
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn only_a_complete_count_before_this_members_data_is_bookkeeping() {
        use super::{BTreeMap, Errors, checksum};
        let mut errors = BTreeMap::from([(
            "dm-2".into(),
            Errors {
                sequence: 7,
                count: 3,
                highest: 0,
            },
        )]);
        let line = "3,4,5,-;device-mapper: integrity: dm-2: Checksum failed at sector 0x10\n";
        checksum(&mut errors, line);
        checksum(&mut errors, &line.replace("dm-2:", "dm-20:"));
        assert!(errors["dm-2"].covers(7, 4, 2048));
        assert!(!errors["dm-2"].covers(8, 4, 2048));
        assert!(!errors["dm-2"].covers(7, 5, 2048));
        checksum(&mut errors, &line.replace("0x10", "0x800"));
        checksum(&mut errors, line);
        assert!(!errors["dm-2"].covers(7, 6, 2048));
        assert!(errors["dm-2"].covers(7, 6, 4096));
    }

    #[test]
    fn a_failed_flush_is_recognised() {
        assert_eq!(
            super::failed_flush("3,1,2,-;md: dm-20 flush io error -5\n"),
            Some("dm-20")
        );
        assert_eq!(super::failed_flush("6,1,2,-;md: md126 stopped.\n"), None);
    }
}
