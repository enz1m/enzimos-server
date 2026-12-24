//! Whether the disks of an array kept what was saved.
//!
//! md goes on when a disk does not answer a flush, so a save can look finished
//! although part of it is lost. Only the kernel log tells.
use super::super::{Result, invalid, require, unavailable};
use super::{ParitySet, span};
use std::collections::BTreeSet;
use std::fs::{File, OpenOptions};
use std::io::{ErrorKind, Read, Seek, SeekFrom};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::sync::{Mutex, PoisonError};

struct Log {
    lines: Option<File>,
    /// Devices that did not answer a flush.
    failed: BTreeSet<String>,
}

static LOG: Mutex<Log> = Mutex::new(Log {
    lines: None,
    failed: BTreeSet::new(),
});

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
                    self.failed.extend(failed_flush(&line).map(str::to_owned));
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => return Ok(whole),
                Err(e) if e.raw_os_error() == Some(libc::EPIPE) => whole = false,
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
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_failed_flush_is_recognised() {
        assert_eq!(
            super::failed_flush("3,1,2,-;md: dm-20 flush io error -5\n"),
            Some("dm-20")
        );
        assert_eq!(super::failed_flush("6,1,2,-;md: md126 stopped.\n"), None);
    }
}
