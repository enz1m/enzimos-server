//! Disks that disconnected one after the other while files were being saved.
//! Only the owner has the headers of the last ones brought together, and a copy
//! of them is kept until that worked.
use super::super::journal::Journal;
use super::super::linux::command;
use super::super::records::digest;
use super::super::{Result, invalid, require, unavailable};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::File;
use std::os::unix::fs::{DirBuilderExt, FileExt, FileTypeExt};
use std::path::{Path, PathBuf};

const BLOCK: usize = 4096;
/// Why a disk is not taken back yet.
pub(in super::super) const APART: &str = "the owner has to bring the disks back together";
/// A header, its list of rows and its bad blocks are far smaller.
const MOST: usize = 1 << 20;

#[derive(Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    seen: String,
    agreed: bool,
    /// The headers as they were, by mapping. Set while they are being changed.
    before: Option<BTreeMap<String, Before>>,
}

/// What `mdadm --dump` saved of a disk, without the empty blocks.
#[derive(PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Before {
    size: u64,
    blocks: BTreeMap<u64, String>,
}

fn path(pool: &str, home: &str) -> String {
    format!("pools/{pool}/parity-together-{home}")
}

fn record(j: &Journal, pool: &str, home: &str) -> Result<Record> {
    let key = path(pool, home);
    if j.exists(&key)? {
        j.single(&key)
    } else {
        Ok(Record::default())
    }
}

/// Bind the reviewed plan to this array and the exact headers on its disks.
pub(in super::super) fn offer(j: &Journal, pool: &str, home: &str) -> Result<String> {
    let r = record(j, pool, home)?;
    require(
        !r.seen.is_empty() && r.before.is_none(),
        "the disks need another check",
    )?;
    Ok(r.seen)
}

/// Lets the headers that were found be changed, if this set needs that.
pub(in super::super) fn agree(j: &Journal, pool: &str, home: &str, seen: &str) -> Result<()> {
    let mut r = record(j, pool, home)?;
    require(
        r.seen == seen && !seen.is_empty() && r.before.is_none(),
        "reviewed disks changed",
    )?;
    r.agreed = true;
    j.replace(&path(pool, home), &r)
}

/// Whether the owner agreed to exactly these headers. Offers it otherwise.
pub(super) fn agreed(j: &Journal, pool: &str, home: &str, headers: &[String]) -> Result<bool> {
    let seen = digest(headers.join("\n").as_bytes());
    let r = record(j, pool, home)?;
    if r.seen != seen {
        let found = Record {
            seen,
            ..Record::default()
        };
        j.replace(&path(pool, home), &found)?;
        return Ok(false);
    }
    Ok(r.agreed)
}

/// Forgets what was offered or done.
pub(in super::super) fn forget(j: &Journal, pool: &str, home: &str) -> Result<()> {
    if record(j, pool, home)? != Record::default() {
        j.replace(&path(pool, home), &Record::default())?;
    }
    Ok(())
}

/// Runs `write`, which changes the headers of these mappings. They are as
/// before if it fails.
pub(super) fn with_way_back(
    j: &Journal,
    pool: &str,
    home: &str,
    names: &[String],
    write: impl FnOnce() -> Result<()>,
) -> Result<()> {
    let mut r = record(j, pool, home)?;
    let saved = names.iter().map(|n| Ok((n.clone(), save(n)?)));
    r.before = Some(saved.collect::<Result<_>>()?);
    j.replace(&path(pool, home), &r)?;
    if let Err(e) = write() {
        undo(j, pool, home, names)?;
        return Err(e);
    }
    forget(j, pool, home)
}

/// Puts the headers back that a change left halfway. The mappings are open.
/// Once all of them changed, the disks are together, and old ones would take
/// them apart from what was saved since.
pub(super) fn undo(j: &Journal, pool: &str, home: &str, opened: &[String]) -> Result<()> {
    let Some(before) = record(j, pool, home)?.before else {
        return Ok(());
    };
    if !before.keys().any(|name| opened.contains(name)) {
        return Ok(());
    }
    let mut changed = Vec::new();
    for (name, old) in &before {
        if save(name)? != *old {
            changed.push((name, old));
        }
    }
    if changed.len() < before.len() {
        for (name, old) in changed {
            put_back(name, old)?;
        }
        tracing::warn!(pool, home, "the headers of the disks are as before");
    }
    forget(j, pool, home)
}

/// A place in memory, as the copies have the length of the whole disk.
struct Room(PathBuf);

impl Room {
    fn new() -> Result<Self> {
        let nonce = super::super::nonce()?;
        let dir = PathBuf::from(format!("/run/enzimos-parity-{nonce}"));
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&dir)
            .map_err(unavailable)?;
        Ok(Self(dir))
    }
    fn arg(&self, option: &str) -> String {
        format!("--{option}={}", self.0.display())
    }
}

impl Drop for Room {
    fn drop(&mut self) {
        for entry in std::fs::read_dir(&self.0).into_iter().flatten().flatten() {
            let _ = std::fs::remove_file(entry.path());
        }
        let _ = std::fs::remove_dir(&self.0);
    }
}

fn device(name: &str) -> Result<String> {
    let dev = format!("/dev/mapper/{name}");
    let kind = std::fs::metadata(&dev).map_err(unavailable)?.file_type();
    require(kind.is_block_device(), "a part of the folder is not open")?;
    Ok(dev)
}

fn save(name: &str) -> Result<Before> {
    let room = Room::new()?;
    command("mdadm", &[&room.arg("dump"), &device(name)?])?;
    let old = pack(&room.0.join(name))?;
    require(!old.blocks.is_empty(), "the header of a disk was not saved")?;
    Ok(old)
}

fn put_back(name: &str, old: &Before) -> Result<()> {
    let room = Room::new()?;
    unpack(&room.0.join(name), old)?;
    command("mdadm", &[&room.arg("restore"), &device(name)?])?;
    let now = save(name)?;
    require(now == *old, "the header of a disk was not put back")
}

fn pack(file: &Path) -> Result<Before> {
    let f = File::open(file).map_err(unavailable)?;
    let size = f.metadata().map_err(unavailable)?.len();
    let mut blocks = BTreeMap::new();
    let mut at = 0;
    while let Some(start) = next_data(&f, at)? {
        at = start / BLOCK as u64 * BLOCK as u64;
        let mut block = vec![0; BLOCK.min((size - at) as usize)];
        f.read_exact_at(&mut block, at).map_err(unavailable)?;
        if block.iter().any(|b| *b != 0) {
            blocks.insert(at, data_encoding::BASE64.encode(&block));
            require(blocks.len() * BLOCK <= MOST, "oversized header")?;
        }
        at += BLOCK as u64;
    }
    Ok(Before { size, blocks })
}

fn next_data(f: &File, from: u64) -> Result<Option<u64>> {
    use rustix::fs::{SeekFrom, seek};
    match seek(f, SeekFrom::Data(from)) {
        Ok(at) => Ok(Some(at)),
        Err(rustix::io::Errno::NXIO) => Ok(None),
        Err(e) => Err(unavailable(e)),
    }
}

fn unpack(file: &Path, old: &Before) -> Result<()> {
    let f = File::create_new(file).map_err(unavailable)?;
    f.set_len(old.size).map_err(unavailable)?;
    for (at, block) in &old.blocks {
        let block = data_encoding::BASE64
            .decode(block.as_bytes())
            .map_err(invalid)?;
        f.write_all_at(&block, *at).map_err(unavailable)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_saved_header_comes_back_as_it_was() {
        let dir = tempfile::tempdir().unwrap();
        let (one, two) = (dir.path().join("one"), dir.path().join("two"));
        let f = File::create_new(&one).unwrap();
        f.set_len(8 << 40).unwrap();
        f.write_all_at(b"header", 4096).unwrap();
        f.write_all_at(b"rows", 70_000).unwrap();
        let old = pack(&one).unwrap();
        assert_eq!(
            old.blocks.keys().copied().collect::<Vec<_>>(),
            [4096, 69_632]
        );
        unpack(&two, &old).unwrap();
        let again = pack(&two).unwrap();
        assert!(again == old);
    }
}
