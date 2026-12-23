//! Homes that Linux stopped writing to after a file system error, or whose
//! disks reported errors. The kernel forgets a file system error with the next
//! mount, so the home is remembered here until a check of it is clean.
use super::journal::Journal;
use super::writers::recent::{ErrorCounts, errors_of, settle};
use super::{Layout, Result, invalid, require, unavailable, writers};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Mutex;

static CHECKED: Mutex<BTreeSet<(String, String)>> = Mutex::new(BTreeSet::new());

/// While this lives, a Fast mirror opens with both sides although nobody may
/// save there yet.
pub(super) struct Check(String, String);

impl Check {
    pub(super) fn begin(pool: &str, area: &str) -> Self {
        checked().insert((pool.to_owned(), area.to_owned()));
        Self(pool.to_owned(), area.to_owned())
    }
}

impl Drop for Check {
    fn drop(&mut self) {
        checked().remove(&(self.0.clone(), self.1.clone()));
    }
}

fn checked() -> std::sync::MutexGuard<'static, BTreeSet<(String, String)>> {
    CHECKED.lock().unwrap_or_else(|e| e.into_inner())
}

pub(super) fn under_check(pool: &str, area: &str) -> bool {
    checked().contains(&(pool.to_owned(), area.to_owned()))
}

fn path(pool: &str) -> String {
    format!("pools/{pool}/damaged-homes")
}

fn saved<T: Default + serde::Serialize + serde::de::DeserializeOwned>(
    j: &Journal,
    path: &str,
) -> Result<T> {
    if j.exists(path)? {
        j.single(path)
    } else {
        Ok(T::default())
    }
}

pub(super) fn recorded(j: &Journal, pool: &str) -> Result<BTreeSet<String>> {
    let mut homes: BTreeSet<String> = saved(j, &path(pool))?;
    homes.extend(reported(j, pool)?.into_keys());
    Ok(homes)
}

pub(super) fn file_system_errors(j: &Journal, pool: &str) -> Result<BTreeSet<String>> {
    saved(j, &path(pool))
}

/// Homes whose disks reported errors, with the time of the last check that the
/// server started by itself, or zero.
pub(super) fn reported(j: &Journal, pool: &str) -> Result<BTreeMap<String, i64>> {
    saved(j, &reported_path(pool))
}

fn reported_path(pool: &str) -> String {
    format!("pools/{pool}/disk-errors")
}

/// Whether the server checks this home by itself, so that nobody has to.
pub(super) fn checks_itself(j: &Journal, pool: &str, layout: &Layout, area: &str) -> Result<bool> {
    Ok(reported(j, pool)?.get(area) == Some(&0)
        && (!file_system_errors(j, pool)?.contains(area)
            || by_cache(j, pool, layout)?.contains(area)))
}

/// Without one of its disks nobody but the owner can have it checked.
fn by_cache(j: &Journal, pool: &str, layout: &Layout) -> Result<BTreeSet<String>> {
    let mut homes = cache_faults(j, pool)?;
    homes.retain(|home| !layout.home_stored_on(home, |m| layout.lost(m)));
    Ok(homes)
}

pub(super) fn waits_for_owner(j: &Journal, pool: &str, layout: &Layout) -> Result<bool> {
    let by_cache = by_cache(j, pool, layout)?;
    Ok(!file_system_errors(j, pool)?.is_subset(&by_cache)
        || reported(j, pool)?.values().any(|t| *t > 0))
}

fn cache_faults_path(pool: &str) -> String {
    format!("pools/{pool}/cache-faults")
}

/// Homes that lost a cache which only held copies. Their file systems stopped
/// because of it, not because of a disk that holds their files.
pub(super) fn cache_faults(j: &Journal, pool: &str) -> Result<BTreeSet<String>> {
    saved(j, &cache_faults_path(pool))
}

/// Has the server check a home by itself whose file system stopped because of
/// its cache.
pub(super) fn blame_cache(j: &Journal, pool: &str, area: &str) -> Result<()> {
    if !file_system_errors(j, pool)?.contains(area) {
        return Ok(());
    }
    let mut homes = cache_faults(j, pool)?;
    if homes.insert(area.to_owned()) {
        j.replace(&cache_faults_path(pool), &homes)?;
    }
    let mut homes = reported(j, pool)?;
    homes.insert(area.to_owned(), 0);
    j.replace(&reported_path(pool), &homes)
}

pub(super) fn tried(j: &Journal, pool: &str, area: &str, now: i64) -> Result<()> {
    let mut homes = reported(j, pool)?;
    if let Some(at) = homes.get_mut(area) {
        *at = now;
        j.replace(&reported_path(pool), &homes)?;
    }
    Ok(())
}

pub(super) fn clear(j: &Journal, pool: &str, area: &str) -> Result<()> {
    clear_reports(j, pool, area)?;
    let mut homes: BTreeSet<String> = saved(j, &unproven_path(pool))?;
    if homes.remove(area) {
        j.replace(&unproven_path(pool), &homes)?;
    }
    Ok(())
}

fn unproven(j: &Journal, pool: &str, area: &str) -> Result<bool> {
    Ok(saved::<BTreeSet<String>>(j, &unproven_path(pool))?.contains(area))
}

/// Keeps the files of an unproven home for the owner that its full check,
/// which just passed, can't tell anything about.
pub(super) fn keep_unchecked(
    j: &Journal,
    pool: &str,
    area: &str,
    names: Option<Vec<String>>,
) -> Result<()> {
    if unproven(j, pool, area)? {
        let names = names.ok_or_else(|| unavailable("a disk change came up. Check again"))?;
        super::pool_check::keep_errors(j, pool, BTreeMap::new(), &names)?;
        clear(j, pool, area)?;
    }
    Ok(())
}

pub(super) fn clear_reports(j: &Journal, pool: &str, area: &str) -> Result<()> {
    let mut homes = file_system_errors(j, pool)?;
    if homes.remove(area) {
        j.replace(&path(pool), &homes)?;
    }
    let mut homes = reported(j, pool)?;
    if homes.remove(area).is_some() {
        j.replace(&reported_path(pool), &homes)?;
    }
    let mut homes = cache_faults(j, pool)?;
    if homes.remove(area) {
        j.replace(&cache_faults_path(pool), &homes)?;
    }
    Ok(())
}

fn unproven_path(pool: &str) -> String {
    format!("pools/{pool}/unproven-homes")
}

/// A disk of this home may have missed writes that it never reported. Closes
/// the home until everything in it was read.
pub(super) fn report_unproven(j: &Journal, pool: &str, area: &str) -> Result<()> {
    let mut homes: BTreeSet<String> = saved(j, &unproven_path(pool))?;
    if homes.insert(area.to_owned()) {
        j.replace(&unproven_path(pool), &homes)?;
    }
    report(j, pool, area)?;
    writers::cohort::fence_home(pool, area);
    Ok(())
}

pub(super) fn report(j: &Journal, pool: &str, area: &str) -> Result<()> {
    let mut homes = reported(j, pool)?;
    if homes.contains_key(area) {
        return Ok(());
    }
    tracing::error!(
        pool,
        area,
        "disk errors, saving stopped until a check is clean"
    );
    homes.insert(area.to_owned(), 0);
    j.replace(&reported_path(pool), &homes)
}

pub(super) fn settled(j: &Journal, pool: &str) -> Result<BTreeMap<String, ErrorCounts>> {
    saved(j, &format!("pools/{pool}/settled-errors"))
}

/// Failed reads lose nothing: btrfs answers from the other copy and writes the
/// bad one again. They are kept for the owner while saving goes on.
pub(super) fn note_reads(j: &Journal, pool: &str, layout: &Layout) -> Result<()> {
    for area in &layout.areas {
        let root = super::activation::path(pool, &area.fs_uuid);
        let Ok(counts) = errors_of(&root) else {
            continue;
        };
        let mut known = settled(j, pool)?.remove(&area.fs_uuid).unwrap_or_default();
        let mut seen = BTreeMap::new();
        for (member, device) in &area.devices {
            let reads = counts.get(&device.devid).map_or(0, |n| n[1]);
            let old = known.entry(device.devid).or_default();
            if reads != old[1] {
                let new = reads.checked_sub(old[1]).unwrap_or(reads);
                tracing::warn!(pool, member, new, "a disk failed to read");
                if new > 0 {
                    seen.insert(member.clone(), (0, new));
                }
                old[1] = reads;
            }
        }
        if !seen.is_empty() {
            super::pool_check::keep_errors(j, pool, seen, &[])?;
            accept(j, pool, &area.fs_uuid, known)?;
        }
    }
    Ok(())
}

/// Makes the errors known that earlier checks have settled.
pub(super) fn load(j: &Journal, pool: &str) -> Result<()> {
    for (area, counts) in settled(j, pool)? {
        settle(&area, counts)?;
    }
    Ok(())
}

/// Accepts the errors counted so far, because everything was read correctly
/// after them. The disks keep their counts, so only new errors matter then.
pub(super) fn accept(j: &Journal, pool: &str, area: &str, counts: ErrorCounts) -> Result<()> {
    let mut all = settled(j, pool)?;
    if all.get(area).is_none_or(|old| *old != counts) {
        if counts.values().flatten().any(|n| *n > 0) {
            tracing::warn!(pool, area, ?counts, "error counts of a home settled");
        }
        all.insert(area.to_owned(), counts.clone());
        j.replace(&format!("pools/{pool}/settled-errors"), &all)?;
    }
    settle(area, counts)
}

/// Forgets the accepted errors after the disks were set back to zero.
pub(super) fn forget(j: &Journal, pool: &str, area: &str) -> Result<()> {
    accept(j, pool, area, ErrorCounts::new())
}

pub(super) struct Home<'a> {
    pub(super) pool: &'a str,
    pub(super) area: &'a str,
    pub(super) layout: &'a Layout,
    pub(super) root: &'a str,
}

impl Home<'_> {
    /// Files without checksums, if a write failed that no check has settled, or
    /// may have.
    /// Their copies can differ, and reading them doesn't show it.
    fn unchecked(&self, j: &Journal, counts: &ErrorCounts) -> Result<Vec<String>> {
        let known = settled(j, self.pool)?.remove(self.area).unwrap_or_default();
        let failed = counts.iter().any(|(devid, now)| {
            let old = known.get(devid).unwrap_or(&[0; 5]);
            (now[0], now[2]) != (old[0], old[2])
        });
        if !failed && !unproven(j, self.pool, self.area)? {
            return Ok(vec![]);
        }
        super::parity::rebuild::unchecked_files(self.root, self.layout)
    }

    /// The same for a parity home before its check. Linux forgets which writes
    /// failed when it stops the file system, so all of them are named then.
    pub(super) fn before_check(&self, j: &Journal, counts: &ErrorCounts) -> Result<Vec<String>> {
        if file_system_errors(j, self.pool)?.contains(self.area) {
            return super::parity::rebuild::unchecked_files(self.root, self.layout);
        }
        self.unchecked(j, counts)
    }

    /// The files of an unproven home without checksums.
    pub(super) fn if_unproven(&self, j: &Journal) -> Result<Option<Vec<String>>> {
        unproven(j, self.pool, self.area)?
            .then(|| super::parity::rebuild::unchecked_files(self.root, self.layout))
            .transpose()
    }
}

/// Accepts the errors of a home that was read correctly after them, and keeps
/// those that no earlier check has settled for the owner.
pub(super) fn accept_new(
    j: &Journal,
    home: &Home,
    counts: ErrorCounts,
    member: impl Fn(u64) -> Option<String>,
) -> Result<()> {
    let (pool, area) = (home.pool, home.area);
    let unchecked = home.unchecked(j, &counts)?;
    let earlier = settled(j, pool)?.remove(area).unwrap_or_default();
    let mut seen = BTreeMap::new();
    for (devid, now) in &counts {
        // A new disk starts from zero under the same device ID.
        let old = earlier
            .get(devid)
            .filter(|old| old.iter().zip(now).all(|(old, now)| old <= now))
            .copied()
            .unwrap_or_default();
        let new = |i: usize| now[i] - old[i];
        let (damaged, failed) = (new(3) + new(4), new(0) + new(1) + new(2));
        if damaged + failed == 0 {
            continue;
        }
        if let Some(member) = member(*devid) {
            tracing::warn!(
                pool,
                area,
                member,
                damaged,
                failed,
                "disk errors settled by a clean check"
            );
            seen.insert(member, (damaged, failed));
        } else {
            // Btrfs sees all disks of the home as one, so none can be named.
            let (_, all) = seen.entry(area.to_owned()).or_default();
            *all += damaged + failed;
        }
    }
    // The owner has to hear of it before the errors stop counting.
    super::pool_check::keep_errors(j, pool, seen, &unchecked)?;
    accept(j, pool, area, counts)
}

/// Reads all of a home and repairs what has a good copy. Passes when it then
/// reads everything without an error, and returns the errors counted so far.
fn read_all(home: &Home, paths: &[String]) -> Result<ErrorCounts> {
    use super::linux::{clean_scrub, every_block_has_a_copy, scrub_status};
    let &Home {
        pool,
        area,
        layout,
        root,
    } = home;
    for _ in 0..2 {
        let before = errors_of(root)?;
        let mut clean = true;
        for path in paths {
            let status = scrub_status(path, false)?;
            if !clean_scrub(&status) {
                if !every_block_has_a_copy(&status) {
                    return Err(invalid(unreadable_files(root, layout)));
                }
                clean = false;
            }
        }
        if !clean {
            tracing::warn!(
                pool,
                area,
                "damaged blocks repaired, reading everything again"
            );
            continue;
        }
        require(
            errors_of(root)? == before,
            "a disk reported errors during the check",
        )?;
        return Ok(before);
    }
    Err(invalid("a disk keeps returning damaged data"))
}

/// Only the owner can accept that a write failed next to files without
/// checksums.
pub(super) fn read_clean(
    j: &Journal,
    home: &Home,
    paths: &[String],
    by_owner: bool,
    member: impl Fn(u64) -> Option<String>,
) -> Result<()> {
    let counts = read_all(home, paths)?;
    if !by_owner && let Some(names) = listed(home.unchecked(j, &counts)?) {
        let mut areas = home.layout.areas.iter();
        let one_copy = areas.any(|a| a.fs_uuid == home.area && a.legs.len() == 1);
        let unknown = if one_copy {
            "can't find damage in them"
        } else {
            "can't tell whether both copies are the same"
        };
        return Err(invalid(format!(
            "a disk missed a write, and these files have no checksums, so the check {unknown}: {names}. Look at them, then start a check to save here again"
        )));
    }
    accept_new(j, home, counts, member)
}

/// Reads all of a home after a disk change, which also ends a check that still
/// waits. If a disk that stays may have missed a write, reading can't tell
/// about files without checksums. Their check goes on waiting and names them.
pub(super) fn read_after_change(
    j: &Journal,
    home: &Home,
    paths: &[String],
    member: impl Fn(u64) -> Option<String>,
) -> Result<()> {
    let counts = read_all(home, paths)?;
    if !home.unchecked(j, &counts)?.is_empty() {
        return Ok(());
    }
    accept_new(j, home, counts, member)?;
    clear(j, home.pool, home.area)?;
    super::pool_check::passed(j, home.pool, home.area)
}

fn listed(mut names: Vec<String>) -> Option<String> {
    let more = names.len().saturating_sub(5);
    names.truncate(5);
    match (names.is_empty(), more) {
        (true, _) => None,
        (_, 0) => Some(names.join(", ")),
        _ => Some(format!("{} and {more} more", names.join(", "))),
    }
}

/// Names files that have no good copy left, after a check found damage.
pub(super) fn unreadable_files(root: &str, layout: &Layout) -> String {
    let (names, more) = super::parity::rebuild::unreadable_files(root, layout);
    if names.is_empty() {
        return "the check found damaged data, but could not tell which files it is in".into();
    }
    let more = match more {
        0 => String::new(),
        n => format!(" and {n} more"),
    };
    format!(
        "these files can't be read correctly any more: {}{more}. All others can be opened. \
         Copy those to another folder and restore the damaged ones from a backup",
        names.join(", ")
    )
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
    let mut homes = file_system_errors(j, pool)?;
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

/// Has to run before a read-only remount, which hides the error.
pub(super) fn note_stopped(j: &Journal, pool: &str, root: &str, area: &str) -> Result<bool> {
    let stopped = stopped(root)?;
    if stopped {
        add(j, pool, BTreeSet::from([area.to_owned()]))?;
    }
    Ok(stopped)
}

/// Fails after a file system error that no check has settled.
pub(super) fn refuse_stopped(j: &Journal, pool: &str, root: &str, area: &str) -> Result<()> {
    require(
        !note_stopped(j, pool, root, area)? && !file_system_errors(j, pool)?.contains(area),
        "file system error while saving",
    )
}

/// Fails if this home may not be closed as clean.
pub(super) fn refuse(j: &Journal, pool: &str, root: &str, area: &str) -> Result<()> {
    refuse_stopped(j, pool, root, area)?;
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

#[test]
fn only_a_file_system_error_holds_back_a_new_disk() {
    let (_dir, s, pool, l, _d, _f) = super::tests::setup();
    let (j, area) = (&s.journal, l.areas[0].fs_uuid.as_str());
    report(j, &pool, area).unwrap();
    assert!(refuse(j, &pool, "/none", area).is_err());
    refuse_stopped(j, &pool, "/none", area).unwrap();
    add(j, &pool, BTreeSet::from([area.to_owned()])).unwrap();
    assert!(refuse_stopped(j, &pool, "/none", area).is_err());
}
