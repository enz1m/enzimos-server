//! What an open connection may do without asking again. Samba looks at a page
//! that only the service can write, and the service confirms edits in groups,
//! once everything in them is on the disks.
use super::super::{Result, Store, invalid, require, unavailable};
use super::channel::{Channel, Refusal, Worker};
use super::cohort::Cohort;
use super::request::Request;
use rustix::event::{EventfdFlags, PollFd, PollFlags, Timespec, eventfd, poll};
use rustix::io::Errno;
use rustix::mm::{MapFlags, ProtFlags, mmap, munmap};
use std::fs::File;
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicU64, Ordering::SeqCst};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, Weak};
use std::time::{Duration, Instant};

const OPEN: u64 = 0;
const PAUSED: u64 = 1;
const WITHDRAWN: u64 = 2;
/// A permit ends by itself if the service stops looking after it.
const VALID: Duration = Duration::from_secs(5);
/// How long Samba may take to leave an edit after its permit ended.
const LEAVE: Duration = Duration::from_secs(3);
const FULL_CHECK: Duration = Duration::from_secs(10);
/// The most that edits get between two changes that make them wait.
const GAP: Duration = Duration::from_millis(250);
/// An unused allowance goes back to the others after this.
const IDLE: Duration = Duration::from_secs(5);
const MIB: u64 = 1 << 20;

/// Three counters in memory shared with one Samba process.
struct Page(std::ptr::NonNull<AtomicU64>);

#[allow(unsafe_code, reason = "The mapping holds only atomics")]
// SAFETY: The page is reached only through atomics and unmapped by its owner.
unsafe impl Send for Page {}
#[allow(unsafe_code, reason = "The mapping holds only atomics")]
// SAFETY: As above.
unsafe impl Sync for Page {}

const PAGE: usize = 4096;

impl Page {
    /// Samba can map a sealed page for reading only.
    #[allow(unsafe_code, reason = "Memory shared with Samba is mapped by hand")]
    fn new(sealed: bool) -> Result<(Self, OwnedFd)> {
        use rustix::fs::{MemfdFlags, SealFlags, fcntl_add_seals, ftruncate, memfd_create};
        let fd = memfd_create(
            "smart-permit",
            MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING,
        )
        .map_err(unavailable)?;
        ftruncate(&fd, PAGE as u64).map_err(unavailable)?;
        // SAFETY: A new shared mapping of a whole memfd page at an address the
        // kernel picks. It aliases no Rust object.
        let at = unsafe {
            mmap(
                std::ptr::null_mut(),
                PAGE,
                ProtFlags::READ | ProtFlags::WRITE,
                MapFlags::SHARED,
                &fd,
                0,
            )
        }
        .map_err(unavailable)?;
        let page =
            Self(std::ptr::NonNull::new(at.cast()).ok_or_else(|| unavailable("empty mapping"))?);
        let mut seals = SealFlags::SHRINK | SealFlags::GROW;
        if sealed {
            seals |= SealFlags::FUTURE_WRITE;
        }
        fcntl_add_seals(&fd, seals | SealFlags::SEAL).map_err(unavailable)?;
        Ok((page, fd))
    }

    #[allow(unsafe_code, reason = "Memory shared with Samba is mapped by hand")]
    fn word(&self, i: usize) -> &AtomicU64 {
        assert!(i < PAGE / 8);
        // SAFETY: The aligned index is inside the live page, which cannot
        // shrink, and both sides use only atomics.
        unsafe { self.0.add(i).as_ref() }
    }
}

impl Drop for Page {
    #[allow(unsafe_code, reason = "Memory shared with Samba is mapped by hand")]
    fn drop(&mut self) {
        // SAFETY: This owner mapped exactly this page, and every reference to
        // it borrows the owner.
        let _ = unsafe { munmap(self.0.as_ptr().cast(), PAGE) };
    }
}

fn monotonic(after: Duration) -> u64 {
    let now = rustix::time::clock_gettime(rustix::time::ClockId::Monotonic);
    (now.tv_sec as u64 * 1_000_000_000 + now.tv_nsec as u64).saturating_add(after.as_nanos() as u64)
}

pub(super) struct Permit {
    request: Request,
    binding: (String, u64),
    edit: bool,
    stream: UnixStream,
    worker: Worker,
    control: Page,
    usage: Page,
    seen: Mutex<Seen>,
}

struct Seen {
    used: Instant,
    ended: Option<Instant>,
}

impl Permit {
    fn state(&self) -> &AtomicU64 {
        self.control.word(0)
    }
    fn expiry(&self) -> &AtomicU64 {
        self.control.word(1)
    }
    fn allowance(&self) -> &AtomicU64 {
        self.control.word(2)
    }
    fn running(&self) -> bool {
        self.usage.word(0).load(SeqCst) != 0
    }
    fn withdrawn(&self) -> bool {
        self.state().load(SeqCst) == WITHDRAWN
    }
    fn seen(&self) -> MutexGuard<'_, Seen> {
        self.seen.lock().unwrap_or_else(|e| e.into_inner())
    }
    fn renew(&self) {
        self.expiry().store(monotonic(VALID), SeqCst);
    }
    /// Never blocks. Samba closes the connection once it noticed.
    fn withdraw(&self) {
        if self.state().swap(WITHDRAWN, SeqCst) != WITHDRAWN {
            self.allowance().store(0, SeqCst);
            self.seen().ended = Some(Instant::now());
            self.answer(b'W');
        }
    }
    fn answer(&self, c: u8) {
        // A full or closed socket ends the connection on its own.
        let _ = rustix::net::send(
            &self.stream,
            &[c],
            rustix::net::SendFlags::NOSIGNAL | rustix::net::SendFlags::DONTWAIT,
        );
    }
}

/// Room checked ahead, counted in steps of 4 MiB of metadata and 128 KiB of
/// data. `budget::reserve` charges an edit three steps and one more for each
/// 128 KiB. Some of it is set aside for what is written until the next check.
struct Room {
    then: super::recent::Free,
    each: u64,
    slots: usize,
    spare: (u64, u64),
}

const ROOMS: [(u64, usize, (u64, u64)); 4] = [
    (128, 8, (4096 * MIB, 512 * MIB)),
    (128, 4, (1024 * MIB, 512 * MIB)),
    (32, 4, (1024 * MIB, 512 * MIB)),
    (32, 1, (256 * MIB, 128 * MIB)),
];

#[derive(Default)]
struct Inner {
    list: Vec<Arc<Permit>>,
    opening: Vec<Channel>,
    asking: Vec<Arc<Permit>>,
    served: bool,
    withdrawn: bool,
    /// How many operations keep the edits waiting.
    holders: u32,
    paused: Option<Instant>,
    /// Edits that waited go first until then.
    next_pause: Option<Instant>,
    /// The records changed while they waited.
    stale: bool,
    suspected: bool,
    room: Option<Room>,
    /// Allowances that nobody holds any more but whose edits may not show yet.
    returned: Vec<u64>,
    full: Option<Instant>,
    home: Option<Home>,
    due: Option<Instant>,
}

impl Inner {
    fn paused(&self) -> bool {
        self.holders > 0 || self.stale
    }
    fn show_pause(&self) {
        let (from, to) = if self.paused() {
            (OPEN, PAUSED)
        } else {
            (PAUSED, OPEN)
        };
        for p in &self.list {
            let _ = p.state().compare_exchange(from, to, SeqCst, SeqCst);
        }
    }
}

/// The open root of a home, which remembers write errors. The kernel tells an
/// open file only once about each, so all barriers share what they learned.
struct Root {
    dir: File,
    failed: Mutex<bool>,
}

impl Root {
    fn open(path: &str) -> Result<Self> {
        Ok(Self {
            dir: File::open(path).map_err(unavailable)?,
            failed: Mutex::new(false),
        })
    }
    fn sync(&self) -> Result<()> {
        let mut failed = self.failed.lock().unwrap_or_else(|e| e.into_inner());
        if !*failed && rustix::fs::syncfs(&self.dir).is_ok() {
            return Ok(());
        }
        *failed = true;
        Err(unavailable("the disks reported a write error"))
    }
}

/// The mounted filesystem as last verified.
#[derive(Clone)]
struct Home {
    changes: u64,
    root: Arc<Root>,
    path: String,
    dev: u64,
    mirrors: super::recent::Mirrors,
    layout: Arc<super::super::Layout>,
}

pub(super) struct Permits {
    inner: Mutex<Inner>,
    commit: OwnedFd,
    keep: OwnedFd,
}

fn signal() -> OwnedFd {
    eventfd(0, EventfdFlags::CLOEXEC | EventfdFlags::NONBLOCK).expect("event descriptor")
}
fn wake(fd: &OwnedFd) {
    let _ = rustix::io::write(fd, &1u64.to_ne_bytes());
}
fn drain(fd: &OwnedFd) {
    let _ = rustix::io::read(fd, &mut [0u8; 8]);
}
fn wait(fds: &mut [PollFd<'_>], time: Duration) {
    let _ = poll(
        fds,
        Some(&Timespec {
            tv_sec: time.as_secs() as _,
            tv_nsec: time.subsec_nanos() as _,
        }),
    );
}

static HOMES: LazyLock<Mutex<Vec<Weak<Permits>>>> = LazyLock::new(Default::default);

fn homes() -> Vec<Arc<Permits>> {
    let mut all = HOMES.lock().unwrap_or_else(|e| e.into_inner());
    all.retain(|p| p.strong_count() > 0);
    all.iter().filter_map(Weak::upgrade).collect()
}

impl Permits {
    pub(super) fn new() -> Arc<Self> {
        let permits = Arc::new(Self {
            inner: Mutex::default(),
            commit: signal(),
            keep: signal(),
        });
        HOMES
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(Arc::downgrade(&permits));
        permits
    }

    fn inner(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(super) fn withdraw(&self) {
        let mut inner = self.inner();
        inner.withdrawn = true;
        inner.list.iter().for_each(|p| p.withdraw());
        // An open root would keep the home mounted.
        let home = inner.home.take();
        drop(inner);
        drop(home);
        wake(&self.keep);
    }

    pub(super) fn withdraw_folder(&self, folder: &str) {
        self.withdraw_where(|p| p.request.folder == folder);
    }

    fn withdraw_where(&self, ended: impl Fn(&Permit) -> bool) {
        let mut any = false;
        for p in &self.inner().list {
            if ended(p) {
                p.withdraw();
                any = true;
            }
        }
        if any {
            wake(&self.keep);
        }
    }

    /// Later edits wait in Samba until `resume`. True once none is running.
    pub(super) fn pause(&self, limit: Duration) -> bool {
        // Changes that follow each other closely must not add up to more than
        // clients wait for a save.
        while let Some(rest) = self.gap() {
            std::thread::sleep(rest);
        }
        let list = {
            let mut inner = self.inner();
            inner.paused.get_or_insert_with(Instant::now);
            inner.holders += 1;
            inner.show_pause();
            inner.list.clone()
        };
        let end = Instant::now() + limit;
        loop {
            // A connection that is gone cannot finish counting.
            let gone = |p: &Arc<Permit>| !self.inner().list.iter().any(|o| Arc::ptr_eq(o, p));
            if list.iter().all(|p| !p.running() || gone(p)) {
                return true;
            }
            if Instant::now() > end {
                return false;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn gap(&self) -> Option<Duration> {
        let inner = self.inner();
        let next = inner.next_pause.filter(|_| !inner.list.is_empty())?;
        let rest = next.saturating_duration_since(Instant::now());
        (inner.holders == 0 && !rest.is_zero()).then_some(rest)
    }

    pub(super) fn resume(&self) {
        let mut inner = self.inner();
        inner.holders = inner.holders.saturating_sub(1);
        if inner.holders == 0
            && let Some(since) = inner.paused.take()
        {
            inner.next_pause = Some(Instant::now() + (since.elapsed() / 2).min(GAP));
        }
        inner.show_pause();
    }

    /// Every Samba process that held a permit here has let go of it, or is
    /// killed.
    pub(super) fn stop(&self) -> Result<()> {
        self.withdraw();
        let end = Instant::now() + LEAVE;
        loop {
            let left = self.inner().list.clone();
            if left.is_empty() {
                return Ok(());
            }
            if Instant::now() > end {
                for p in &left {
                    p.worker.terminate()?;
                }
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// What the edits in progress may take at most, as metadata and data.
    pub(super) fn outstanding(&self) -> (u64, u64) {
        let inner = self.inner();
        let held = inner.list.iter().map(|p| p.allowance().load(SeqCst));
        let steps: u64 = held.chain(inner.returned.iter().copied()).sum();
        (steps * 4 * MIB, steps * (128 << 10))
    }

    /// Run the full check now.
    pub(super) fn suspect(&self) {
        self.inner().suspected = true;
        wake(&self.keep);
    }
}

/// Runs the full check as soon as the kernel reports something about a disk.
pub(super) fn listen() -> Result<()> {
    use rustix::net::{AddressFamily, RecvFlags, SocketFlags, SocketType, bind, netlink, recv};
    let events = rustix::net::socket_with(
        AddressFamily::NETLINK,
        SocketType::DGRAM,
        SocketFlags::CLOEXEC,
        Some(netlink::KOBJECT_UEVENT),
    )
    .map_err(unavailable)?;
    bind(&events, &netlink::SocketAddrNetlink::new(0, 1)).map_err(unavailable)?;
    std::thread::Builder::new()
        .name("smart-events".into())
        .spawn(move || {
            let mut buf = [0u8; 8192];
            loop {
                match recv(&events, &mut buf, RecvFlags::empty()) {
                    Ok((n, _)) if !disk_event(&buf[..n]) => continue,
                    // Overrun means that events were missed.
                    Ok(_) | Err(Errno::NOBUFS) => {}
                    Err(Errno::INTR) => continue,
                    Err(e) => return tracing::error!(%e, "disk events unavailable"),
                }
                homes().iter().for_each(|h| h.suspect());
                if let Err(e) = super::cohort::mount().and_then(super::super::activation::watch) {
                    tracing::warn!(%e, "Smart loss check incomplete");
                }
                // One look covers a burst of events.
                std::thread::sleep(Duration::from_secs(1));
                while recv(&events, &mut buf, RecvFlags::DONTWAIT).is_ok() {}
                homes().iter().for_each(|h| h.suspect());
            }
        })
        .map(drop)
        .map_err(unavailable)
}

/// A disk went away or reports a change of its state.
fn disk_event(message: &[u8]) -> bool {
    let has = |field: &[u8]| message.split(|c| *c == 0).any(|f| f == field);
    has(b"SUBSYSTEM=block")
        && (has(b"ACTION=remove") || has(b"ACTION=offline") || has(b"ACTION=change"))
}

pub(in super::super) fn withdraw_folder(folder: &str) {
    homes().iter().for_each(|h| h.withdraw_folder(folder));
}

/// Ends the permits of everybody who is not in this list any more.
pub(in super::super) fn withdraw_others(
    folder: &str,
    users: &std::collections::BTreeMap<String, String>,
) {
    homes().iter().for_each(|h| {
        h.withdraw_where(|p| p.request.folder == folder && !users.contains_key(&p.binding.0));
    });
}

/// No edit runs while this is held. Copies wait and then go on, unless the
/// records changed in a way that ends their permits.
pub(in super::super) struct Quiet {
    homes: Vec<Arc<Permits>>,
    changes: AtomicU64,
}

pub(in super::super) fn quiet(limit: Duration) -> Result<Quiet> {
    let mut quiet = Quiet {
        homes: Vec::new(),
        changes: super::super::journal::changes().into(),
    };
    let end = Instant::now() + limit;
    for h in homes() {
        let still = h.pause(end.saturating_duration_since(Instant::now()));
        quiet.homes.push(h);
        require_quiet(still)?;
    }
    Ok(quiet)
}

impl Quiet {
    /// The change just made, the only one since `before`, ends no permit.
    pub(in super::super) fn accept(&self, before: u64) {
        if super::super::journal::changes() == before + 1 {
            let _ = self
                .changes
                .compare_exchange(before, before + 1, SeqCst, SeqCst);
        }
    }
}

fn require_quiet(quiet: bool) -> Result<()> {
    if quiet {
        Ok(())
    } else {
        Err(unavailable("Smart storage is busy. Try again shortly."))
    }
}

impl Drop for Quiet {
    fn drop(&mut self) {
        let same = self.changes.load(SeqCst) == super::super::journal::changes();
        for h in &self.homes {
            if !same {
                // The full check lets the edits go on.
                h.inner().stale = true;
                wake(&h.keep);
            }
            h.resume();
        }
    }
}

impl Cohort {
    /// Takes a connection that wants to stay open.
    pub(super) fn open_permit(self: &Arc<Self>, client: Channel) {
        let permits = &self.permits;
        let start = {
            let mut inner = permits.inner();
            inner.opening.push(client);
            !std::mem::replace(&mut inner.served, true)
        };
        if start {
            for (name, run) in [
                ("smart-commit", Self::commit as fn(&Arc<Self>)),
                ("smart-keep", Self::keep),
            ] {
                let cohort = self.clone();
                if let Err(e) = std::thread::Builder::new()
                    .name(name.into())
                    .spawn(move || run(&cohort))
                {
                    tracing::error!(%e, "Smart writers cannot be served");
                    permits.withdraw();
                }
            }
        }
        wake(&permits.keep);
    }

    /// Answers the connections of this home until the last one is closed.
    fn commit(self: &Arc<Self>) {
        let permits = &self.permits;
        loop {
            let list = {
                let inner = permits.inner();
                if !inner.served {
                    return;
                }
                inner.list.clone()
            };
            let ready: Vec<bool> = {
                let mut fds = vec![PollFd::new(&permits.commit, PollFlags::IN)];
                fds.extend(list.iter().map(|p| PollFd::new(&p.stream, PollFlags::IN)));
                wait(&mut fds, Duration::from_secs(1));
                fds[1..].iter().map(|f| !f.revents().is_empty()).collect()
            };
            drain(&permits.commit);
            let mut group = Vec::new();
            for p in list.iter().zip(ready).filter_map(|(p, r)| r.then_some(p)) {
                let mut buf = [0u8; 16];
                match rustix::net::recv(&p.stream, &mut buf, rustix::net::RecvFlags::DONTWAIT) {
                    Err(Errno::AGAIN | Errno::INTR) => {}
                    Ok((n, _)) if n > 0 && buf[..n].iter().all(|c| b"SM".contains(c)) => {
                        p.seen().used = Instant::now();
                        if buf[..n].contains(&b'M') {
                            self.asked(p);
                        }
                        if buf[..n].contains(&b'S') {
                            group.push(p);
                        }
                    }
                    _ => {
                        let mut inner = permits.inner();
                        inner.list.retain(|o| !Arc::ptr_eq(o, p));
                        wake(&permits.keep);
                    }
                }
            }
            if group.is_empty() {
                continue;
            }
            let home = permits.inner().home.clone();
            let mut synced = home.is_none();
            let mut calm = false;
            let result = home
                .ok_or_else(|| invalid("writer home not verified"))
                .and_then(|h| {
                    h.root.sync()?;
                    synced = true;
                    self.calm(&h)?;
                    calm = true;
                    h.mirrors.unchanged()
                });
            match result {
                Ok(()) => {
                    for p in group {
                        // Looked at a moment ago, however long the disks took.
                        if !p.withdrawn() {
                            p.renew();
                        }
                        p.answer(if p.withdrawn() { b'E' } else { b'V' });
                    }
                    self.spent();
                }
                Err(e) => {
                    // The kernel can report an error only once. Never sync
                    // again to confirm these edits.
                    tracing::warn!(pool = %self.revision.pool, area = %self.area, %e, "Smart edits not confirmed");
                    // A failed sync counts even while the home is being closed.
                    if calm {
                        self.check_again();
                    } else if !synced {
                        self.trouble(true);
                    } else if !permits.inner().withdrawn {
                        self.trouble(false);
                    }
                    group.iter().for_each(|p| p.answer(b'E'));
                }
            }
        }
    }

    /// Only what the kernel holds in memory, so that it can be asked after
    /// every barrier.
    fn calm(&self, home: &Home) -> Result<()> {
        require(
            super::recent::intact(&home.root.dir)? == home.dev,
            "writer home was mounted again",
        )?;
        home.layout
            .parity_sets
            .iter()
            .filter(|s| s.fs_uuid == self.area)
            .try_for_each(|s| super::super::parity::protected_now(&self.revision.pool, s))
    }

    /// Stop every edit at once. The next owner of the home checks it fully.
    /// `fault` if writing failed.
    fn trouble(&self, fault: bool) {
        self.stop(Some(fault));
    }

    /// The same for a mirror that lost or regained a side. The data is safe,
    /// and it says nothing about the parity of the hard disks.
    fn check_again(&self) {
        if !self.permits.inner().withdrawn {
            self.stop(None);
        }
    }

    fn stop(&self, trouble: Option<bool>) {
        super::cohort::fence_home(&self.revision.pool, &self.area);
        let pool = self.revision.pool.clone();
        let area = self.area.clone();
        let check = move || {
            let mount = super::cohort::mount()?;
            let journal = super::super::journal::Journal::pin(mount.clone(), false)?;
            if let Some(fault) = trouble {
                super::super::parity::session::fault_by_fs(&journal, &pool, &area, fault)?;
            } else {
                super::super::readiness::refresh_soon(&mount);
            }
            super::super::activation::watch(mount)
        };
        let started = std::thread::Builder::new()
            .name("smart-fault".into())
            .spawn(move || {
                if let Err(e) = check() {
                    tracing::warn!(%e, "Smart fault check incomplete");
                }
            });
        if let Err(e) = started {
            tracing::error!(%e, "Smart fault check not started");
        }
    }

    fn free(&self, home: &Home) -> Result<super::recent::Free> {
        super::recent::free(&home.path, &self.area)
    }

    /// Hand out an allowance from room that was checked before.
    fn asked(&self, p: &Arc<Permit>) {
        let permits = &self.permits;
        let mut inner = permits.inner();
        if p.withdrawn() {
            return p.answer(b'D');
        }
        p.renew();
        if p.edit && p.allowance().load(SeqCst) == 0 {
            if inner
                .full
                .is_some_and(|t| t.elapsed() < Duration::from_secs(2))
            {
                return p.answer(b'T');
            }
            let taken = inner
                .list
                .iter()
                .filter(|o| o.allowance().load(SeqCst) != 0)
                .count()
                + inner.returned.len();
            let Some(room) = &inner.room else {
                inner.asking.push(p.clone());
                return wake(&permits.keep);
            };
            if taken >= room.slots {
                return p.answer(b'T');
            }
            p.allowance().store(room.each, SeqCst);
        }
        p.answer(if p.edit { b'A' } else { b'T' });
    }

    /// Look at what the last edits took, and check for more room in time.
    fn spent(&self) {
        let mut inner = self.permits.inner();
        let (Some(home), Some(room)) = (&inner.home, &inner.room) else {
            return;
        };
        let used = self.free(home).map(|now| room.then.spent(&now));
        let (all, half) = used.map_or((true, true), |(data, metadata)| {
            let (d, m) = room.spare;
            (data > d || metadata > m, data > d / 2 || metadata > m / 2)
        });
        if all {
            inner.room = None;
            inner
                .list
                .iter()
                .for_each(|p| p.allowance().store(0, SeqCst));
        }
        if half {
            drop(inner);
            wake(&self.permits.keep);
        }
    }

    /// Looks after the permits of this home: opens, renews and ends them.
    fn keep(self: &Arc<Self>) {
        let permits = &self.permits;
        let mut idle = Instant::now();
        loop {
            wait(
                &mut [PollFd::new(&permits.keep, PollFlags::IN)],
                Duration::from_secs(1),
            );
            drain(&permits.keep);
            let (list, opening) = {
                let mut inner = permits.inner();
                (inner.list.clone(), std::mem::take(&mut inner.opening))
            };
            for p in &list {
                let ended = p.seen().ended;
                if ended.is_some_and(|t| t.elapsed() > LEAVE)
                    && let Err(e) = p.worker.terminate()
                {
                    tracing::error!(pool = %self.revision.pool, %e, "Samba still holds an ended permit");
                }
            }
            if !list.is_empty() || !opening.is_empty() {
                idle = Instant::now();
            } else if idle.elapsed() > Duration::from_secs(60) || permits.inner().withdrawn {
                let mut inner = permits.inner();
                if inner.list.is_empty() && inner.opening.is_empty() {
                    inner.served = false;
                    inner.home = None;
                    inner.stale = false;
                    wake(&permits.commit);
                    return;
                }
            }
            for client in opening {
                self.admit(client);
            }
            self.renew_all();
            if let Err(e) = self.look() {
                tracing::warn!(pool = %self.revision.pool, area = %self.area, %e, "Smart home not checked");
            }
        }
    }

    fn renew_all(&self) {
        let (list, home) = {
            let inner = self.permits.inner();
            if inner.withdrawn {
                return;
            }
            (inner.list.clone(), inner.home.clone())
        };
        let Some(home) = home.filter(|_| !list.is_empty()) else {
            return;
        };
        if let Err(e) = self.calm(&home) {
            if self.permits.inner().withdrawn {
                return;
            }
            tracing::warn!(pool = %self.revision.pool, area = %self.area, %e, "Smart edits stopped");
            return self.trouble(false);
        }
        if let Err(e) = home.mirrors.unchanged() {
            tracing::warn!(pool = %self.revision.pool, area = %self.area, %e, "Smart edits stopped");
            return self.check_again();
        }
        let mut inner = self.permits.inner();
        for p in &list {
            if !p.withdrawn() {
                p.renew();
            }
            let idle = p.seen().used.elapsed() > IDLE;
            let had = p.allowance().load(SeqCst);
            if idle && had != 0 {
                p.allowance().store(0, SeqCst);
                if p.running() {
                    p.allowance().store(had, SeqCst);
                } else {
                    inner.returned.push(had);
                }
            }
        }
        if inner.returned.is_empty() {
            return;
        }
        drop(inner);
        // New files that are still empty can wait for a barrier in Samba. What
        // they took must show before others may use the rest.
        match home.root.sync() {
            Ok(()) => self.permits.inner().returned.clear(),
            Err(e) => {
                tracing::warn!(pool = %self.revision.pool, area = %self.area, %e, "Smart edits stopped");
                self.trouble(true);
            }
        }
    }

    fn admit(self: &Arc<Self>, client: Channel) {
        let opened = (|| {
            let mut store = Store::for_permits(super::cohort::mount()?)?;
            let request = client.request().clone();
            let binding = self.authorize(&store, &request)?;
            let edit = self
                .authorize(&store, &request.editing())
                .is_ok_and(|b| b == binding);
            self.look_at(&store)?;
            if edit && self.permits.inner().room.is_none() {
                self.make_room(&mut store)?;
            }
            let ((control, a), (usage, b)) = (Page::new(true)?, Page::new(false)?);
            let mut inner = self.permits.inner();
            require(
                !inner.withdrawn && !super::cohort::stopping(),
                "writers are closed",
            )?;
            let permit = Permit {
                worker: client.worker()?,
                stream: client.stream()?,
                request,
                binding,
                edit,
                control,
                usage,
                seen: Mutex::new(Seen {
                    used: Instant::now(),
                    ended: None,
                }),
            };
            permit.renew();
            if inner.paused() {
                permit.state().store(PAUSED, SeqCst);
            }
            client.hand_over(&[a.as_fd(), b.as_fd()])?;
            inner.list.push(Arc::new(permit));
            wake(&self.permits.commit);
            Ok::<_, crate::operation::Refusal>(())
        })();
        if let Err(e) = opened {
            let mut inner = self.permits.inner();
            if !inner.withdrawn && client.wait_for_disk(&e) {
                return inner.opening.push(client);
            }
            drop(inner);
            tracing::warn!(pool = %self.revision.pool, folder = %client.request().folder, %e, "Smart SMB permit refused");
            let busy = e.0 == "storage-state-unavailable" || super::super::parity::pending(&e);
            let _ = client.refuse(if busy { Refusal::Busy } else { Refusal::Denied });
        }
    }

    /// Verify the home and remember what the quick checks compare against.
    fn look_at(&self, store: &Store) -> Result<()> {
        let changes = super::super::journal::changes();
        if self
            .permits
            .inner()
            .home
            .as_ref()
            .is_some_and(|h| h.changes == changes)
        {
            return Ok(());
        }
        self.verified(store, changes)
    }

    fn verified(&self, store: &Store, changes: u64) -> Result<()> {
        let (layout, mirrors) = self.check_all(store)?;
        let path = super::home_mount_path(&self.revision.pool, &layout, &self.area)?;
        let mut inner = self.permits.inner();
        require(!inner.withdrawn, "writers are closed")?;
        // Keep the open root. Another one would forget earlier write errors.
        let root = match &inner.home {
            Some(h) if h.path == path => h.root.clone(),
            _ => Arc::new(Root::open(&path)?),
        };
        inner.home = Some(Home {
            changes,
            dev: super::recent::intact(&root.dir)?,
            root,
            path,
            mirrors,
            layout: layout.into(),
        });
        inner.due = Some(Instant::now() + FULL_CHECK);
        Ok(())
    }

    /// The full check, after any change of the records and while people save.
    fn look(self: &Arc<Self>) -> Result<()> {
        let permits = &self.permits;
        let changes = super::super::journal::changes();
        let (list, asking, check, room) = {
            let mut inner = permits.inner();
            let asking = std::mem::take(&mut inner.asking);
            if inner.withdrawn {
                asking.iter().for_each(|p| p.answer(b'D'));
                return Ok(());
            }
            let busy = inner
                .list
                .iter()
                .any(|p| p.seen().used.elapsed() < FULL_CHECK);
            let changed = std::mem::take(&mut inner.suspected)
                || inner.stale
                || inner.home.as_ref().is_none_or(|h| h.changes != changes);
            let due = inner.due.is_some_and(|t| t <= Instant::now());
            let low = inner
                .room
                .as_ref()
                .zip(inner.home.as_ref())
                .is_some_and(|(r, h)| {
                    self.free(h).map_or(true, |now| {
                        let (d, m) = r.then.spent(&now);
                        d > r.spare.0 / 2 || m > r.spare.1 / 2
                    })
                });
            (
                inner.list.clone(),
                asking,
                !inner.list.is_empty() && (changed || (busy && due)),
                low,
            )
        };
        if !check && asking.is_empty() && !room {
            return Ok(());
        }
        let result = (|| {
            let mut store = Store::for_permits(super::cohort::mount()?)?;
            if check {
                self.verified(&store, super::super::journal::changes())
                    .inspect_err(|e| {
                        // Whoever closed the home during the check looks at
                        // the disks again.
                        if !super::super::parity::pending(e) && !permits.inner().withdrawn {
                            self.trouble(false);
                        }
                    })?;
                for p in &list {
                    let kept = self.authorize(&store, &p.request);
                    if !p.withdrawn() && !kept.is_ok_and(|b| b == p.binding) {
                        tracing::warn!(pool = %self.revision.pool, folder = %p.request.folder, "Smart SMB permit ended");
                        p.withdraw();
                    }
                }
            }
            if !asking.is_empty() || room {
                self.make_room(&mut store)?;
            }
            if check {
                let mut inner = permits.inner();
                inner.stale = false;
                inner.show_pause();
            }
            Ok(())
        })();
        if result.is_err() {
            permits.inner().full = Some(Instant::now());
        }
        asking.iter().for_each(|p| self.asked(p));
        result
    }

    /// Find out how much the edits may take ahead of the next check.
    fn make_room(&self, store: &mut Store) -> Result<()> {
        use super::{Capacity, budget};
        let pool = &self.revision.pool;
        let none = Default::default();
        let mut layout = self.validate(store)?;
        let used = {
            let inner = self.permits.inner();
            let now = inner.home.as_ref().and_then(|h| self.free(h).ok());
            inner
                .room
                .as_ref()
                .zip(now)
                .map_or(0, |(r, now)| r.then.spent(&now).0)
        };
        let preferred = self.watermark(used)?;
        let smallest = budget::Charge {
            data: MIB,
            metadata: 16 * MIB,
            allocate: true,
            deletes: false,
        };
        let small =
            budget::checked_assess(store, pool, &layout, &self.area, smallest, preferred, &none)?;
        if let Capacity::Grow(delta) = small {
            layout = self.extend(store, &layout, delta, &none)?;
        }
        let path = super::home_mount_path(pool, &layout, &self.area)?;
        let then = super::recent::free(&path, &self.area)?;
        for (each, slots, spare) in ROOMS {
            let steps = each * slots as u64;
            let charge = budget::Charge {
                data: steps * (128 << 10) + spare.0,
                metadata: steps * 4 * MIB + spare.1,
                allocate: true,
                deletes: false,
            };
            if budget::checked_assess(store, pool, &layout, &self.area, charge, 0, &none)?
                == Capacity::Ready
            {
                let mut inner = self.permits.inner();
                inner.full = None;
                let had = inner.room.as_ref().map(|r| (r.each, r.slots));
                if had.is_some_and(|h| h != (each, slots)) {
                    inner
                        .list
                        .iter()
                        .for_each(|p| p.allowance().store(0, SeqCst));
                }
                inner.room = Some(Room {
                    then,
                    each,
                    slots,
                    spare,
                });
                return Ok(());
            }
        }
        let mut inner = self.permits.inner();
        inner.room = None;
        inner
            .list
            .iter()
            .for_each(|p| p.allowance().store(0, SeqCst));
        inner.full = Some(Instant::now());
        Ok(())
    }
}

#[test]
#[allow(unsafe_code, reason = "Maps the page the way Samba does")]
fn samba_can_read_its_permit_but_never_write_it() {
    let map = |fd: &OwnedFd, prot| unsafe {
        // SAFETY: A new shared mapping of the memfd, unmapped right away.
        mmap(std::ptr::null_mut(), PAGE, prot, MapFlags::SHARED, fd, 0)
            .and_then(|at| munmap(at, PAGE))
    };
    let (_control, fd) = Page::new(true).unwrap();
    assert!(map(&fd, ProtFlags::READ).is_ok());
    assert!(map(&fd, ProtFlags::READ | ProtFlags::WRITE).is_err());
    let (_usage, fd) = Page::new(false).unwrap();
    assert!(map(&fd, ProtFlags::READ | ProtFlags::WRITE).is_ok());
}
