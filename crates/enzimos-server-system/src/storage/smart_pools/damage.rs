//! Homes that Linux stopped writing to after a file system error, or whose
//! disks reported errors. The kernel forgets a file system error with the next
//! mount, so the home is remembered here until a check of it is clean.
use super::journal::Journal;
use super::writers::recent::{ErrorCounts, errors_of, new_errors, settle};
use super::{Folder, Layout, Result, invalid, require, unavailable, writers};
use crate::operation::Refusal;
use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::os::unix::fs::OpenOptionsExt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError, RwLock, RwLockReadGuard};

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

/// Mounts of homes that were opened for reading after their file system had
/// stopped. A stopped one stays mounted, but not even its folders can be listed.
static REOPENED: Mutex<BTreeMap<(String, String), u64>> = Mutex::new(BTreeMap::new());

fn all_reopened() -> std::sync::MutexGuard<'static, BTreeMap<(String, String), u64>> {
    REOPENED.lock().unwrap_or_else(PoisonError::into_inner)
}

pub(super) fn note_reopened(pool: &str, area: &str, mount: u64) {
    all_reopened().insert((pool.to_owned(), area.to_owned()), mount);
}

pub(super) fn reopened(pool: &str, area: &str, mount: u64) -> bool {
    all_reopened().get(&(pool.to_owned(), area.to_owned())) == Some(&mount)
}

/// Has to run before this mount becomes writable, because it can stop then.
pub(super) fn forget_reopened(pool: &str, area: &str) {
    all_reopened().remove(&(pool.to_owned(), area.to_owned()));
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

// A report can arrive again with exactly the same value (zero). Track the
// reports being verified under the same lock as changes to the journal.
static CHANGING: Mutex<BTreeSet<(String, String)>> = Mutex::new(BTreeSet::new());

pub(super) struct EarlierReport {
    key: (String, String),
    counts: ErrorCounts,
    unchecked: Vec<String>,
}

impl Drop for EarlierReport {
    fn drop(&mut self) {
        CHANGING
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&self.key);
    }
}

fn plain_report(j: &Journal, pool: &str, area: &str) -> Result<bool> {
    Ok(reported(j, pool)?.get(area) == Some(&0) && only_disk_errors(j, pool, area)?)
}

impl EarlierReport {
    /// Only a disk report already present before the full replacement check
    /// can be covered by it. A stopped file system needs its own checks.
    pub(super) fn begin(
        j: &Journal,
        home: &Home<'_>,
        counts: impl FnOnce() -> Result<ErrorCounts>,
    ) -> Result<Option<Self>> {
        let key = (home.pool.to_owned(), home.area.to_owned());
        {
            let mut active = CHANGING.lock().map_err(unavailable)?;
            if !plain_report(j, home.pool, home.area)? || !active.insert(key.clone()) {
                return Ok(None);
            }
        }
        let mut report = Self {
            key,
            counts: Default::default(),
            unchecked: vec![],
        };
        report.counts = counts()?;
        report.unchecked = home.before_check(j, &report.counts)?;
        Ok(Some(report))
    }

    pub(super) fn finish(self, j: &Journal, clean: bool, now: ErrorCounts) -> Result<()> {
        let (pool, area) = &self.key;
        if !clean
            || now != self.counts
            || !CHANGING.lock().map_err(unavailable)?.contains(&self.key)
        {
            return Ok(());
        }
        super::pool_check::keep_errors(j, pool, BTreeMap::new(), &self.unchecked)?;
        accept(j, pool, area, now)?;
        // Write the evidence first. A crash before removal costs another check.
        j.still()?;
        let active = CHANGING.lock().map_err(unavailable)?;
        if active.contains(&self.key) && plain_report(j, pool, area)? {
            let mut homes = reported(j, pool)?;
            homes.remove(area);
            j.replace(&reported_path(pool), &homes)?;
        }
        Ok(())
    }
}

/// Changes a list on record, so that homes that fail in the same moment don't
/// overwrite each other. `edit` says whether it changed anything.
fn change<T: Default + serde::Serialize + serde::de::DeserializeOwned>(
    j: &Journal,
    path: &str,
    edit: impl Fn(&mut T) -> bool,
) -> Result<()> {
    if !edit(&mut saved(j, path)?) {
        return Ok(());
    }
    // This can wait for others that report here, so it has to come first.
    j.still()?;
    let _one = CHANGING.lock().unwrap_or_else(PoisonError::into_inner);
    let mut list = saved(j, path)?;
    if edit(&mut list) {
        j.replace(path, &list)?;
    }
    Ok(())
}

pub(super) fn recorded(j: &Journal, pool: &str) -> Result<BTreeSet<String>> {
    let mut homes: BTreeSet<String> = saved(j, &path(pool))?;
    homes.extend(reported(j, pool)?.into_keys());
    Ok(homes)
}

pub(super) fn file_system_errors(j: &Journal, pool: &str) -> Result<BTreeSet<String>> {
    saved(j, &path(pool))
}

pub(super) fn reported(j: &Journal, pool: &str) -> Result<BTreeMap<String, i64>> {
    saved(j, &reported_path(pool))
}

fn reported_path(pool: &str) -> String {
    format!("pools/{pool}/disk-errors")
}

/// Whether the server checks this home by itself, so that nobody has to.
pub(super) fn checks_itself(j: &Journal, pool: &str, layout: &Layout, area: &str) -> Result<bool> {
    Ok(reported(j, pool)?.get(area) == Some(&0)
        && !super::ssd_tier::side_behind(pool, layout, area, j)?
        && (!file_system_errors(j, pool)?.contains(area)
            || by_cache(j, pool, layout)?.contains(area)))
}

/// Without one of its disks nobody but the owner can have it checked.
fn by_cache(j: &Journal, pool: &str, layout: &Layout) -> Result<BTreeSet<String>> {
    let mut homes = cache_faults(j, pool)?;
    homes.retain(|home| !layout.home_stored_on(home, |m| layout.lost(m)));
    Ok(homes)
}

#[test]
fn a_home_whose_only_disk_was_given_up_waits_for_no_check() {
    let (_dir, s, pool, mut l, _d, _f) = super::tests::setup();
    let area = l.areas[0].fs_uuid.clone();
    add(&s.journal, &pool, BTreeSet::from([area.clone()])).unwrap();
    let waits = |l: &Layout| waits_for_owner(&s.journal, &pool, l).unwrap();
    l.areas[0].preset = enzimos_server_protocol::SmartPreset::Fast;
    l.areas[0].legs.truncate(1);
    let disk = l.areas[0].legs[0].clone();
    l.local.missing.insert(disk.clone());
    assert!(waits(&l));
    l.local.missing.clear();
    l.local.outdated.insert(area.clone());
    assert!(waits(&l));
    l.local.outdated.clear();
    let at = l.members.iter().position(|m| m.records_guid == disk);
    l.retired.push(l.members.remove(at.unwrap()));
    assert!(!waits(&l));
}

#[test]
fn a_stopped_home_counts_as_reopened_until_it_is_opened_for_saving() {
    let (_dir, s, pool, l, _d, _f) = super::tests::setup();
    let area = &l.areas[0].fs_uuid;
    assert!(!reopened(&pool, area, 7));
    note_reopened(&pool, area, 7);
    assert!(reopened(&pool, area, 7) && !reopened(&pool, area, 8));
    clear(&s.journal, &pool, area).unwrap();
    assert!(!reopened(&pool, area, 7));
}

pub(super) fn waits_for_owner(j: &Journal, pool: &str, layout: &Layout) -> Result<bool> {
    let by_cache = by_cache(j, pool, layout)?;
    let mut errors = file_system_errors(j, pool)?;
    errors.retain(|area| !layout.home_given_up(area));
    let mut reported = reported(j, pool)?;
    reported.retain(|area, _| !layout.home_given_up(area));
    Ok(!errors.is_subset(&by_cache) || reported.values().any(|t| *t > 0))
}

fn cache_faults_path(pool: &str) -> String {
    format!("pools/{pool}/cache-faults")
}

pub(super) fn cache_faults(j: &Journal, pool: &str) -> Result<BTreeSet<String>> {
    saved(j, &cache_faults_path(pool))
}

pub(super) fn blame_cache(j: &Journal, pool: &str, area: &str) -> Result<()> {
    if !file_system_errors(j, pool)?.contains(area) {
        return Ok(());
    }
    change(
        j,
        &cache_faults_path(pool),
        |homes: &mut BTreeSet<String>| homes.insert(area.to_owned()),
    )?;
    change(j, &reported_path(pool), |homes: &mut BTreeMap<_, _>| {
        homes.insert(area.to_owned(), 0) != Some(0)
    })
}

pub(super) fn check_again(j: &Journal, pool: &str, area: &str) -> Result<()> {
    tried(j, pool, area, 0)?;
    blame_cache(j, pool, area)
}

pub(super) fn tried(j: &Journal, pool: &str, area: &str, now: i64) -> Result<()> {
    change(
        j,
        &reported_path(pool),
        |homes: &mut BTreeMap<String, i64>| {
            homes
                .get_mut(area)
                .is_some_and(|at| std::mem::replace(at, now) != now)
        },
    )
}

pub(super) fn clear(j: &Journal, pool: &str, area: &str) -> Result<()> {
    clear_reports(j, pool, area)?;
    change(j, &unproven_path(pool), |homes: &mut BTreeSet<String>| {
        homes.remove(area)
    })
}

fn unproven(j: &Journal, pool: &str, area: &str) -> Result<bool> {
    Ok(saved::<BTreeSet<String>>(j, &unproven_path(pool))?.contains(area))
}

/// Whether nothing but errors of its disks keeps this home closed.
pub(super) fn only_disk_errors(j: &Journal, pool: &str, area: &str) -> Result<bool> {
    Ok(!file_system_errors(j, pool)?.contains(area)
        && !cache_faults(j, pool)?.contains(area)
        && !unproven(j, pool, area)?)
}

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
    forget_reopened(pool, area);
    change(j, &path(pool), |homes: &mut BTreeSet<String>| {
        homes.remove(area)
    })?;
    change(
        j,
        &reported_path(pool),
        |homes: &mut BTreeMap<String, i64>| homes.remove(area).is_some(),
    )?;
    change(
        j,
        &cache_faults_path(pool),
        |homes: &mut BTreeSet<String>| homes.remove(area),
    )
}

fn unproven_path(pool: &str) -> String {
    format!("pools/{pool}/unproven-homes")
}

// A member can silently miss writes, so keep its home closed until reads are verified.
pub(super) fn report_unproven(j: &Journal, pool: &str, area: &str) -> Result<()> {
    change(j, &unproven_path(pool), |homes: &mut BTreeSet<String>| {
        homes.insert(area.to_owned())
    })?;
    report(j, pool, area)?;
    writers::cohort::fence_home(pool, area);
    Ok(())
}

pub(super) fn blame_loss(j: &Journal, pool: &str, area: &str) -> Result<()> {
    report_unproven(j, pool, area)?;
    blame_cache(j, pool, area)
}

pub(super) fn report(j: &Journal, pool: &str, area: &str) -> Result<()> {
    CHANGING
        .lock()
        .map_err(unavailable)?
        .remove(&(pool.to_owned(), area.to_owned()));
    if reported(j, pool)?.contains_key(area) {
        return Ok(());
    }
    tracing::error!(
        pool,
        area,
        "disk errors, saving stopped until a check is clean"
    );
    change(j, &reported_path(pool), |homes: &mut BTreeMap<_, _>| {
        let new = !homes.contains_key(area);
        homes.entry(area.to_owned()).or_insert(0);
        new
    })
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
    super::parity::rebuild::expect_damage(j, pool)
}

/// Accepts the errors counted so far, because everything was read correctly
/// after them. The disks keep their counts, so only new errors matter then.
pub(super) fn accept(j: &Journal, pool: &str, area: &str, counts: ErrorCounts) -> Result<()> {
    if settled(j, pool)?.get(area) != Some(&counts) && counts.values().flatten().any(|n| *n > 0) {
        tracing::warn!(pool, area, ?counts, "error counts of a home settled");
    }
    change(j, &format!("pools/{pool}/settled-errors"), |all| {
        BTreeMap::insert(all, area.to_owned(), counts.clone()).as_ref() != Some(&counts)
    })?;
    settle(area, counts)
}

pub(super) fn settle_checksums(j: &Journal, pool: &str, area: &str, root: &str) -> Result<()> {
    let mut known = settled(j, pool)?.remove(area).unwrap_or_default();
    for (devid, now) in errors_of(root)? {
        known.entry(devid).or_default()[3] = now[3];
    }
    accept(j, pool, area, known)
}

pub(super) fn read_closed(j: &Journal, pool: &str, area: &str, root: &str) -> Result<String> {
    use super::linux::{clean_scrub, command, scrub_status};
    let (status, repaired) = repair_once(|repair| {
        if !repair {
            return scrub_status(root, true);
        }
        super::parity::session::before_repair(j, pool, area)?;
        forget_reopened(pool, area);
        tracing::warn!(pool, area, "damaged blocks are repaired from their copies");
        let status =
            command("mount", &["-o", "remount,rw", root]).and_then(|_| scrub_status(root, false));
        let stopped = note_stopped(j, pool, root, area);
        command("mount", &["-o", "remount,ro", root])?;
        require(!stopped?, "file system error while it was repaired")?;
        status
    })?;
    if repaired && clean_scrub(&status) {
        let mut known = settled(j, pool)?.remove(area).unwrap_or_default();
        for (devid, now) in errors_of(root)? {
            known.entry(devid).or_default()[3..].copy_from_slice(&now[3..]);
        }
        accept(j, pool, area, known)?;
    }
    Ok(status)
}

fn repair_once(mut scrub: impl FnMut(bool) -> Result<String>) -> Result<(String, bool)> {
    let status = scrub(false)?;
    if super::linux::clean_scrub(&status) || !super::linux::every_block_has_a_copy(&status) {
        return Ok((status, false));
    }
    scrub(true)?;
    Ok((scrub(false)?, true))
}

#[test]
fn blocks_are_repaired_once_and_only_from_a_good_copy() {
    let clean = "Status: finished\nError summary: no errors found\n";
    let bad = |lost| {
        format!(
            "Status: finished\nError summary: super=1 verify=4\n  Corrected: 4\n  Uncorrectable: {lost}\n  Unverified: 0\n"
        )
    };
    for (first, last, repaired) in [
        (clean.to_owned(), clean.to_owned(), false),
        (bad(1), bad(1), false),
        (bad(0), clean.to_owned(), true),
        (bad(0), bad(0), true),
    ] {
        let mut repairs = 0;
        let read = repair_once(|repair| {
            repairs += u32::from(repair);
            Ok(if repairs == 0 { &first } else { &last }.clone())
        });
        assert_eq!(read.unwrap(), (last, repaired));
        assert_eq!(repairs, u32::from(repaired));
    }
}

/// Forgets the accepted errors after the disks were set back to zero.
pub(super) fn forget(j: &Journal, pool: &str, area: &str) -> Result<()> {
    accept(j, pool, area, ErrorCounts::new())
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct BeforeChange {
    job: String,
    counts: ErrorCounts,
    /// New disks whose copy may lack a block that no disk could read.
    copies: BTreeSet<String>,
}

fn before_change_path(pool: &str) -> String {
    format!("pools/{pool}/errors-before-change")
}

/// Keeps the errors counted before this job first changes the disks of a home.
pub(super) fn note_before_change(
    j: &Journal,
    pool: &str,
    area: &str,
    job: &str,
    root: &str,
) -> Result<()> {
    let mut all: BTreeMap<String, BeforeChange> = saved(j, &before_change_path(pool))?;
    if all.get(area).is_some_and(|before| before.job == job) {
        return Ok(());
    }
    let before = BeforeChange {
        job: job.to_owned(),
        counts: errors_of(root)?,
        copies: BTreeSet::new(),
    };
    all.insert(area.to_owned(), before);
    j.replace(&before_change_path(pool), &all)
}

/// Runs the copy to a new disk. It stays on record unless every block was read
/// from some disk. The disk that leaves takes its error counts along.
pub(super) fn copy_to(
    store: &mut super::Store,
    job: &super::jobs::Job,
    area: &str,
    target: &str,
    copy: impl FnOnce() -> Result<()>,
) -> Result<()> {
    let pool = &job.pool;
    let note = |j: &Journal, open: bool| -> Result<()> {
        let mut all: BTreeMap<String, BeforeChange> = saved(j, &before_change_path(pool))?;
        let before = all
            .get_mut(area)
            .ok_or_else(|| invalid("disk change without its error counts"))?;
        if open {
            before.copies.insert(target.to_owned());
        } else {
            before.copies.remove(target);
        }
        j.replace(&before_change_path(pool), &all)
    };
    note(&store.journal, true)?;
    let read = store.during_replacement(job, || all_read(copy))?;
    if read {
        note(&store.journal, false)?;
    }
    Ok(())
}

/// Forgets the copy to a new disk that was lost. The old disk stays.
pub(super) fn drop_copies(j: &Journal, pool: &str, area: &str) -> Result<()> {
    let mut all: BTreeMap<String, BeforeChange> = saved(j, &before_change_path(pool))?;
    match all.get_mut(area) {
        Some(before) if !before.copies.is_empty() => before.copies.clear(),
        _ => return Ok(()),
    }
    j.replace(&before_change_path(pool), &all)
}

/// Btrfs reports a block that no disk could read only to the kernel log.
fn all_read(copy: impl FnOnce() -> Result<()>) -> Result<bool> {
    let log = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open("/dev/kmsg")
        .and_then(|mut log| log.seek(SeekFrom::End(0)).map(|_| log));
    let done = AtomicBool::new(false);
    std::thread::scope(|scope| {
        let watch = scope.spawn(|| {
            let mut log = log.ok()?;
            let (mut lines, mut buf) = (Vec::new(), [0u8; 8192]);
            loop {
                let last = done.load(Ordering::SeqCst);
                loop {
                    match log.read(&mut buf) {
                        Ok(n) => {
                            let line = String::from_utf8_lossy(&buf[..n]);
                            if line.to_lowercase().contains("btrfs") && lines.len() < BURST {
                                lines.push(line.into_owned());
                            }
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                        // Lines were overwritten before they could be read.
                        Err(_) => return None,
                    }
                }
                if last {
                    return Some(lines);
                }
                std::thread::sleep(std::time::Duration::from_millis(500));
            }
        });
        let result = copy();
        done.store(true, Ordering::SeqCst);
        let lines = watch.join().ok().flatten();
        result.map(|()| lines.is_some_and(|lines| nothing_unread(&lines)))
    })
}

/// Btrfs drops further messages after this many within a few seconds.
const BURST: usize = 100;

/// Whether these lines of Btrfs only tell of blocks that another disk had, and
/// of no failed write.
fn nothing_unread(lines: &[String]) -> bool {
    lines.len() < BURST
        && lines.iter().all(|line| {
            let error = line.contains("BTRFS error") || line.contains("BTRFS critical");
            // A failed write to the new disk also counts on the old one.
            let read = line.contains("fixed up error") || line.contains(" errs: wr 0,");
            !line.contains("callbacks suppressed") && (!error || read)
        })
}

/// What a disk counted earlier. A new disk starts from zero under the same
/// device ID.
fn earlier(known: &ErrorCounts, devid: u64, now: &[u64; 5]) -> [u64; 5] {
    known
        .get(&devid)
        .filter(|old| old.iter().zip(now).all(|(old, now)| old <= now))
        .copied()
        .unwrap_or_default()
}

/// Btrfs copies a block that no disk can read as if it were fine when it has no
/// checksum. Only the disk it tried to read from counts an error.
fn failed_reads(known: &ErrorCounts, now: &ErrorCounts) -> bool {
    now.iter()
        .any(|(devid, now)| now[1] > earlier(known, *devid, now)[1])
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
            let old = earlier(&known, *devid, now);
            (now[0], now[2]) != (old[0], old[2])
        });
        // Linux forgets which writes failed when it stops the file system.
        let copies = |a: &super::records::Area| a.fs_uuid == self.area && a.legs.len() > 1;
        let stopped = self.layout.areas.iter().any(copies)
            && file_system_errors(j, self.pool)?.contains(self.area);
        if !failed && !stopped && !unproven(j, self.pool, self.area)? {
            return Ok(vec![]);
        }
        super::parity::rebuild::unchecked_files(self.root, self.layout)
    }

    /// The same for a parity home before its check.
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

pub(super) fn accept_new(
    j: &Journal,
    home: &Home,
    counts: ErrorCounts,
    member: impl Fn(u64) -> Option<String>,
) -> Result<()> {
    let (pool, area) = (home.pool, home.area);
    let unchecked = home.unchecked(j, &counts)?;
    let known = settled(j, pool)?.remove(area).unwrap_or_default();
    let mut seen = BTreeMap::new();
    for (devid, now) in &counts {
        let old = earlier(&known, *devid, now);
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

fn read_all(home: &Home, paths: &[String]) -> Result<ErrorCounts> {
    use super::linux::{clean_scrub, every_block_has_a_copy, scrub_status};
    let &Home {
        pool,
        area,
        layout,
        root,
    } = home;
    // btrfs refuses to repair a file system that is mounted read-only.
    let readonly = rustix::fs::statvfs(root)
        .map_err(super::unavailable)?
        .f_flag
        .contains(rustix::fs::StatVfsMountFlags::RDONLY);
    for _ in 0..2 {
        let before = errors_of(root)?;
        let mut clean = true;
        for path in paths {
            let status = scrub_status(path, readonly)?;
            if !clean_scrub(&status) {
                if !every_block_has_a_copy(&status) {
                    return Err(invalid(unreadable_files(root, layout, area, &status)));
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
    super::parity::rebuild::forget_area_damage(j, home.pool, home.area)?;
    if !by_owner && let Some(names) = listed(home.unchecked(j, &counts)?) {
        let mut areas = home.layout.areas.iter();
        let one_copy = areas.any(|a| a.fs_uuid == home.area && a.legs.len() == 1);
        let unknown = if one_copy {
            "can't find damage in them"
        } else {
            "can't tell whether both copies are the same"
        };
        return Err(invalid(format!(
            "one disk didn't save a change, and these files have no checksums, so the check {unknown}: {names}. Look at them, then start a check to save here again"
        )));
    }
    accept_new(j, home, counts, member)
}

/// Lets people save next to damaged files once all damage of a home that is
/// closed for saving is tied to files with a name. They can then be replaced.
/// Otherwise what the check said stands.
pub(super) fn save_next_to_damage(j: &Journal, home: &Home, e: Refusal) -> Result<()> {
    if !e.1.contains(UNREADABLE) && !e.1.contains(UNPLACED) {
        return Err(e);
    }
    let named = || -> Result<Option<String>> {
        // A failed write can also have left older data that has a checksum.
        let whole = writers::recent::paths_to_read(home.root)? == [home.root];
        if !whole || !home.unchecked(j, &errors_of(home.root)?)?.is_empty() {
            return Ok(Some("a disk is away or lost saves".into()));
        }
        let scrub = super::linux::command("btrfs", &["scrub", "status", home.root])?;
        let why =
            super::parity::rebuild::name_area_damage(j, home.pool, home.layout, home.area, &scrub)?;
        let dir = File::open(home.root).map_err(unavailable)?;
        Ok(match why {
            None if new_errors(&dir)? => Some("a disk reported other errors".into()),
            why => why,
        })
    };
    let why = match named() {
        Ok(None) => return Ok(()),
        Ok(Some(why)) => why,
        Err(e) => e.to_string(),
    };
    tracing::warn!(
        pool = home.pool,
        area = home.area,
        why,
        "stays closed for saving"
    );
    Err(e)
}

/// Reads all of a home after a disk change, which also ends a check that still
/// waits. If a disk that stays may have missed a write, reading can't tell
/// about files without checksums. Their check goes on waiting and names them.
/// They are also named when a block could not be read during the change.
pub(super) fn read_after_change(
    store: &mut super::Store,
    job: &super::jobs::Job,
    home: &Home,
    paths: &[String],
    member: impl Fn(u64) -> Option<String>,
) -> Result<()> {
    let counts = store.during_replacement(job, || read_all(home, paths))?;
    let job = &job.id[..];
    let j = &store.journal;
    if !home.unchecked(j, &counts)?.is_empty() {
        return Ok(());
    }
    let mut all: BTreeMap<String, BeforeChange> = saved(j, &before_change_path(home.pool))?;
    let before = all.remove(home.area).filter(|before| before.job == job);
    let (known, unread) = match before {
        Some(before) => (before.counts, !before.copies.is_empty()),
        None => (
            settled(j, home.pool)?.remove(home.area).unwrap_or_default(),
            false,
        ),
    };
    if unread || failed_reads(&known, &counts) {
        let names = super::parity::rebuild::unchecked_files(home.root, home.layout)?;
        super::pool_check::keep_errors(j, home.pool, BTreeMap::new(), &names)?;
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

const UNREADABLE: &str = "these files can't be read correctly any more: ";
const UNPLACED: &str = "the check found damaged data, but could not tell which files it is in";
const OTHERS: &str = "All others can be opened";
const INCOMPLETE: &str = "This list is incomplete, because the check found more damage than that";

/// Names files that have no good copy left, after a check found damage.
pub(super) fn unreadable_files(root: &str, layout: &Layout, area: &str, status: &str) -> String {
    let blocks = super::linux::uncorrectable(status);
    let (names, more, complete) =
        super::parity::rebuild::unreadable_files(root, layout, area, blocks);
    if names.is_empty() {
        return UNPLACED.into();
    }
    let more = match more {
        0 => String::new(),
        n => format!(" and {n} more"),
    };
    let others = match complete {
        true => format!("{OTHERS}. Copy those"),
        false => format!("{INCOMPLETE}. Copy the files that can be opened"),
    };
    // Nothing can be saved here any more until a check is clean.
    let closed = File::open(root).is_ok_and(|dir| new_errors(&dir).unwrap_or(true));
    let where_to = match closed {
        true => "to a new folder and restore the damaged ones there",
        false => "to another folder and restore the damaged ones",
    };
    format!(
        "{UNREADABLE}{}{more}. {others} {where_to} from a backup",
        names.join(", ")
    )
}

pub(super) fn damaged_folders<'a>(problem: &str, folders: &[&'a Folder]) -> Vec<&'a Folder> {
    let all = || folders.to_vec();
    let Some((_, files)) = problem.split_once(UNREADABLE) else {
        return if problem.contains(UNPLACED) {
            all()
        } else {
            vec![]
        };
    };
    let Some((files, _)) = files.split_once(OTHERS) else {
        return all();
    };
    let named = |f: &&&Folder| files.contains(&format!("{}/", f.name));
    let some: Vec<_> = folders.iter().filter(named).copied().collect();
    if some.is_empty() { all() } else { some }
}

/// A read-only remount changes the mount and its file system. After an error
/// only the file system is read-only.
fn stopped_in(mountinfo: &str, is: impl Fn(&str) -> bool) -> bool {
    let has = |options: Option<&str>, key| options.is_some_and(|o| o.split(',').any(|v| v == key));
    mountinfo
        .lines()
        .filter_map(|line| line.split_once(" - "))
        .filter(|(mount, _)| mount.split(' ').nth(4).is_some_and(&is))
        .any(|(mount, fs)| has(mount.split(' ').nth(5), "rw") && has(fs.split(' ').nth(2), "ro"))
}

pub(super) fn stopped(root: &str) -> Result<bool> {
    let mounts = std::fs::read_to_string("/proc/self/mountinfo").map_err(unavailable)?;
    Ok(stopped_in(&mounts, |at| at == root))
}

/// Whether the file system of any home of this pool has stopped.
pub(super) fn any_stopped(pool: &str) -> Result<bool> {
    let mounts = std::fs::read_to_string("/proc/self/mountinfo").map_err(unavailable)?;
    let homes = format!("/run/enzimos-server/pools/{pool}/");
    Ok(stopped_in(&mounts, |at| at.starts_with(&homes)))
}

fn add(j: &Journal, pool: &str, found: BTreeSet<String>) -> Result<bool> {
    if found.is_subset(&file_system_errors(j, pool)?) {
        return Ok(false);
    }
    tracing::error!(
        pool,
        ?found,
        "file system error, saving stopped until a check is clean"
    );
    for area in &found {
        writers::cohort::fence_home(pool, area);
    }
    change(j, &path(pool), |homes: &mut BTreeSet<String>| {
        let before = homes.len();
        homes.extend(found.iter().cloned());
        homes.len() > before
    })?;
    Ok(true)
}

/// Held for reading while a home is made read-only on purpose. Until that is
/// done, it looks like one that has stopped.
static CLOSING: RwLock<()> = RwLock::new(());

pub(super) fn closing() -> RwLockReadGuard<'static, ()> {
    CLOSING.read().unwrap_or_else(PoisonError::into_inner)
}

/// The mounts, unless a home is being closed at the moment.
fn settled_mounts() -> Result<Option<String>> {
    let Ok(_settled) = CLOSING.try_write() else {
        return Ok(None);
    };
    let mounts = std::fs::read_to_string("/proc/self/mountinfo").map_err(unavailable)?;
    Ok(Some(mounts))
}

#[test]
fn a_home_that_is_being_closed_is_not_looked_at() {
    let closing = closing();
    assert!(settled_mounts().unwrap().is_none());
    drop(closing);
}

/// Records a stopped home for a caller that doesn't hold the store.
pub(super) fn notice(j: &Journal, pool: &str) -> Result<bool> {
    let Some(mounts) = settled_mounts()? else {
        return Ok(false);
    };
    let homes = format!("/run/enzimos-server/pools/{pool}/");
    if !stopped_in(&mounts, |at| at.starts_with(&homes)) {
        return Ok(false);
    }
    super::store::get_cached_layout_snapshot(pool).map_or(Ok(false), |known| {
        record_in(&mounts, j, pool, &known.layout)
    })
}

/// Has a home checked before anybody saves there again.
pub(super) fn suspect(j: &Journal, pool: &str, area: &str) -> Result<()> {
    add(j, pool, BTreeSet::from([area.to_owned()])).map(drop)
}

/// Whether there was anything new to record.
pub(super) fn record(j: &Journal, pool: &str, layout: &Layout) -> Result<bool> {
    let mounts = std::fs::read_to_string("/proc/self/mountinfo").map_err(unavailable)?;
    record_in(&mounts, j, pool, layout)
}

fn record_in(mounts: &str, j: &Journal, pool: &str, layout: &Layout) -> Result<bool> {
    let mut found = BTreeSet::new();
    for area in layout.homes() {
        let root = writers::home_mount_path(pool, layout, area)?;
        if stopped_in(mounts, |at| at == root) {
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
fn replacement_covers_only_the_unchanged_earlier_disk_report() {
    let (_dir, s, pool, layout, _d, _f) = super::tests::setup();
    let j = &s.journal;
    let area = "20000000-0000-0000-0000-000000000704";
    let home = Home {
        pool: &pool,
        area,
        layout: &layout,
        root: "/none",
    };
    let begin = || EarlierReport::begin(j, &home, || Ok(ErrorCounts::new())).unwrap();
    let pending = || reported(j, &pool).unwrap().get(area) == Some(&0);
    assert!(begin().is_none());
    report(j, &pool, area).unwrap();
    report(j, &pool, "another").unwrap();
    begin()
        .unwrap()
        .finish(j, false, ErrorCounts::new())
        .unwrap();
    assert!(pending());
    begin()
        .unwrap()
        .finish(j, true, BTreeMap::from([(1, [1; 5])]))
        .unwrap();
    assert!(pending());
    let earlier = begin().unwrap();
    report(j, &pool, area).unwrap();
    earlier.finish(j, true, ErrorCounts::new()).unwrap();
    assert!(pending());
    begin()
        .unwrap()
        .finish(j, true, ErrorCounts::new())
        .unwrap();
    assert_eq!(
        reported(j, &pool).unwrap(),
        BTreeMap::from([("another".into(), 0)])
    );
    report(j, &pool, area).unwrap();
    add(j, &pool, BTreeSet::from([area.to_owned()])).unwrap();
    assert!(begin().is_none());
    assert!(pending());
}

#[test]
fn only_a_file_system_error_counts_as_stopped() {
    let line = |mount, fs| {
        format!("36 25 0:32 / /pool/a {mount},nodev - btrfs /dev/dm-3 {fs},space_cache=v2\n")
    };
    let stopped = |mount, fs, root| stopped_in(&line(mount, fs), |at| at == root);
    assert!(stopped("rw", "ro", "/pool/a"));
    assert!(!stopped("rw", "ro", "/pool/b"));
    assert!(!stopped("ro", "ro", "/pool/a"));
    assert!(!stopped("rw", "rw", "/pool/a"));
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

#[test]
fn homes_that_fail_at_once_are_all_on_record() {
    let (_dir, s, pool, _l, _d, _f) = super::tests::setup();
    let (j, homes) = (&s.journal, ["a", "b", "c", "d"]);
    for _ in 0..20 {
        let start = std::sync::Barrier::new(homes.len());
        std::thread::scope(|threads| {
            for area in homes {
                let (start, pool) = (&start, &pool);
                threads.spawn(move || {
                    start.wait();
                    report(j, pool, area).unwrap();
                });
            }
        });
        assert!(reported(j, &pool).unwrap().keys().eq(homes));
        for area in homes {
            clear_reports(j, &pool, area).unwrap();
        }
    }
}

#[test]
fn a_mirror_is_checked_again_once_its_old_side_is_rebuilt() {
    use super::ssd_tier::{FastMirrorAuthority, FastMirrorRecord, fast_mirror_authority_path};
    let (_dir, s, pool, mut l, _d, _f) = super::tests::setup();
    let (j, area) = (&s.journal, "mirror");
    let [ssd, hdd] = [0, 1].map(|i| BTreeSet::from([l.members[i].records_guid.clone()]));
    let home = "1".repeat(32);
    let newest = fast_mirror_authority_path(&pool, &home);
    let ssd_only = FastMirrorAuthority {
        authoritative_side: "ssd".into(),
        fenced_peer_members: hdd.iter().cloned().collect(),
        degraded_writer_epoch: 1,
        md_uuid: "md".into(),
        authoritative_members: ssd.iter().cloned().collect(),
    };
    l.fast_mirrors = vec![FastMirrorRecord {
        home_id: home,
        ssd_side: ssd,
        hdd_side: hdd,
        md_uuid: "md".into(),
        fs_uuid: area.into(),
        exported_sectors: 1000,
        degraded_writer_epoch: false,
        saves_on: None,
        first_pass: None,
        marks: None,
    }];
    add(j, &pool, BTreeSet::from([area.to_owned()])).unwrap();
    blame_loss(j, &pool, area).unwrap();
    let itself = || checks_itself(j, &pool, &l, area).unwrap();
    assert!(itself());

    j.replace(&newest, &Some(ssd_only)).unwrap();
    assert!(!itself());
    tried(j, &pool, area, 5).unwrap();
    assert!(waits_for_owner(j, &pool, &l).unwrap());

    check_again(j, &pool, area).unwrap();
    j.replace(&newest, &None::<FastMirrorAuthority>).unwrap();
    assert!(itself() && !waits_for_owner(j, &pool, &l).unwrap());
}

#[test]
fn only_reads_that_failed_since_the_change_count() {
    let counts = |reads: u64| ErrorCounts::from([(1, [0, reads, 0, 0, 0]), (2, [0; 5])]);
    assert!(!failed_reads(&counts(3), &counts(3)));
    assert!(failed_reads(&counts(3), &counts(4)));
    // The disk that was replaced had counted errors of its own.
    let replaced = ErrorCounts::from([(1, [0, 3, 0, 0, 0]), (2, [5, 9, 0, 0, 0])]);
    assert!(!failed_reads(&replaced, &counts(3)));

    let read = |text: &str| nothing_unread(&[format!("3,1,1,-;{text}")]);
    assert!(read(
        "BTRFS error (device dm-4): scrub: fixed up error at logical 1 on dev /dev/dm-4 physical 1"
    ));
    assert!(read(
        "BTRFS error (device dm-4): bdev /dev/dm-4 errs: wr 0, rd 1, flush 0, corrupt 0, gen 0"
    ));
    assert!(!read(
        "BTRFS error (device dm-4): scrub: unable to fixup (regular) error at logical 1 on dev /dev/dm-4 physical 1"
    ));
    assert!(!read(
        "BTRFS error (device dm-4): bdev /dev/dm-4 errs: wr 1, rd 0, flush 0, corrupt 0, gen 0"
    ));
    assert!(!read("btrfs_printk: 7 callbacks suppressed"));
}

#[test]
fn a_backup_is_doubted_only_for_folders_with_damaged_files() {
    let folder = |name: &str| Folder {
        previous_versions: None,
        snapshots: vec![],
        retained_from: None,
        id: name.into(),
        name: name.into(),
        area: String::new(),
        subvolume_id: 257,
        subvolume_uuid: String::new(),
        grants: vec![],
        retained_until: None,
    };
    let (media, photos) = (folder("Media"), folder("Photos"));
    let doubted = |why: &str| {
        let all = damaged_folders(&format!("Media, Photos: {why}"), &[&media, &photos]);
        all.into_iter().map(|f| f.name.clone()).collect::<Vec<_>>()
    };
    let one = format!("{UNREADABLE}Media/a.mkv");
    assert_eq!(doubted(&format!("{one} and 2 more. {OTHERS}")), ["Media"]);
    let both = ["Media", "Photos"];
    assert_eq!(doubted(&format!("{one}. {INCOMPLETE}")), both);
    assert_eq!(doubted(UNPLACED), both);
    assert!(doubted("the check could not finish. Check again").is_empty());
}
