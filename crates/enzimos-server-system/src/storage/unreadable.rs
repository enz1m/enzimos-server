//! Open pools whose files can't be read any more. Samba shows a folder that it
//! can't list as an empty one, and a sync program would take that for deleted
//! files. So these pools aren't shared until they can be read again.

use std::collections::BTreeSet;
use std::io::Read;
use std::os::unix::fs::{FileExt, OpenOptionsExt};
use std::path::Path;
use std::sync::{Mutex, MutexGuard, PoisonError, mpsc};
use std::time::Duration;

use enzimos_server_protocol::{PoolKind, PoolVdev};

use super::state::{ManagedPool, StateFiles};
use super::{POOL_ROOT, mirror, shares, silent, try_run};

/// How long a disk may take to answer. One that is resting or silent isn't
/// known to be lost, and whoever reads from it waits.
const PATIENCE: Duration = Duration::from_secs(3);
/// A lost disk is also noticed without a word from the kernel.
const LOOK_EVERY: Duration = Duration::from_secs(10);

/// Which opening of a ZFS pool lost its disks.
const LOST: &str = "/run/enzimos-server/lost-pools";

static UNREADABLE: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());
/// Pools that were asked and have no answer yet.
static ASKED: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());

fn lock<T>(m: &'static Mutex<T>) -> MutexGuard<'static, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

pub fn is(pool: &str) -> bool {
    lock(&UNREADABLE).contains(pool)
}

/// Looks at the pools whenever the kernel reports trouble with a disk or a
/// file system.
pub fn watch(state: &StateFiles) {
    let (tell, told) = mpsc::sync_channel(1);
    let listener = std::thread::Builder::new().name("kernel-log".into());
    if let Err(e) = listener.spawn(move || listen(&tell)) {
        tracing::error!(%e, "the kernel's messages can't be followed");
    }
    let mut trouble = true;
    let mut applied = BTreeSet::new();
    loop {
        let now = look(state, trouble);
        lock(&UNREADABLE).clone_from(&now);
        for pool in &now {
            crate::service::closing(&format!("{POOL_ROOT}/{pool}"));
        }
        if now != applied {
            for pool in now.difference(&applied) {
                tracing::error!(pool, "can't be read any more, its shares are closed");
            }
            for pool in applied.difference(&now) {
                tracing::info!(pool, "can be read again");
            }
            match shares::apply(state) {
                Ok(()) => applied = now,
                Err(e) => tracing::error!(%e, "shares not applied"),
            }
        }
        // The end of the listener must not turn this into a busy loop.
        trouble = match told.recv_timeout(LOOK_EVERY) {
            Ok(()) => true,
            Err(mpsc::RecvTimeoutError::Timeout) => false,
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                std::thread::sleep(LOOK_EVERY);
                false
            }
        };
    }
}

fn listen(tell: &mpsc::SyncSender<()>) {
    use std::io::{ErrorKind, Seek, SeekFrom};
    let opened = std::fs::File::open("/dev/kmsg");
    let mut log = match opened.and_then(|mut log| log.seek(SeekFrom::End(0)).map(|_| log)) {
        Ok(log) => log,
        Err(e) => return tracing::error!(%e, "the kernel's messages can't be read"),
    };
    let mut buf = [0u8; 8192];
    loop {
        match log.read(&mut buf) {
            Ok(n) if !trouble(&String::from_utf8_lossy(&buf[..n])) => continue,
            Ok(_) => {}
            // Messages were overwritten before they could be read.
            Err(e) if e.kind() == ErrorKind::BrokenPipe => {}
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) => return tracing::error!(%e, "the kernel's messages can't be read"),
        }
        // One look covers all messages up to it.
        let _ = tell.try_send(());
        std::thread::sleep(Duration::from_millis(200));
    }
}

fn trouble(message: &str) -> bool {
    [
        "I/O error",
        "I/O failure",
        "has been suspended",
        "offline",
        "BTRFS error",
        "BTRFS critical",
        "Synchronizing SCSI cache",
    ]
    .iter()
    .any(|sign| message.contains(sign))
}

/// The open pools that can't be read. Disks are only asked after `trouble`, or
/// they would never rest.
fn look(state: &StateFiles, trouble: bool) -> BTreeSet<String> {
    let pools = state.durable().pools.into_iter();
    pools
        .filter(|pool| is_lost(pool, trouble))
        .map(|p| p.name)
        .collect()
}

/// Without an answer in time a pool stays what it was.
fn is_lost(pool: &ManagedPool, trouble: bool) -> bool {
    let known = is(&pool.name);
    if !lock(&ASKED).insert(pool.name.clone()) {
        return known;
    }
    let (answer, asked) = mpsc::channel();
    let asking = pool.clone();
    let reader = std::thread::Builder::new().name("pool-read".into());
    let started = reader.spawn(move || {
        let lost = match asking.kind {
            PoolKind::Zfs => zfs_lost(&asking.name),
            PoolKind::Btrfs if !super::pool_mounted(&asking.name) => false,
            PoolKind::Btrfs => {
                !mirror::has_disk(&asking.uuid) || (known || trouble) && refuses(&asking)
            }
            // The files on its other disks can still be read.
            PoolKind::Array => false,
        };
        lock(&ASKED).remove(&asking.name);
        let _ = answer.send(lost);
    });
    if started.is_err() {
        lock(&ASKED).remove(&pool.name);
    }
    asked.recv_timeout(PATIENCE).unwrap_or(known)
}

/// ZFS can go on calling a pool healthy that has no disk left, and doesn't use
/// it again once it is back. So such a pool stays lost until it is opened anew.
fn zfs_lost(pool: &str) -> bool {
    // During a resilver, zpool can still report DEGRADED after the
    // kernel has suspended all I/O on the pool.
    if std::fs::read_to_string(format!("/proc/spl/kstat/zfs/{pool}/state"))
        .is_ok_and(|state| state.trim() == "SUSPENDED")
    {
        return true;
    }
    let shown = try_run("zpool", &["list", "-H", "-o", "health,load_guid", pool]);
    let Some((health, opened)) = shown.as_deref().and_then(|s| s.trim().split_once('\t')) else {
        return false;
    };
    let record = format!("{LOST}/{pool}");
    if health == "SUSPENDED" || std::fs::read_to_string(&record).is_ok_and(|was| was == opened) {
        return true;
    }
    // The names of silent disks are taken away, also those of an open pool.
    let silent = || {
        let given_up = |disk: &String| silent::given_up(&Path::new("/sys/block").join(disk));
        silent::disks().iter().any(|disk| !given_up(disk))
    };
    let gone = || {
        let (vdevs, activity) = super::layout::vdevs(pool);
        let copying = activity.is_some_and(|a| a.contains("resilver"));
        vdevs
            .iter()
            .any(|v| cannot_do_without(v, copying, |disk| !silent::gone(disk)))
    };
    // A name can also be away for a moment while its disk is looked at again.
    for wait in [0, 1] {
        std::thread::sleep(Duration::from_secs(wait));
        if silent() {
            return is(pool);
        }
        if !gone() {
            return false;
        }
    }
    let noted = std::fs::create_dir_all(LOST).and_then(|()| std::fs::write(&record, opened));
    if let Err(e) = noted {
        tracing::error!(pool, %e, "a lost pool can't be recorded");
    }
    true
}

/// Whether so many disks of a vdev are gone that the pool can't be read. One
/// that is being replaced is listed together with its replacement.
fn cannot_do_without(vdev: &PoolVdev, copying: bool, is_there: impl Fn(&str) -> bool) -> bool {
    if ["cache", "log", "spare"].contains(&vdev.role.as_str()) {
        return false;
    }
    let disks = vdev.disks.iter().filter(|d| d.starts_with('/'));
    let all = disks.clone().count();
    let gone = disks.filter(|d| !is_there(d)).count();
    let bearable = match vdev.kind.as_str() {
        "raidz1" if !copying => 1,
        "raidz2" if !copying => 2,
        "raidz3" if !copying => 3,
        _ => all.saturating_sub(1),
    };
    gone > bearable
}

/// Whether the file system or all of its disks refuse to be read.
fn refuses(pool: &ManagedPool) -> bool {
    let folder = std::fs::read_dir(format!("{POOL_ROOT}/{}", pool.name));
    let listed = folder.and_then(|mut f| f.next().transpose());
    listed.is_err()
        || mirror::mounted_devices(&pool.uuid)
            .iter()
            .all(|d| !readable(d))
}

#[test]
fn a_pool_is_lost_with_the_disk_it_cannot_do_without() {
    let lost = |role: &str, kind: &str, disks: &[&str]| {
        let vdev = PoolVdev {
            role: role.into(),
            kind: kind.into(),
            name: String::new(),
            disks: disks.iter().map(|d| d.to_string()).collect(),
        };
        cannot_do_without(&vdev, false, |disk| !disk.contains("gone"))
    };
    assert!(lost("data", "disk", &["/gone"]));
    assert!(!lost("cache", "disk", &["/gone"]));
    assert!(!lost("data", "mirror", &["/gone", "/a"]));
    assert!(lost("data", "mirror", &["/gone", "/gone2"]));
    assert!(!lost("data", "raidz1", &["/gone", "/a", "/b"]));
    assert!(lost("data", "raidz1", &["/gone", "/gone2", "/b"]));
    assert!(!lost("data", "mirror", &[]));
}

/// Reads where Btrfs keeps its first superblock, past the kernel's cache.
fn readable(device: &str) -> bool {
    #[repr(align(4096))]
    struct Block([u8; 4096]);
    let mut block = Box::new(Block([0; 4096]));
    std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(nix::libc::O_DIRECT)
        .open(Path::new("/dev").join(device))
        .and_then(|disk| disk.read_exact_at(&mut block.0, 64 << 10))
        .is_ok()
}
