//! Homes that Linux stopped writing to after a file system error. The kernel
//! forgets the error with the next mount, so the home is remembered here until
//! a check of its file system is clean.
use super::journal::Journal;
use super::{Layout, Result, invalid, require, unavailable, writers};
use std::collections::BTreeSet;

fn path(pool: &str) -> String {
    format!("pools/{pool}/damaged-homes")
}

pub(super) fn recorded(j: &Journal, pool: &str) -> Result<BTreeSet<String>> {
    let path = path(pool);
    if j.exists(&path)? {
        j.single(&path)
    } else {
        Ok(BTreeSet::new())
    }
}

pub(super) fn clear(j: &Journal, pool: &str, area: &str) -> Result<()> {
    let mut homes = recorded(j, pool)?;
    if homes.remove(area) {
        j.replace(&path(pool), &homes)?;
    }
    Ok(())
}

/// A read-only remount changes the mount and its file system. After an error
/// only the file system is read-only.
fn stopped_in(mountinfo: &str, root: &str) -> bool {
    let has = |options: Option<&str>, key| options.is_some_and(|o| o.split(',').any(|v| v == key));
    mountinfo
        .lines()
        .filter_map(|line| line.split_once(" - "))
        .filter(|(mount, _)| mount.split(' ').nth(4) == Some(root))
        .any(|(mount, fs)| has(mount.split(' ').nth(5), "rw") && has(fs.split(' ').nth(2), "ro"))
}

pub(super) fn stopped(root: &str) -> Result<bool> {
    let mounts = std::fs::read_to_string("/proc/self/mountinfo").map_err(unavailable)?;
    Ok(stopped_in(&mounts, root))
}

fn add(j: &Journal, pool: &str, found: BTreeSet<String>) -> Result<()> {
    let mut homes = recorded(j, pool)?;
    if found.is_subset(&homes) {
        return Ok(());
    }
    tracing::error!(
        pool,
        ?found,
        "file system error, saving stopped until a check is clean"
    );
    for area in &found {
        writers::cohort::fence_home(pool, area);
    }
    homes.extend(found);
    j.replace(&path(pool), &homes)
}

pub(super) fn record(j: &Journal, pool: &str, layout: &Layout) -> Result<()> {
    let mounts = std::fs::read_to_string("/proc/self/mountinfo").map_err(unavailable)?;
    let mut found = BTreeSet::new();
    for area in layout.homes() {
        if stopped_in(&mounts, &writers::home_mount_path(pool, layout, area)?) {
            found.insert(area.to_owned());
        }
    }
    add(j, pool, found)
}

/// Fails if this home may not be closed as clean.
pub(super) fn refuse(j: &Journal, pool: &str, root: &str, area: &str) -> Result<()> {
    if stopped(root)? {
        add(j, pool, BTreeSet::from([area.to_owned()]))?;
        return Err(invalid("file system error while saving"));
    }
    require(
        !recorded(j, pool)?.contains(area),
        "file system not checked yet",
    )
}

#[test]
fn only_a_file_system_error_counts_as_stopped() {
    let line = |mount, fs| {
        format!("36 25 0:32 / /pool/a {mount},nodev - btrfs /dev/dm-3 {fs},space_cache=v2\n")
    };
    assert!(stopped_in(&line("rw", "ro"), "/pool/a"));
    assert!(!stopped_in(&line("rw", "ro"), "/pool/b"));
    assert!(!stopped_in(&line("ro", "ro"), "/pool/a"));
    assert!(!stopped_in(&line("rw", "rw"), "/pool/a"));
}
