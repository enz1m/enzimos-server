//! A verification stays true until the records change, a disk reports an error
//! or the mount goes away. All three are checked on every request. The slower
//! check of each device's identity is only repeated once a minute.
use super::super::{Layout, Result, Revision, growth, invalid, journal, require, unavailable};
use super::budget::Charge;
use linux_raw_sys::btrfs::{
    btrfs_ioctl_dev_info_args as DevInfo, btrfs_ioctl_fs_info_args as FsInfo,
    btrfs_ioctl_get_dev_stats as DevStats,
};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs::File;
use std::os::fd::AsRawFd;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

const VALID: Duration = Duration::from_secs(60);
const DATA: u64 = 1 << 30;
const METADATA: u64 = 512 << 20;

/// Room left on the filesystem.
pub(super) struct Free {
    data: u64,
    metadata: u64,
}

impl Free {
    /// A reason to check capacity again, never credit for a pending deletion.
    pub(super) fn recovered(&self, now: &Self) -> bool {
        let (data, metadata) = now.spent(self);
        data >= 128 << 20 || metadata >= 64 << 20
    }

    /// Data and metadata used up between this and `now`.
    pub(super) fn spent(&self, now: &Self) -> (u64, u64) {
        (
            self.data.saturating_sub(now.data),
            self.metadata.saturating_sub(now.metadata),
        )
    }
}

/// The mirrors below a home, which Btrfs sees as one disk, and how many
/// sides each had lost when the home was last verified.
#[derive(Clone, Default)]
pub(super) struct Mirrors(Vec<(PathBuf, String)>);

impl Mirrors {
    pub(super) fn read(pool: &str, layout: &Layout, area: &str) -> Result<Self> {
        use super::super::ssd_tier::{CacheOwnership, cache_md_path, fast_mirror_md_path};
        let cache = super::cache_attachment_for_home(layout, area)
            .filter(|c| matches!(c.ownership, CacheOwnership::Attached { .. }))
            .map(|c| cache_md_path(pool, &c.home_id))
            // A cache on one SSD has no mirror.
            .filter(|p| Path::new(p).exists());
        let fast = layout.fast_mirrors.iter().filter(|m| m.fs_uuid == area);
        fast.map(|m| fast_mirror_md_path(pool, &m.home_id))
            .chain(cache)
            .map(|dev| {
                let real = std::fs::canonicalize(dev).map_err(unavailable)?;
                let name = real
                    .file_name()
                    .ok_or_else(|| invalid("invalid md device name"))?;
                let degraded = Path::new("/sys/block").join(name).join("md/degraded");
                let lost = std::fs::read_to_string(&degraded).map_err(unavailable)?;
                Ok((degraded, lost))
            })
            .collect::<Result<_>>()
            .map(Self)
    }

    pub(super) fn complete(&self) -> bool {
        self.0.iter().all(|(_, lost)| lost.trim() == "0")
    }

    pub(super) fn unchanged(&self) -> Result<()> {
        require(
            self.0
                .iter()
                .all(|(file, lost)| std::fs::read_to_string(file).is_ok_and(|now| now == *lost)),
            "a mirror lost or regained a side",
        )
    }
}

pub(in super::super) struct Recent {
    pub(super) mirrors: Mirrors,
    changes: u64,
    at: Instant,
    head: Revision,
    layout: Box<Layout>,
    root: String,
    dev: u64,
    pub(super) known: Known,
    credit: Option<Free>,
    /// The same for apps, which leave more room than people do.
    app_credit: Option<Free>,
}

/// Accounts and exports matched against the system since the last full check.
#[derive(Default)]
pub(in super::super) struct Known {
    pub(in super::super) accounts: BTreeSet<(u32, String, String)>,
    pub(in super::super) exports: BTreeMap<String, Export>,
}

/// An export that was found to be the recorded folder, mounted as recorded.
#[derive(PartialEq, Eq)]
pub(in super::super) struct Export {
    dev: u64,
    mount: u64,
    writable: bool,
}

impl Export {
    pub(in super::super) fn read(path: &str) -> Result<Self> {
        use rustix::fs::{AtFlags, CWD, StatxFlags, statx};
        let s = statx(
            CWD,
            path,
            AtFlags::SYMLINK_NOFOLLOW,
            StatxFlags::BASIC_STATS | StatxFlags::MNT_ID,
        )
        .map_err(unavailable)?;
        require(
            s.stx_mask & StatxFlags::MNT_ID.bits() != 0,
            "missing mount id",
        )?;
        Ok(Self {
            dev: rustix::fs::makedev(s.stx_dev_major, s.stx_dev_minor),
            mount: s.stx_mnt_id,
            writable: !rustix::fs::statvfs(path)
                .map_err(unavailable)?
                .f_flag
                .contains(rustix::fs::StatVfsMountFlags::RDONLY),
        })
    }
    pub(in super::super) fn mount(&self) -> u64 {
        self.mount
    }
}

impl Recent {
    /// `changes` was read before the check that produced `layout`.
    pub(super) fn new(
        changes: u64,
        head: Revision,
        layout: Box<Layout>,
        (area, root): (&str, String),
        mirrors: Mirrors,
    ) -> Result<Self> {
        let dev = intact(&open(&root)?, area)?;
        Ok(Self {
            mirrors,
            changes,
            at: Instant::now(),
            head,
            layout,
            root,
            dev,
            known: Known::default(),
            credit: None,
            app_credit: None,
        })
    }

    pub(super) fn layout(&self, head: &Revision, area: &str) -> Option<Box<Layout>> {
        (self.at.elapsed() < VALID
            && self.changes == journal::changes()
            && self.head == *head
            && self.mirrors.unchanged().is_ok()
            && open(&self.root)
                .and_then(|r| intact(&r, area))
                .is_ok_and(|dev| dev == self.dev))
        .then(|| self.layout.clone())
    }

    /// The charge to assess so that the writes after this one are covered too.
    pub(in super::super) fn ahead(charge: Charge) -> Charge {
        Charge {
            data: charge.data.saturating_add(DATA),
            metadata: charge.metadata.saturating_add(METADATA),
            allocate: true,
            deletes: false,
        }
    }

    pub(super) fn grant(&mut self, area: &str) -> Result<()> {
        self.credit = Some(free(&self.root, area)?);
        Ok(())
    }

    /// Whether space assessed earlier still covers this write, whoever used
    /// some of it since.
    pub(super) fn covers(&self, area: &str, charge: Charge) -> bool {
        self.credit
            .as_ref()
            .zip(free(&self.root, area).ok())
            .is_some_and(|(then, now)| within(then, &now, charge))
    }

    pub(super) fn grant_apps(&mut self, area: &str) -> Result<()> {
        self.app_credit = Some(free(&self.root, area)?);
        Ok(())
    }

    /// Whether apps still keep the room found by the last `grant_apps`.
    pub(super) fn covers_apps(&self, area: &str) -> bool {
        let charge = Charge {
            data: 0,
            metadata: 0,
            allocate: false,
            deletes: false,
        };
        self.app_credit
            .as_ref()
            .zip(free(&self.root, area).ok())
            .is_some_and(|(then, now)| within(then, &now, charge))
    }
}

fn within(then: &Free, now: &Free, charge: Charge) -> bool {
    let (data, metadata) = then.spent(now);
    data.saturating_add(charge.data) <= DATA && metadata.saturating_add(charge.metadata) <= METADATA
}

pub(super) fn free(root: &str, area: &str) -> Result<Free> {
    let fs = rustix::fs::statvfs(root).map_err(unavailable)?;
    Ok(Free {
        data: fs
            .f_bavail
            .checked_mul(fs.f_frsize)
            .ok_or_else(|| invalid("statfs overflow"))?,
        metadata: growth::chunk_headroom(area, "metadata")?,
    })
}

fn open(root: &str) -> Result<File> {
    File::open(root).map_err(unavailable)
}

/// Commit everything written so far on every device of the home.
pub(super) fn sync(root: &str) -> Result<()> {
    let dir = File::open(root).map_err(unavailable)?;
    rustix::fs::syncfs(&dir).map_err(unavailable)
}

/// Asks the mounted Btrfs filesystem itself, not the mount table.
#[allow(
    unsafe_code,
    reason = "Linux Btrfs filesystem query uses a fixed-size in/out buffer"
)]
pub(in super::super) fn fs_info(dir: &File) -> Result<FsInfo> {
    // SAFETY: zero-initialized kernel UAPI integer struct, exclusively borrowed while `dir` stays open.
    let mut info: FsInfo = unsafe { std::mem::zeroed() };
    info.flags = linux_raw_sys::btrfs::BTRFS_FS_INFO_FLAG_GENERATION.into();
    let rc = unsafe {
        libc::ioctl(
            dir.as_raw_fd(),
            linux_raw_sys::ioctl::BTRFS_IOC_FS_INFO as _,
            &mut info,
        )
    };
    if rc != 0 {
        return Err(unavailable(std::io::Error::last_os_error()));
    }
    Ok(info)
}

/// Write, read, flush, corruption and generation errors by device ID.
pub(in super::super) type ErrorCounts = BTreeMap<u64, [u64; 5]>;

/// The errors of each filesystem that a clean check has settled.
static SETTLED: LazyLock<Mutex<HashMap<[u8; 16], ErrorCounts>>> = LazyLock::new(Default::default);

pub(in super::super) fn settle(area: &str, counts: ErrorCounts) -> Result<()> {
    let id = journal::uuid_bytes(area)?;
    SETTLED.lock().map_err(unavailable)?.insert(id, counts);
    Ok(())
}

/// The filesystems of each pool with damaged files that the owner knows about.
static EXPECTED: LazyLock<Mutex<HashMap<String, Vec<[u8; 16]>>>> = LazyLock::new(Default::default);

/// Reading a file that is known to be damaged counts an error each time. In
/// these filesystems of the pool such errors don't stop anyone from saving.
pub(in super::super) fn expect<'a>(pool: &str, areas: impl Iterator<Item = &'a str>) -> Result<()> {
    let ids = areas.map(journal::uuid_bytes).collect::<Result<_>>()?;
    let mut all = EXPECTED.lock().map_err(unavailable)?;
    all.insert(pool.to_owned(), ids);
    Ok(())
}

/// The path of a device, or nothing when it was missing as the filesystem was
/// mounted. One that fails later keeps its path.
#[allow(
    unsafe_code,
    reason = "Linux Btrfs device query uses a fixed-size in/out buffer"
)]
fn device_path(dir: &File, devid: u64) -> Result<Option<String>> {
    // SAFETY: zero-initialized kernel UAPI integer struct, exclusively borrowed while `dir` stays open.
    let mut info: DevInfo = unsafe { std::mem::zeroed() };
    info.devid = devid;
    let rc = unsafe {
        libc::ioctl(
            dir.as_raw_fd(),
            linux_raw_sys::ioctl::BTRFS_IOC_DEV_INFO as _,
            &mut info,
        )
    };
    if rc != 0 {
        return Err(unavailable(std::io::Error::last_os_error()));
    }
    let end = info
        .path
        .iter()
        .position(|b| *b == 0)
        .unwrap_or(info.path.len());
    Ok(match &info.path[..end] {
        b"" | b"<missing disk>" => None,
        path => Some(String::from_utf8_lossy(path).into_owned()),
    })
}

/// The devices to read for a complete check. A scrub of the whole filesystem
/// never completes without a lost disk.
pub(in super::super) fn paths_to_read(root: &str) -> Result<Vec<String>> {
    let dir = File::open(root).map_err(unavailable)?;
    let mut paths = Vec::new();
    let mut lost = false;
    for devid in error_devices(&dir, &fs_info(&dir)?)?.into_keys() {
        if devid == 0 {
            continue;
        }
        match device_path(&dir, devid)? {
            Some(path) => paths.push(path),
            None => lost = true,
        }
    }
    Ok(if lost { paths } else { vec![root.to_owned()] })
}

#[allow(
    unsafe_code,
    reason = "Linux Btrfs device query uses a fixed-size in/out buffer"
)]
fn error_devices(dir: &File, info: &FsInfo) -> Result<ErrorCounts> {
    let mut counts = ErrorCounts::new();
    // Btrfs includes the temporary replace target in num_devices as device zero.
    for devid in (1..=info.max_id).chain([0]) {
        if devid == 0 && counts.len() as u64 == info.num_devices {
            break;
        }
        // SAFETY: zero-initialized kernel UAPI integer struct, exclusively borrowed for the ioctl.
        let mut stats: DevStats = unsafe { std::mem::zeroed() };
        stats.devid = devid;
        stats.nr_items = stats.values.len() as u64;
        let rc = unsafe {
            libc::ioctl(
                dir.as_raw_fd(),
                linux_raw_sys::ioctl::BTRFS_IOC_GET_DEV_STATS as _,
                &mut stats,
            )
        };
        if rc == 0 {
            counts.insert(devid, stats.values);
        }
    }
    require(
        counts.len() as u64 == info.num_devices,
        "writer device missing",
    )?;
    Ok(counts)
}

/// The errors of every device the filesystem was mounted with. Btrfs keeps the
/// errors of a lost disk with the filesystem, so those are left out.
fn error_counts(dir: &File, info: &FsInfo) -> Result<ErrorCounts> {
    let mut counts = ErrorCounts::new();
    for (devid, errors) in error_devices(dir, info)? {
        if errors.iter().any(|v| *v != 0) && device_path(dir, devid)?.is_some() {
            counts.insert(devid, errors);
        }
    }
    Ok(counts)
}

pub(in super::super) fn errors_of(root: &str) -> Result<ErrorCounts> {
    let dir = File::open(root).map_err(unavailable)?;
    error_counts(&dir, &fs_info(&dir)?)
}

pub(in super::super) fn disks_of(root: &str) -> Result<u64> {
    let dir = File::open(root).map_err(unavailable)?;
    Ok(fs_info(&dir)?.num_devices)
}

// True if any device reported write/flush/corruption errors since last clean check (read errors excluded; decreasing count fails closed).
pub(in super::super) fn new_errors(dir: &File) -> Result<bool> {
    let info = fs_info(dir)?;
    unsettled(&info.fsid, &error_counts(dir, &info)?)
}

fn unsettled(fsid: &[u8; 16], counts: &ErrorCounts) -> Result<bool> {
    let expected = EXPECTED.lock().map_err(unavailable)?;
    let expected = expected.values().flatten().any(|id| id == fsid);
    let settled = SETTLED.lock().map_err(unavailable)?;
    let settled = settled.get(fsid);
    Ok(counts.iter().any(|(devid, n)| {
        let known = settled.and_then(|s| s.get(devid)).unwrap_or(&[0; 5]);
        counted(known, expected) != counted(n, expected)
    }))
}

/// The same as `error_counts`. The kernel answers those questions only between
/// two syncs, however long the disks take, but shows this at any time.
fn shown_errors(area: &str) -> Result<ErrorCounts> {
    // A device can go while the list is read.
    read_errors(area).or_else(|_| read_errors(area))
}

fn read_errors(area: &str) -> Result<ErrorCounts> {
    let mut counts = ErrorCounts::new();
    let devices = std::fs::read_dir(format!("/sys/fs/btrfs/{area}/devinfo"));
    for device in devices.map_err(unavailable)? {
        let device = device.map_err(unavailable)?;
        let field = |name| std::fs::read_to_string(device.path().join(name)).map_err(unavailable);
        if field("missing")?.trim() != "0" {
            continue;
        }
        let id = device.file_name().to_str().and_then(|n| n.parse().ok());
        let errors = parse_errors(&field("error_stats")?);
        let (id, errors) = id
            .zip(errors)
            .ok_or_else(|| unavailable("invalid error counters"))?;
        counts.insert(id, errors);
    }
    require(!counts.is_empty(), "writer device missing")?;
    Ok(counts)
}

pub(in super::super) fn failed_reads(area: &str) -> Result<bool> {
    let now = shown_errors(area)?;
    let settled = SETTLED.lock().map_err(unavailable)?;
    Ok(reads_since(settled.get(&journal::uuid_bytes(area)?), &now))
}

fn reads_since(known: Option<&ErrorCounts>, now: &ErrorCounts) -> bool {
    now.iter()
        .any(|(id, counts)| counts[1] > known.and_then(|k| k.get(id)).map_or(0, |before| before[1]))
}

#[test]
fn only_new_read_failures_raise_a_read_warning() {
    let known = ErrorCounts::from([(1, [0, 3, 0, 0, 0])]);
    let mut now = known.clone();
    now.get_mut(&1).unwrap()[0] += 1;
    assert!(!reads_since(Some(&known), &now));
    now.get_mut(&1).unwrap()[1] += 1;
    assert!(reads_since(Some(&known), &now));
    assert!(reads_since(None, &now));
}

/// The devices that lost writes since the last clean check. The kernel counts
/// a write once it gave up on it, not one that was only slow.
pub(in super::super) fn lost_writes(area: &str) -> Result<BTreeSet<u64>> {
    let settled = SETTLED.lock().map_err(unavailable)?;
    let known = settled.get(&journal::uuid_bytes(area)?);
    Ok(lost_since(known, &shown_errors(area)?))
}

fn lost_since(known: Option<&ErrorCounts>, now: &ErrorCounts) -> BTreeSet<u64> {
    let before = |id: &u64| known.and_then(|k| k.get(id)).copied().unwrap_or_default();
    let more = |(id, n): &(&u64, &[u64; 5])| n[0] > before(id)[0] || n[2] > before(id)[2];
    now.iter().filter(more).map(|(id, _)| *id).collect()
}

/// Whether all of `devices` are in use and none but `own` has a new error of
/// any kind.
pub(in super::super) fn others_clean(
    area: &str,
    own: u64,
    devices: &BTreeSet<u64>,
) -> Result<bool> {
    let settled = SETTLED.lock().map_err(unavailable)?;
    let known = settled.get(&journal::uuid_bytes(area)?);
    let now = shown_errors(area)?;
    Ok(now.keys().eq(devices) && same_besides(own, known, &now))
}

/// The same for a device that left. It isn't shown any more once its home was
/// opened again without it.
pub(in super::super) fn rest_clean(area: &str, own: u64, devices: &BTreeSet<u64>) -> Result<bool> {
    let settled = SETTLED.lock().map_err(unavailable)?;
    let known = settled.get(&journal::uuid_bytes(area)?);
    Ok(rest_same(own, devices, known, &shown_errors(area)?))
}

fn rest_same(
    own: u64,
    devices: &BTreeSet<u64>,
    known: Option<&ErrorCounts>,
    now: &ErrorCounts,
) -> bool {
    let shown = now.keys().filter(|id| **id != own);
    shown.eq(devices.iter().filter(|id| **id != own)) && same_besides(own, known, now)
}

fn same_besides(own: u64, known: Option<&ErrorCounts>, now: &ErrorCounts) -> bool {
    let before = |id: &u64| known.and_then(|k| k.get(id)).copied().unwrap_or_default();
    now.iter().all(|(id, n)| *id == own || *n == before(id))
}

fn parse_errors(text: &str) -> Option<[u64; 5]> {
    let mut lines = text.lines();
    let mut errors = [0; 5];
    for (n, name) in errors
        .iter_mut()
        .zip(["write", "read", "flush", "corruption", "generation"])
    {
        let line = lines.next()?.strip_prefix(name)?;
        *n = line.strip_prefix("_errs ")?.trim().parse().ok()?;
    }
    Some(errors)
}

/// The errors that matter: failed writes and flushes, damaged blocks unless
/// they are expected, and blocks of the wrong age.
fn counted(n: &[u64; 5], damage_expected: bool) -> [u64; 4] {
    [n[0], n[2], if damage_expected { 0 } else { n[3] }, n[4]]
}

#[test]
fn known_damage_hides_no_other_error() {
    let differs = |now, expected| counted(&[0; 5], expected) != counted(&now, expected);
    assert!(!differs([0, 0, 0, 7, 0], true));
    assert!(differs([0, 0, 0, 7, 0], false));
    for other in [[1, 0, 0, 7, 0], [0, 0, 1, 7, 0], [0, 0, 0, 7, 1]] {
        assert!(differs(other, true));
    }
    let shown = "write_errs 1\nread_errs 2\nflush_errs 3\ncorruption_errs 4\ngeneration_errs 5\n";
    assert_eq!(parse_errors(shown), Some([1, 2, 3, 4, 5]));
    assert_eq!(parse_errors("invalid\n"), None);
}

#[test]
fn only_a_disk_that_lost_writes_alone_can_go() {
    let known = ErrorCounts::from([(1, [4, 0, 0, 0, 0])]);
    let lost = |now: &ErrorCounts| lost_since(Some(&known), now);
    let alone = ErrorCounts::from([(1, [4, 0, 0, 0, 0]), (2, [0, 3, 1, 0, 0])]);
    assert_eq!(lost(&alone), BTreeSet::from([2]));
    assert!(same_besides(2, Some(&known), &alone));
    // Failed reads and damaged blocks are not lost writes, but on the other
    // disk they are a reason to check first.
    let both = ErrorCounts::from([(1, [4, 1, 0, 0, 0]), (2, [1, 0, 0, 0, 0])]);
    assert_eq!(lost(&both), BTreeSet::from([2]));
    assert!(!same_besides(2, Some(&known), &both));
    let other = ErrorCounts::from([(1, [4, 0, 0, 5, 0]), (2, [0, 9, 0, 9, 0])]);
    assert!(lost(&other).is_empty());
}

#[test]
fn a_device_that_left_may_be_gone_but_no_other() {
    let known = ErrorCounts::from([(1, [4, 0, 0, 0, 0])]);
    let clean = |now: &[(u64, [u64; 5])]| {
        let now = now.iter().copied().collect();
        rest_same(2, &BTreeSet::from([1, 2, 3]), Some(&known), &now)
    };
    let (first, third) = ((1, [4, 0, 0, 0, 0]), (3, [0; 5]));
    assert!(clean(&[first, third]));
    assert!(clean(&[first, (2, [9, 0, 0, 0, 0]), third]));
    assert!(!clean(&[first]) && !clean(&[first, (2, [0; 5])]));
    assert!(!clean(&[first, (3, [0, 1, 0, 0, 0])]));
}

/// The mounted filesystem accepts writes and none of the devices it was mounted
/// with is gone or has reported a new error. Returns the identity of the mount.
/// Never waits for the disks.
pub(super) fn intact(dir: &File, area: &str) -> Result<u64> {
    require(
        !rustix::fs::fstatvfs(dir)
            .map_err(unavailable)?
            .f_flag
            .contains(rustix::fs::StatVfsMountFlags::RDONLY),
        "writer home became read-only",
    )?;
    require(
        !unsettled(&journal::uuid_bytes(area)?, &shown_errors(area)?)?,
        "writer device reported errors",
    )?;
    Ok(dir.metadata().map_err(unavailable)?.dev())
}

#[test]
fn assessed_space_is_not_spent_twice() {
    let at = |data, metadata| Free { data, metadata };
    let write = Charge {
        data: 1 << 20,
        metadata: 1 << 20,
        allocate: true,
        deletes: false,
    };
    let then = at(10 << 30, 1 << 30);
    assert!(within(&then, &at(10 << 30, 1 << 30), write));
    assert!(within(&then, &at(11 << 30, 2 << 30), write));
    assert!(!within(&then, &at(9 << 30, 1 << 30), write));
    assert!(!within(&then, &at(10 << 30, (1 << 30) - METADATA), write));
}

#[test]
fn freeing_space_after_a_fill_requests_a_new_capacity_check() {
    let free = |mib: u64| Free {
        data: mib << 20,
        metadata: METADATA,
    };
    let before = free(8192);
    let full = free(512);
    assert!(!before.recovered(&full));
    assert!(!full.recovered(&free(520)));
    assert!(full.recovered(&before));
    assert!(!before.recovered(&before));
}
