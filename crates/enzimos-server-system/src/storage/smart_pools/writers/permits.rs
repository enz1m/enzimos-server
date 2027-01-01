//! What an open connection may do without asking again. Samba looks at a page
//! that only the service can write, and the service confirms edits in groups,
//! once everything in them is on the disks.
use super::super::parity::session;
use super::super::{Result, Store, invalid, media, require, unavailable};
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
// Samba may admit more edits during PAUSED while writes are in flight.
// A missing authorization must block those edits too.
const CHECKING: u64 = 3;

fn transient(e: &crate::operation::Refusal) -> bool {
    super::super::parity::pending(e) || e.1 == super::super::BUSY
}
/// A permit ends by itself if the service stops looking after it.
const VALID: Duration = Duration::from_secs(5);
const RENEW: Duration = Duration::from_secs(1);
/// How long Samba may take to leave an edit after its permit ended.
const LEAVE: Duration = Duration::from_secs(3);
const FULL_CHECK: Duration = Duration::from_secs(10);
/// How long a full check that fails is repeated before the home is closed. A
/// disk that is being pulled can disturb what others read for half a minute.
const REPEAT: Duration = Duration::from_secs(60);
/// The most that edits get between two changes that make them wait.
const GAP: Duration = Duration::from_millis(250);
/// An unused allowance goes back to the others after this.
const IDLE: Duration = Duration::from_secs(5);
const MIB: u64 = 1 << 20;

/// A few counters in memory shared with one Samba process.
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
    share: Mutex<Option<Share>>,
}

struct Seen {
    used: Instant,
    /// Samba waits for an answer about its edits.
    asked: bool,
    ended: Option<Instant>,
    /// When somebody last waited for the disks here.
    flushed: Option<Instant>,
}

/// When to repeat a check that has failed for so long, if at all.
pub(in super::super) fn next_check(failing: Duration) -> Option<Duration> {
    let next = (failing / 2).clamp(Duration::from_secs(1), Duration::from_secs(5));
    (failing < REPEAT).then_some(next)
}

/// Steps held by all connections of this server together.
static GIVEN: AtomicU64 = AtomicU64::new(0);

/// How many there may be. Unconfirmed edits stay in memory.
fn total(memory_mib: u64) -> u64 {
    (memory_mib / 8).clamp(512, 1024) * 8
}

/// Room for edits that may not be on the disks yet, counted in steps of
/// 128 KiB of data and `metadata`.
struct Share {
    steps: u64,
    metadata: u64,
}

impl Share {
    fn new(steps: u64, metadata: u64, most: u64) -> Option<Self> {
        GIVEN
            .try_update(SeqCst, SeqCst, |all| {
                Some(all + steps).filter(|all| *all <= most)
            })
            .ok()?;
        Some(Self { steps, metadata })
    }
    /// What it may take at most, as metadata and data.
    fn charge(&self) -> (u64, u64) {
        (self.steps * self.metadata, self.steps * (128 << 10))
    }
}

impl Drop for Share {
    fn drop(&mut self) {
        GIVEN.fetch_sub(self.steps, SeqCst);
    }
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
    /// Whether Samba may bring a flushed file to the disks by itself. Several
    /// connections that flush are quicker with one barrier for all.
    fn lone(&self) -> &AtomicU64 {
        self.control.word(3)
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
    fn share(&self) -> MutexGuard<'_, Option<Share>> {
        self.share.lock().unwrap_or_else(|e| e.into_inner())
    }
    /// Its edits may still be in memory only.
    fn take_back(&self) -> Option<Share> {
        self.allowance().store(0, SeqCst);
        self.share().take()
    }
    /// The disks were quick, and this connection had to wait for them. Some
    /// is left for others.
    fn grow(&self, limit: u64) {
        let mut share = self.share();
        let Some(had) = share.as_mut().filter(|_| !self.withdrawn()) else {
            return;
        };
        let more = had.steps.min(limit.saturating_sub(had.steps));
        let most = total(super::super::ledger::host_memory_mib()) / 4 * 3;
        if more > 0
            && let Some(more) = Share::new(more, had.metadata, most)
        {
            had.steps += more.steps;
            std::mem::forget(more);
            self.allowance().store(had.steps, SeqCst);
        }
    }
    /// Returns what it had above `steps`.
    fn shrink(&self, steps: u64) -> Option<Share> {
        let mut share = self.share();
        let had = share.as_mut().filter(|s| s.steps > steps)?;
        self.allowance().store(steps, SeqCst);
        let rest = Share {
            steps: had.steps - steps,
            metadata: had.metadata,
        };
        had.steps = steps;
        Some(rest)
    }
    fn renew(&self) {
        self.expiry().store(monotonic(VALID), SeqCst);
    }
    /// Never blocks. Samba closes the connection once it noticed. `clean` if
    /// everything it edited is on the disks.
    fn withdraw(&self, clean: bool) {
        if self.state().swap(WITHDRAWN, SeqCst) != WITHDRAWN {
            self.allowance().store(0, SeqCst);
            self.seen().ended = Some(Instant::now());
            self.answer(if clean { b'C' } else { b'W' });
        }
    }
    fn answer(&self, c: u8) {
        let flags = rustix::net::SendFlags::NOSIGNAL | rustix::net::SendFlags::DONTWAIT;
        let sent = rustix::io::retry_on_intr(|| rustix::net::send(&self.stream, &[c], flags));
        if sent.is_err() {
            // Samba would wait for this answer for ever.
            let _ = self.stream.shutdown(std::net::Shutdown::Both);
        }
    }
}

// Room checked ahead for `all` 128 KiB steps (`each` initial, `most` max per connection; `budget::reserve` charges 3 + 1/128 KiB).
struct Room {
    then: super::recent::Free,
    each: u64,
    most: u64,
    all: u64,
    metadata: u64,
    spare: (u64, u64),
}

// [each, most, all, meta_per_step, reserved_data, reserved_meta]; larger batches amortize fixed barrier cost.
const ROOMS: [[u64; 6]; 5] = [
    [128, 4096, 8192, MIB / 2, 4096 * MIB, 512 * MIB],
    [128, 512, 4096, MIB, 4096 * MIB, 512 * MIB],
    [128, 128, 512, 4 * MIB, 1024 * MIB, 512 * MIB],
    [32, 32, 128, 4 * MIB, 1024 * MIB, 512 * MIB],
    [32, 32, 32, 4 * MIB, 256 * MIB, 128 * MIB],
];
/// Batches start small, grow below the first and shrink above the second to
/// what takes about the first, because a flush waits as long as a barrier.
const QUICK: Duration = Duration::from_secs(1);
const SLOW: Duration = Duration::from_secs(2);
/// With a disk missing or being rebuilt, or everything written twice, Parity
/// writes several times as much in many small pieces.
const PARITY_MOST: u64 = 512;
/// The same two while one connection saves and nobody waits.
const ALONE_QUICK: Duration = Duration::from_secs(2);
const ALONE_SLOW: Duration = Duration::from_millis(3500);
/// How long after someone else edited or waited for a barrier.
const COMPANY: Duration = Duration::from_secs(10);
/// A slow barrier also writes what came after it, so the ones that follow are
/// quick and say nothing about the disks.
const CALM: Duration = Duration::from_secs(30);

#[derive(Default)]
struct Inner {
    list: Vec<Arc<Permit>>,
    opening: Vec<(Channel, bool)>,
    asking: Vec<Arc<Permit>>,
    /// Those that wait for a barrier, and whether their batch was large.
    wanted: Vec<(Arc<Permit>, bool)>,
    served: bool,
    /// Counts how often serving began, so that earlier threads end.
    run: u64,
    withdrawn: bool,
    /// How many operations keep the edits waiting.
    holders: u32,
    paused: Option<Instant>,
    /// Edits that waited go first until then.
    next_pause: Option<Instant>,
    /// The records changed while they waited.
    stale: bool,
    suspected: bool,
    /// Retry on the existing keeper thread, without holding Store between tries.
    retry_at: Option<Instant>,
    /// When the full check began to fail, and when to repeat it.
    failing: Option<(Instant, Instant)>,
    /// The last slow barrier.
    slow: Option<Instant>,
    /// When a second connection edited, or someone waited for a barrier.
    company: Option<Instant>,
    room: Option<Room>,
    /// Shares that nobody holds any more but whose edits may not show yet.
    returned: Vec<Share>,
    /// A connection ended, and its last edits may not be on the disks.
    left: bool,
    syncing: bool,
    /// Everything edited is on the disks, and nobody edits until `resume`.
    clean: bool,
    full: Option<Instant>,
    home: Option<Home>,
    due: Option<Instant>,
}

impl Inner {
    fn edit_state(&self) -> u64 {
        if self.retry_at.is_some() {
            CHECKING
        } else if self.holders > 0 || self.stale {
            PAUSED
        } else {
            OPEN
        }
    }
    fn show_pause(&self) {
        let state = self.edit_state();
        for p in &self.list {
            let _ = p
                .state()
                .try_update(SeqCst, SeqCst, |old| (old != WITHDRAWN).then_some(state));
        }
    }
    fn alone(&self) -> bool {
        self.company.is_none_or(|t| t.elapsed() > COMPANY)
    }
    fn take_back_all(&mut self) {
        let all = self.list.iter().filter_map(|p| p.take_back());
        self.returned.extend(all);
    }
    fn shrink_all(&mut self, share: f64) {
        if let Some(room) = &self.room {
            let to = |p: &Permit| (p.allowance().load(SeqCst) as f64 * share) as u64;
            let rest = self
                .list
                .iter()
                .filter_map(|p| p.shrink(to(p).max(room.each)));
            self.returned.extend(rest);
        }
    }
}

// A spare can leave syncfs asleep in the kernel. Keep one process outside
// the service for this home while it is under repair.
struct Flusher {
    socket: UnixStream,
    child: std::process::Child,
}

impl Flusher {
    fn start(dir: &File) -> std::io::Result<Self> {
        let (socket, other) = UnixStream::pair()?;
        let child = std::process::Command::new("systemd-run")
            .args(["--scope", "--quiet", "--collect", "--"])
            .arg(std::env::current_exe()?)
            .arg("--sync-smart-root")
            .stdin(dir.try_clone()?)
            .stdout(OwnedFd::from(other))
            .spawn()?;
        Ok(Self { socket, child })
    }

    fn flush(&mut self) -> Option<bool> {
        use std::io::{Read, Write};
        let mut reply = [0];
        if self.socket.write_all(&[1]).is_ok()
            && self.socket.read_exact(&mut reply).is_ok()
            && reply == [super::super::SYNC_DONE]
        {
            return Some(true);
        }
        let _ = self.socket.shutdown(std::net::Shutdown::Both);
        (self.child.wait().ok()?.code()? == i32::from(super::super::SYNC_FAILED)).then_some(false)
    }
}

impl Drop for Flusher {
    fn drop(&mut self) {
        let _ = self.socket.shutdown(std::net::Shutdown::Both);
        let _ = self.child.wait();
    }
}

#[derive(Default)]
struct FlushState {
    helper: Option<Flusher>,
    failed: bool,
}

/// The open root of a home, which remembers write errors. The kernel tells an
/// open file only once about each, so all barriers share what they learned.
struct Root {
    dir: File,
    state: Mutex<FlushState>,
}

impl Root {
    fn open(path: &str) -> Result<Self> {
        Ok(Self {
            dir: File::open(path).map_err(unavailable)?,
            state: Mutex::default(),
        })
    }

    fn sync(&self, separate: bool) -> Result<()> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if !state.failed {
            if !separate {
                state.helper = None;
            } else if state.helper.is_none() {
                state.helper = Flusher::start(&self.dir).ok();
            }
            let result = state.helper.as_mut().and_then(Flusher::flush);
            if result.is_none() {
                state.helper = None;
            }
            if result.unwrap_or_else(|| rustix::fs::syncfs(&self.dir).is_ok()) {
                return Ok(());
            }
            state.failed = true;
        }
        Err(unavailable("the disks reported a write error"))
    }
}

impl Home {
    fn repairing(&self, pool: &str, area: &str) -> bool {
        super::super::pool_repairing(pool)
            && self
                .layout
                .parity_sets
                .iter()
                .any(|s| s.fs_uuid == area && !s.absent().is_empty())
    }

    /// Whether a Parity folder needs longer than others for the same data.
    fn slow_parity(&self, area: &str) -> bool {
        let mut sets = self.layout.parity_sets.iter();
        sets.any(|s| s.fs_uuid == area && (s.marks.is_none() || !s.absent().is_empty()))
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
    serve: OwnedFd,
    sync: OwnedFd,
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
            serve: signal(),
            sync: signal(),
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
        inner.list.iter().for_each(|p| p.withdraw(inner.clean));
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
        let mut inner = self.inner();
        for p in inner.list.clone() {
            if ended(&p) {
                p.withdraw(false);
                inner.returned.extend(p.take_back());
                any = true;
            }
        }
        drop(inner);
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

    /// Everything that was saved goes to the disks. Fails if some of it could
    /// not be written at any time since the home was opened.
    /// `slow` says nothing about them, only that a lost disk still holds it up.
    pub(super) fn sync(&self, pool: &str, area: &str) -> Result<()> {
        let Some(home) = self.inner().home.clone() else {
            return Ok(());
        };
        let root = home.root.clone();
        match home.layout.parity_sets.iter().find(|s| s.fs_uuid == area) {
            Some(set) => {
                let separate = home.repairing(pool, area);
                session::write_out(pool, set, media::PROMPT, move || root.sync(separate))
            }
            None => root.sync(false),
        }
    }

    /// Only after a `sync` during a pause.
    pub(super) fn set_clean(&self) {
        self.inner().clean = true;
    }

    pub(super) fn resume(&self) {
        let mut inner = self.inner();
        inner.clean = false;
        inner.holders = inner.holders.saturating_sub(1);
        if inner.holders == 0
            && let Some(since) = inner.paused.take()
        {
            inner.next_pause = Some(Instant::now() + (since.elapsed() / 2).min(GAP));
        }
        inner.show_pause();
    }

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

    pub(super) fn no_edits(&self) -> bool {
        self.inner.try_lock().is_ok_and(|i| {
            !i.syncing
                && !i.left
                && i.returned.is_empty()
                && i.opening.is_empty()
                && i.asking.is_empty()
                && i.wanted.is_empty()
                && i.list.iter().all(|p| {
                    !p.running()
                        && p.share.try_lock().is_ok_and(|s| s.is_none())
                        && p.seen
                            .try_lock()
                            .is_ok_and(|s| !s.asked && s.used.elapsed() > FULL_CHECK)
                })
        })
    }

    pub(super) fn outstanding(&self) -> (u64, u64) {
        let inner = self.inner();
        let held = inner.list.iter();
        held.filter_map(|p| p.share().as_ref().map(Share::charge))
            .chain(inner.returned.iter().map(Share::charge))
            .fold((0, 0), |all, one| (all.0 + one.0, all.1 + one.1))
    }

    /// Whether edits wait because the full check fails.
    pub(super) fn repeating(&self) -> bool {
        let inner = self.inner();
        inner.failing.is_some() && !inner.withdrawn
    }

    pub(super) fn checking(&self) -> bool {
        self.inner().retry_at.is_some()
    }

    fn retry_busy(&self, e: &crate::operation::Refusal) {
        if transient(e) {
            let mut inner = self.inner();
            inner.retry_at = Some(Instant::now() + RENEW);
            inner.show_pause();
        }
    }

    pub(super) fn clear_failing(&self) {
        if self.inner().failing.take().is_some() {
            wake(&self.keep);
        }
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
    let end = Instant::now() + limit;
    let mut patience = Duration::from_millis(1500);
    loop {
        let rest = end.saturating_duration_since(Instant::now());
        match quiet_once(patience.min(rest)) {
            // A client with several folders can wait in one of them for the
            // pause to end, and cannot finish its writes in the others before
            // that. So let the edits go on for a moment.
            Err(_) if patience < rest => patience *= 2,
            result => return result,
        }
    }
}

pub(in super::super) fn quiet_replacement(j: &super::super::jobs::Job) -> Result<Quiet> {
    let mut quiet = Quiet {
        homes: Vec::new(),
        changes: super::super::journal::changes().into(),
    };
    let end = Instant::now() + Duration::from_secs(3);
    for area in j.moving() {
        let c = Cohort::lookup_home(&j.pool, &area)
            .ok_or_else(|| invalid("the mirror writer stopped"))?;
        let still = c
            .permits
            .pause(end.saturating_duration_since(Instant::now()));
        quiet.homes.push(c.permits.clone());
        require_quiet(still)?;
        c.permits.sync(&j.pool, &area)?;
    }
    Ok(quiet)
}

fn quiet_once(limit: Duration) -> Result<Quiet> {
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
            inner.opening.push((client, true));
            let start = !std::mem::replace(&mut inner.served, true);
            inner.run += u64::from(start);
            start.then_some(inner.run)
        };
        if let Some(n) = start {
            for (name, run) in [
                ("smart-listen", Self::listen_all as fn(&Arc<Self>, u64)),
                ("smart-sync", Self::sync_home),
                ("smart-keep", Self::keep),
            ] {
                let cohort = self.clone();
                if let Err(e) = std::thread::Builder::new()
                    .name(name.into())
                    .spawn(move || run(&cohort, n))
                {
                    tracing::error!(%e, "Smart writers cannot be served");
                    permits.withdraw();
                }
            }
        }
        wake(&permits.keep);
    }

    /// Hears the connections of this home and renews their permits until the
    /// last one is closed. Never waits for the disks or for the records.
    fn listen_all(self: &Arc<Self>, run: u64) {
        let permits = &self.permits;
        let mut renewed = Instant::now();
        loop {
            let list = {
                let inner = permits.inner();
                if !inner.served || inner.run != run {
                    return;
                }
                inner.list.clone()
            };
            let ready: Vec<bool> = {
                let mut fds = vec![PollFd::new(&permits.serve, PollFlags::IN)];
                fds.extend(list.iter().map(|p| PollFd::new(&p.stream, PollFlags::IN)));
                wait(&mut fds, RENEW.saturating_sub(renewed.elapsed()));
                fds[1..].iter().map(|f| !f.revents().is_empty()).collect()
            };
            drain(&permits.serve);
            for p in list.iter().zip(ready).filter_map(|(p, r)| r.then_some(p)) {
                self.hear(p);
            }
            if renewed.elapsed() >= RENEW {
                self.renew_all();
                renewed = Instant::now();
            }
        }
    }

    fn hear(&self, p: &Arc<Permit>) {
        let mut buf = [0u8; 16];
        match rustix::net::recv(&p.stream, &mut buf, rustix::net::RecvFlags::DONTWAIT) {
            Err(Errno::AGAIN | Errno::INTR) => {}
            Ok((n, _)) if n > 0 && buf[..n].iter().all(|c| b"SLFMK".contains(c)) => {
                p.seen().used = Instant::now();
                self.meet(p, buf[..n].contains(&b'F'));
                if buf[..n].iter().any(|c| b"FK".contains(c)) {
                    self.flushing(p);
                }
                if buf[..n].contains(&b'M') {
                    self.asked(p);
                }
                for _ in buf[..n].iter().filter(|c| **c == b'K') {
                    self.file_synced(p);
                }
                // L if there was more to write than fits.
                let large = buf[..n].contains(&b'L');
                if large || buf[..n].iter().any(|c| b"SF".contains(c)) {
                    p.seen().asked = true;
                    self.permits.inner().wanted.push((p.clone(), large));
                    wake(&self.permits.sync);
                }
            }
            _ => {
                let mut inner = self.permits.inner();
                inner.list.retain(|o| !Arc::ptr_eq(o, p));
                inner.left = true;
                inner.returned.extend(p.take_back());
                wake(&self.permits.sync);
            }
        }
    }

    fn flushing(&self, p: &Arc<Permit>) {
        p.seen().flushed = Some(Instant::now());
        let inner = self.permits.inner();
        let recent = |o: &Arc<Permit>| o.seen().flushed.is_some_and(|t| t.elapsed() < COMPANY);
        let pool = &self.revision.pool;
        let whole = inner.home.as_ref().is_some_and(|h| {
            !h.layout.home_degraded(&self.area)
                && !super::super::pool_repairing(pool)
                && !super::home_has_attached_cache(&h.layout, &self.area)
        });
        let lone = whole && inner.list.iter().filter(|o| recent(o)).count() < 2;
        for o in &inner.list {
            o.lone().store(lone.into(), SeqCst);
        }
    }

    /// Samba brought one file to the disks by itself. Its flush counts once
    /// nothing is wrong with them.
    fn file_synced(&self, p: &Arc<Permit>) {
        let home = self.permits.inner().home.clone();
        let result = home
            .ok_or_else(|| invalid("writer home not verified"))
            .and_then(|h| {
                self.calm(&h)?;
                h.mirrors.unchanged()
            });
        if let Err(e) = &result {
            // The next renewal looks into it.
            tracing::warn!(pool = %self.revision.pool, area = %self.area, %e, "Smart file not confirmed");
        }
        let ok = result.is_ok() && !p.withdrawn();
        if ok {
            p.renew();
        }
        p.answer(if ok { b'K' } else { b'N' });
    }

    /// Whoever comes while somebody saves waits for what is in memory then, but
    /// not for another large batch.
    fn meet(&self, p: &Arc<Permit>, waits: bool) {
        let mut inner = self.permits.inner();
        let mut others = inner.list.iter().filter(|o| !Arc::ptr_eq(o, p));
        if !waits && !others.any(|o| o.seen().used.elapsed() < COMPANY) {
            return;
        }
        if inner.alone() {
            inner.shrink_all(0.0);
        }
        inner.company = Some(Instant::now());
    }

    /// Brings to the disks what was edited, for everybody who waits at once.
    fn sync_home(self: &Arc<Self>, run: u64) {
        let permits = &self.permits;
        loop {
            let (group, home, returned) = {
                let mut inner = permits.inner();
                if !inner.served || inner.run != run {
                    return;
                }
                let home = inner.home.clone();
                if home.is_none() && inner.withdrawn {
                    // Closing the home wrote it all.
                    inner.returned.clear();
                }
                let unsynced = inner.left || !inner.returned.is_empty();
                if inner.wanted.is_empty() && (home.is_none() || !unsynced) {
                    drop(inner);
                    wait(&mut [PollFd::new(&permits.sync, PollFlags::IN)], RENEW);
                    drain(&permits.sync);
                    continue;
                }
                inner.left = false;
                inner.syncing = true;
                let group = std::mem::take(&mut inner.wanted);
                (group, home, inner.returned.len())
            };
            let started = Instant::now();
            let mut took = Duration::ZERO;
            let slow_parity = (home.as_ref()).is_some_and(|h| h.slow_parity(&self.area));
            let healthy_parity = home.as_ref().is_some_and(|h| {
                h.layout.parity_sets.iter().any(|s| s.fs_uuid == self.area)
                    && !h.layout.home_degraded(&self.area)
                    && !super::super::pool_repairing(&self.revision.pool)
            });
            let mut synced = home.is_none();
            let mut calm = false;
            let result = home
                .ok_or_else(|| invalid("writer home not verified"))
                .and_then(|h| {
                    h.root.sync(h.repairing(&self.revision.pool, &self.area))?;
                    took = started.elapsed();
                    synced = true;
                    self.calm(&h)?;
                    calm = true;
                    h.mirrors.unchanged()
                });
            permits.inner().syncing = false;
            for (p, _) in &group {
                let mut seen = p.seen();
                seen.used = Instant::now();
                seen.asked = false;
            }
            match result {
                Ok(()) => {
                    {
                        // What these took shows now, so others may use it.
                        let mut inner = permits.inner();
                        let returned = returned.min(inner.returned.len());
                        inner.returned.drain(..returned);
                        let (quick, slow) = if inner.alone() {
                            (ALONE_QUICK, ALONE_SLOW)
                        } else {
                            (QUICK, SLOW)
                        };
                        if took > slow {
                            inner.slow = Some(Instant::now());
                            inner.shrink_all(quick.div_duration_f64(took));
                        } else if took < quick
                            && inner.slow.is_none_or(|t| t.elapsed() > CALM)
                            && let Some(room) = &inner.room
                        {
                            let most = if slow_parity {
                                room.most.min(PARITY_MOST)
                            } else {
                                room.most
                            };
                            // Skip the 256-step batch only for a lone Parity writer
                            // with the largest reservation and a quick first sync.
                            if healthy_parity
                                && inner.alone()
                                && most == ROOMS[0][1]
                                && inner.returned.is_empty()
                                && let [(p, true)] = group.as_slice()
                                && p.allowance().load(SeqCst) == 128
                                && inner
                                    .list
                                    .iter()
                                    .all(|o| Arc::ptr_eq(o, p) || o.share().is_none())
                            {
                                p.grow(256);
                            }
                            let large = group.iter().filter(|(_, large)| *large);
                            large.for_each(|(p, _)| p.grow(most));
                        }
                    }
                    for (p, _) in group {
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
                    group.iter().for_each(|(p, _)| p.answer(b'E'));
                }
            }
        }
    }

    fn calm(&self, home: &Home) -> Result<()> {
        require(
            super::recent::intact(&home.root.dir, &self.area)? == home.dev,
            "writer home was mounted again",
        )?;
        home.layout
            .parity_sets
            .iter()
            .filter(|s| s.fs_uuid == self.area)
            .try_for_each(|s| super::super::parity::protected_now(&self.revision.pool, s))
    }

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
        self.look_into(trouble);
    }

    /// Record why saving ended, and look at the disks. Takes no lock itself.
    pub(super) fn look_into(&self, trouble: Option<bool>) {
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
        if inner.failing.is_some() {
            // It asks again once edits go on.
            return p.answer(b'A');
        }
        if p.edit && p.allowance().load(SeqCst) == 0 {
            if inner
                .full
                .is_some_and(|t| t.elapsed() < Duration::from_secs(2))
            {
                return p.answer(b'T');
            }
            let held = inner
                .list
                .iter()
                .filter_map(|o| Some(o.share().as_ref()?.steps));
            let held = held.sum::<u64>() + inner.returned.iter().map(|s| s.steps).sum::<u64>();
            let Some(room) = &inner.room else {
                inner.asking.push(p.clone());
                return wake(&permits.keep);
            };
            let most = total(super::super::ledger::host_memory_mib());
            let share = (held + room.each <= room.all)
                .then(|| Share::new(room.each, room.metadata, most))
                .flatten();
            let Some(share) = share else {
                // Those with more than the others leave room for the next try.
                inner.shrink_all(0.0);
                wake(&permits.sync);
                return p.answer(b'T');
            };
            let steps = share.steps;
            *p.share() = Some(share);
            p.allowance().store(steps, SeqCst);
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
            inner.take_back_all();
            inner.room = None;
        }
        if half {
            drop(inner);
            wake(&self.permits.keep);
        }
    }

    /// Opens the permits of this home, checks it and makes room.
    fn keep(self: &Arc<Self>, run: u64) {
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
                if inner.run != run {
                    return;
                }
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
                    inner.retry_at = None;
                    inner.stale = false;
                    inner.failing = None;
                    wake(&permits.serve);
                    wake(&permits.sync);
                    return;
                }
            }
            for (client, first) in opening {
                self.admit(client, first);
            }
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
        if (self.permits.repeating() || self.permits.checking())
            && let Err(e) = self.sound(&home)
        {
            tracing::warn!(pool = %self.revision.pool, area = %self.area, %e, "Smart edits stopped");
            return self.trouble(false);
        }
        let mut inner = self.permits.inner();
        for p in &list {
            if !p.withdrawn() {
                p.renew();
            }
            let idle = {
                let seen = p.seen();
                !seen.asked && seen.used.elapsed() > IDLE
            };
            let had = p.allowance().load(SeqCst);
            if idle && had != 0 {
                p.allowance().store(0, SeqCst);
                if p.running() {
                    p.allowance().store(had, SeqCst);
                } else {
                    inner.returned.extend(p.take_back());
                }
            }
        }
        // What these edits took must show before others may use the rest, and
        // nobody else may be left to hear that a disk could not write them.
        if !inner.returned.is_empty() {
            wake(&self.permits.sync);
        }
    }

    fn admit(self: &Arc<Self>, client: Channel, first: bool) {
        let opened = (|| {
            let mut store = Store::for_permits(super::cohort::mount()?, first)?;
            let request = client.request().clone();
            self.look_at(&store)?;
            let binding = self.authorize(&store, &request)?;
            let edit = self
                .authorize(&store, &request.editing())
                .is_ok_and(|b| b == binding);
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
                    asked: false,
                    ended: None,
                    flushed: None,
                }),
                share: Mutex::default(),
            };
            // Bind an offloaded copy to the two authorized mounts and one
            // writer home. Both identifiers have fixed lengths on disk.
            if self.revision.pool.len() == 32 && self.area.len() == 36 {
                let home = format!("{}{}", self.revision.pool, self.area);
                permit.control.word(4).store(permit.binding.1, SeqCst);
                permit.control.word(5).store(u64::from(edit), SeqCst);
                for (i, chunk) in home.as_bytes().chunks(8).enumerate() {
                    let mut word = [0; 8];
                    word[..chunk.len()].copy_from_slice(chunk);
                    permit
                        .control
                        .word(6 + i)
                        .store(u64::from_ne_bytes(word), SeqCst);
                }
            }
            permit.renew();
            permit.state().store(inner.edit_state(), SeqCst);
            client.hand_over(&[a.as_fd(), b.as_fd()])?;
            inner.list.push(Arc::new(permit));
            wake(&self.permits.serve);
            Ok::<_, crate::operation::Refusal>(())
        })();
        if let Err(e) = opened {
            let mut inner = self.permits.inner();
            if !inner.withdrawn && client.wait_for_disk(&e) {
                return inner.opening.push((client, false));
            }
            drop(inner);
            tracing::warn!(pool = %self.revision.pool, folder = %client.request().folder, %e, "Smart SMB permit refused");
            let busy = e.0 == "storage-state-unavailable"
                || super::super::parity::pending(&e)
                || self.permits.repeating();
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
            dev: super::recent::intact(&root.dir, &self.area)?,
            root,
            path,
            mirrors,
            layout: layout.into(),
        });
        inner.due = Some(Instant::now() + FULL_CHECK);
        inner.failing = None;
        Ok(())
    }

    /// Whether the disks of this home are there and show nothing wrong. Asks
    /// the kernel only.
    fn sound(&self, home: &Home) -> Result<()> {
        self.calm(home)?;
        home.mirrors.unchanged()?;
        let layout = &home.layout;
        let gone = |id: &str| {
            let mut members = layout.members.iter();
            members.any(|m| m.records_guid == id && !super::super::absence::attached(m))
        };
        require(
            !layout.home_uses(&self.area, |id| !layout.lost(id) && gone(id)),
            "a disk of this storage is missing",
        )
    }

    /// The check also reads the records of the whole pool, which another disk
    /// can disturb while it goes away. As long as this home itself is sound,
    /// new edits wait for the next full check instead of ending here.
    pub(super) fn repeat(&self, e: &crate::operation::Refusal) -> bool {
        let Some(home) = self.permits.inner().home.clone() else {
            return false;
        };
        if self.sound(&home).is_err() {
            return false;
        }
        let mut inner = self.permits.inner();
        let now = Instant::now();
        let since = inner.failing.map_or(now, |(since, _)| since);
        let Some(next) = next_check(now - since).filter(|_| !inner.withdrawn) else {
            return false;
        };
        if inner.failing.replace((since, now + next)).is_none() {
            tracing::warn!(pool = %self.revision.pool, area = %self.area, %e, "saving waits for another check");
        }
        inner.stale = true;
        inner.show_pause();
        true
    }

    /// The full check, after any change of the records and while people save.
    fn look(self: &Arc<Self>) -> Result<()> {
        let permits = &self.permits;
        let changes = super::super::journal::changes();
        let (list, asking, check, room, first) = {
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
                || inner.retry_at.is_some()
                || inner.stale
                || inner.home.as_ref().is_none_or(|h| h.changes != changes);
            let due = inner.due.is_some_and(|t| t <= Instant::now());
            let wait = inner.retry_at.is_some_and(|next| next > Instant::now())
                || inner.failing.is_some_and(|(_, next)| next > Instant::now());
            let recheck = inner
                .room
                .as_ref()
                .zip(inner.home.as_ref())
                .is_some_and(|(r, h)| {
                    self.free(h).map_or(true, |now| {
                        let (d, m) = r.then.spent(&now);
                        d > r.spare.0 / 2
                            || m > r.spare.1 / 2
                            || (busy && r.most < ROOMS[0][1] && r.then.recovered(&now))
                    })
                });
            (
                inner.list.clone(),
                asking,
                !inner.list.is_empty() && !wait && (changed || (busy && due)),
                recheck,
                inner.retry_at.is_none() && inner.failing.is_none(),
            )
        };
        if !check && asking.is_empty() && !room {
            return Ok(());
        }
        let result = (|| {
            let mut store =
                Store::for_permits(super::cohort::mount()?, first).inspect_err(|e| {
                    if check {
                        permits.retry_busy(e);
                    }
                })?;
            if check {
                self.verified(&store, super::super::journal::changes())
                    .inspect_err(|e| {
                        // Whoever closed the home during the check looks at
                        // the disks again.
                        if transient(e) {
                            permits.retry_busy(e);
                        } else if !permits.inner().withdrawn && !self.repeat(e) {
                            self.trouble(false);
                        }
                    })?;
                for p in &list {
                    if p.withdrawn() {
                        continue;
                    }
                    match self.authorize(&store, &p.request) {
                        Ok(binding) if binding == p.binding => continue,
                        Err(e) if transient(&e) => {
                            permits.retry_busy(&e);
                            return Err(e);
                        }
                        _ => {
                            tracing::warn!(pool = %self.revision.pool, folder = %p.request.folder, "Smart SMB permit ended");
                            permits.withdraw_where(|other| std::ptr::eq(other, &**p));
                        }
                    }
                }
                let mut inner = permits.inner();
                inner.retry_at = None;
                inner.stale = false;
                inner.failing = None;
                inner.show_pause();
            }
            if !asking.is_empty() || room {
                self.make_room(&mut store)?;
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
            match super::allow_resize(store, pool) {
                Ok(()) => layout = self.extend(store, &layout, delta, &none)?,
                // Try smaller batches or let Samba ask for the exact edit.
                Err(e) if super::super::parity::pending(&e) => {}
                Err(e) => return Err(e),
            }
        }
        let path = super::home_mount_path(pool, &layout, &self.area)?;
        let then = super::recent::free(&path, &self.area)?;
        for [each, most, all, metadata, data, more] in ROOMS {
            let spare = (data, more);
            let charge = budget::Charge {
                data: all * (128 << 10) + spare.0,
                metadata: all * metadata + spare.1,
                allocate: true,
                deletes: false,
            };
            if budget::checked_assess(store, pool, &layout, &self.area, charge, 0, &none)?
                == Capacity::Ready
            {
                let mut inner = self.permits.inner();
                inner.full = None;
                let had = inner.room.as_ref().map(|r| (r.each, r.all));
                if had.is_some_and(|h| h != (each, all)) {
                    inner.take_back_all();
                    wake(&self.permits.keep);
                }
                inner.room = Some(Room {
                    then,
                    each,
                    most,
                    all,
                    metadata,
                    spare,
                });
                return Ok(());
            }
        }
        let mut inner = self.permits.inner();
        inner.take_back_all();
        inner.room = None;
        inner.full = Some(Instant::now());
        wake(&self.permits.keep);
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

#[test]
fn all_connections_together_stay_below_the_limit_of_the_server() {
    assert_eq!((total(4 << 10), total(64 << 10)), (4096, 8192));
    let most = GIVEN.load(SeqCst) + 4096;
    let first = Share::new(4096, MIB, most).unwrap();
    assert!(Share::new(512, MIB, most).is_none());
    drop(first);
    assert!(Share::new(512, MIB, most).is_some());
}

#[test]
fn clearing_failing_ends_repeating_right_away() {
    let permits = Permits::new();
    let now = Instant::now();
    permits.inner().failing = Some((now, now + Duration::from_secs(5)));
    assert!(permits.repeating());
    permits.clear_failing();
    assert!(!permits.repeating());
    assert!(permits.inner().failing.is_none());
}

#[test]
fn busy_recheck_blocks_even_in_flight_refills_without_lifting_another_pause() {
    let permits = Permits::new();
    permits.inner().holders = 1;
    assert!(!transient(&invalid("share withdrawn")));
    assert!(!transient(&unavailable("disk missing")));
    for error in [
        unavailable(super::super::BUSY),
        super::super::parity::slow(),
    ] {
        permits.retry_busy(&error);
        let mut inner = permits.inner();
        assert_eq!(inner.edit_state(), CHECKING);
        inner.retry_at = None;
        assert_eq!(inner.edit_state(), PAUSED);
    }
}
