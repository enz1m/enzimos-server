//! Finds the files that damaged blocks belong to. Reading alone isn't enough:
//! it goes through the kernel's cache, and names nothing that it reads back
//! without an error.
use super::super::linux::command;
use super::*;
use std::collections::BTreeSet;
use std::process::Command;

/// A subvolume, and an inode in it.
pub(super) type File = (u64, u64);

pub(super) enum Damage {
    Files(BTreeSet<File>),
    /// Why it can't be tied to files.
    Untied(String),
}

/// More blocks than this take too long to look up one by one.
const MAX_BLOCKS: u64 = 100_000;

/// Whether the structure of the file system on this mount is right.
pub(super) fn sound(dir: &str) -> Result<bool> {
    let dev = command("findmnt", &["-rn", "-o", "SOURCE", "--mountpoint", dir])?;
    Ok(check(dev.trim(), &[])?.0)
}

/// `scrub` is what a finished scrub of this read-only mount said, if Btrfs can
/// scrub it.
pub(super) fn find(dir: &str, scrub: Option<&str>) -> Result<Damage> {
    let blocks = scrub.map(checksum_errors);
    if blocks == Some(None) {
        return Ok(Damage::Untied(
            "the disks returned errors that can't be tied to files".into(),
        ));
    }
    let blocks = blocks.flatten();
    if blocks > Some(MAX_BLOCKS) {
        return Ok(Damage::Untied("too much of it is damaged".into()));
    }
    require(
        super::super::activation::option(dir, "ro")?,
        "damaged files can only be looked up while nobody saves",
    )?;
    let dev = command("findmnt", &["-rn", "-o", "SOURCE", "--mountpoint", dir])?;
    let dev = dev.trim();
    let (clean, _) = check(dev, &[])?;
    if !clean {
        return Ok(Damage::Untied(
            "its file system is damaged, or checking it needs more memory than this server can spare"
                .into(),
        ));
    }
    let (_, list) = check(dev, &["--check-data-csum"])?;
    let bad = bad_blocks(&list);
    if blocks.is_some_and(|n| n != bad.len() as u64) {
        return Ok(Damage::Untied(
            "some of the damage isn't in the content of files".into(),
        ));
    }
    if bad.len() as u64 > MAX_BLOCKS {
        return Ok(Damage::Untied("too much of it is damaged".into()));
    }
    let mut files = BTreeSet::new();
    for block in bad {
        files.extend(users(dir, block)?);
    }
    Ok(Damage::Files(files))
}

/// The damaged blocks, if a scrub found no other errors.
fn checksum_errors(scrub: &str) -> Option<u64> {
    let mut lines = scrub.lines().filter_map(|l| l.split_once(':'));
    let (_, errors) = lines.find(|(k, _)| k.trim() == "Error summary")?;
    let mut found = None;
    for error in errors.split_whitespace() {
        match error.split_once('=')? {
            ("csum", n) => found = Some(n.parse().ok()?),
            // The next commit rewrites the spare superblocks.
            ("super", _) => {}
            _ => return None,
        }
    }
    found
}

/// Runs `btrfs check` to its end. Returns whether it found nothing wrong, and
/// what it printed. It keeps more in memory the more files there are, and may
/// use a quarter of what the server has. Beyond that it stops or reports
/// damage that isn't there.
fn check(dev: &str, extra: &[&str]) -> Result<(bool, String)> {
    // The device has its own cache, which misses what the file system wrote.
    command("blockdev", &["--flushbufs", dev])?;
    let memory = (super::super::ledger::host_memory_mib() << 20) / 4;
    let out = Command::new("prlimit")
        .arg(format!("--data={memory}"))
        .args(["btrfs", "check", "--readonly", "--force"])
        .args(extra)
        .arg(dev)
        .env("LC_ALL", "C")
        .output()
        .map_err(unavailable)?;
    let text = [out.stdout, out.stderr].concat();
    let text = String::from_utf8_lossy(&text).into_owned();
    require(
        text.lines()
            .any(|l| l.starts_with("found ") && l.contains(" bytes used, ")),
        "the check of its file system did not finish. The server may not have enough free memory for it",
    )?;
    Ok((out.status.success(), text))
}

fn bad_blocks(list: &str) -> BTreeSet<u64> {
    list.lines()
        .filter_map(|line| {
            let mut words = line.split_whitespace();
            (words.next()? == "mirror" && words.nth(1)? == "bytenr").then_some(())?;
            let block = words.next()?.parse().ok()?;
            (words.next()? == "csum").then_some(block)
        })
        .collect()
}

/// The files that use a block. A part of a file that was overwritten can keep
/// its place without being used.
fn users(dir: &str, block: u64) -> Result<Vec<File>> {
    let out = Command::new("btrfs")
        .args(["inspect-internal", "logical-resolve", "-P", "-s", "1048576"])
        .args([&block.to_string(), dir])
        .env("LC_ALL", "C")
        .output()
        .map_err(unavailable)?;
    let text = String::from_utf8_lossy(&out.stdout);
    if !out.status.success() {
        require(
            String::from_utf8_lossy(&out.stderr).contains("No such file or directory"),
            "the damaged files could not be looked up",
        )?;
        return Ok(vec![]);
    }
    text.lines()
        .map(|line| user(line).ok_or_else(|| invalid("the damaged files could not be looked up")))
        .collect()
}

fn user(line: &str) -> Option<File> {
    let words: Vec<&str> = line.split_whitespace().collect();
    let ["inode", inode, "offset", _, "root", root] = words[..] else {
        return None;
    };
    Some((root.parse().ok()?, inode.parse().ok()?))
}

/// The subvolume whose top folder this is.
pub(super) fn subvolume(dir: &Path) -> Result<u64> {
    let dir = dir.to_str().ok_or_else(|| invalid("bad subvolume path"))?;
    command("btrfs", &["inspect-internal", "rootid", dir])?
        .trim()
        .parse()
        .map_err(invalid)
}
