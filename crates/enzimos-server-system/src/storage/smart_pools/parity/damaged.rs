//! Finds the files that damaged blocks belong to. Reading alone isn't enough:
//! it goes through the kernel's cache, and names nothing that it reads back
//! without an error.
use super::super::linux::command;
use super::*;
use std::collections::BTreeSet;
use std::io::Read;
use std::os::unix::process::ExitStatusExt;
use std::process::{Command, ExitStatus, Stdio};

/// A subvolume, and an inode in it.
pub(super) type File = (u64, u64);

pub(super) enum Damage {
    Files(BTreeSet<File>, BTreeSet<u64>),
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
/// scrub it. `copies` is how many Btrfs keeps itself.
pub(super) fn find(dir: &str, scrub: Option<&str>, copies: u64) -> Result<Damage> {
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
    if !check(dev, &[])?.0 {
        return Ok(Damage::Untied("its file system is damaged".into()));
    }
    let (_, list) = check(dev, &["--check-data-csum"])?;
    let bad = bad_blocks(&list);
    if scrub.is_some_and(|scrub| !all_in_files(scrub, bad.len() as u64, copies)) {
        return Ok(Damage::Untied(
            "some of the damage isn't in the content of files".into(),
        ));
    }
    if bad.len() as u64 > MAX_BLOCKS {
        return Ok(Damage::Untied("too much of it is damaged".into()));
    }
    let mut files = BTreeSet::new();
    for &block in &bad {
        files.extend(users(dir, block)?);
    }
    Ok(Damage::Files(files, bad))
}

/// Whether these blocks are all that a scrub could not read. With copies, it
/// also counts what it repaired.
fn all_in_files(scrub: &str, blocks: u64, copies: u64) -> bool {
    if copies > 1 {
        super::super::linux::uncorrectable(scrub) <= blocks.saturating_mul(copies)
    } else {
        checksum_errors(scrub) == Some(blocks)
    }
}

#[test]
fn damage_outside_of_files_is_noticed_next_to_repaired_blocks() {
    let scrub = "Error summary: csum=7\n  Corrected: 3\n  Uncorrectable: 4\n";
    assert!(all_in_files(scrub, 2, 2));
    assert!(!all_in_files(scrub, 1, 2));
    assert!(!all_in_files(scrub, 4, 1));
    assert!(!all_in_files("Error summary: csum=7\n", 9, 2));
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

// Default `btrfs check` can OOM on large trees and report phantom damage; fall back to lowmem mode only then.
fn check(dev: &str, extra: &[&str]) -> Result<(bool, String)> {
    let memory = super::super::ledger::host_memory_mib() << 20;
    // The cache of both modes alone grows to a quarter of the server's memory.
    for (mode, memory) in [("original", memory / 4), ("lowmem", memory / 2)] {
        let (status, peak, text) = check_as(dev, mode, memory, extra)?;
        let done = text
            .lines()
            .any(|l| l.starts_with("found ") && l.contains(" bytes used, "));
        if done && status.success() {
            return Ok((true, text));
        }
        if peak < memory / 4 * 3 && status.signal() != Some(libc::SIGKILL) {
            require(
                done,
                "the check of its file system did not finish. The file system may be too damaged for it",
            )?;
            return Ok((false, text));
        }
    }
    Err(unavailable(
        "the check of its file system needs more memory than this server can spare now. Check again when less is running on it",
    ))
}

/// Returns how it ended, the most memory it used, and what it printed.
#[allow(unsafe_code, reason = "wait4 fills plain data for a child of its own")]
fn check_as(
    dev: &str,
    mode: &str,
    memory: u64,
    extra: &[&str],
) -> Result<(ExitStatus, u64, String)> {
    // The device has its own cache, which misses what the file system wrote.
    command("blockdev", &["--flushbufs", dev])?;
    let (mut output, end) = std::io::pipe().map_err(unavailable)?;
    // The command keeps the pipe open until it is dropped.
    let child = Command::new("prlimit")
        .arg(format!("--data={memory}"))
        .args(["btrfs", "check", "--readonly", "--force"])
        .arg(format!("--mode={mode}"))
        .args(extra)
        .arg(dev)
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stdout(end.try_clone().map_err(unavailable)?)
        .stderr(end)
        .spawn()
        .map_err(unavailable)?;
    let mut text = Vec::new();
    let read = output.read_to_end(&mut text);
    let mut status = 0;
    // SAFETY: both pointers are to live values of the types that wait4 fills,
    // and nothing else waits for this child.
    let used = unsafe {
        let mut used: libc::rusage = std::mem::zeroed();
        while libc::wait4(child.id() as libc::pid_t, &mut status, 0, &mut used) < 0 {
            let e = std::io::Error::last_os_error();
            if e.kind() != std::io::ErrorKind::Interrupted {
                return Err(unavailable(e));
            }
        }
        used
    };
    read.map_err(unavailable)?;
    Ok((
        ExitStatus::from_raw(status),
        used.ru_maxrss as u64 * 1024,
        String::from_utf8_lossy(&text).into_owned(),
    ))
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

pub(super) fn users(dir: &str, block: u64) -> Result<Vec<File>> {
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
