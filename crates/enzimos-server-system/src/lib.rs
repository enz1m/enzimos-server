//! The privileged half of enzimOS Server.
//!
//! The web API runs unprivileged. Everything that needs root (pools, shares,
//! accounts, apps) is an *operation* here, with the same lifecycle as the
//! desktop's System1 backend: the caller asks for a plan, reviews it, and
//! submits it by the plan's digest, so the work done is exactly the work
//! reviewed. Every state change is written durably before it takes effect.
//! An operation that was running when the service stopped becomes
//! `uncertain` and is never repeated automatically: the caller must read back
//! the system's state and plan again.

pub mod apps;
pub mod automation;
pub mod boot;
pub mod cloud;
pub mod config_backup;
pub mod diagnostics;
pub mod files;
mod forwarding;
mod hardware;
pub mod network;
pub mod operation;
pub mod power;
pub mod power_settings;
pub mod provider;
pub mod query;
pub mod recovery_key;
pub mod replication;
pub mod resume;
pub mod rooms;
pub(crate) mod safe_fs;
pub mod service;
pub mod settings;
pub mod ssh;
pub mod storage;
pub mod timezone;
pub mod totp;
pub mod update;
pub mod ups;
pub mod vms;
pub mod vpn;
pub mod way_back;

pub use operation::{Record, State, Store};
pub use provider::{Provider, Registry};
pub use query::{Queries, Query};
pub use service::{BUS_NAME, OBJECT_PATH, ServerSystemProxy, Service};

/// Core collectors can ignore RLIMIT_CORE when core_pattern is a pipe.
/// Also clamps `RLIMIT_CORE` to `(0, 0)` so runtime assertions hold even outside systemd.
#[allow(unsafe_code, reason = "prctl and setrlimit take scalar/POD arguments")]
pub fn disable_dumps() -> std::io::Result<()> {
    // SAFETY: PR_SET_DUMPABLE consumes integers and no pointers.
    if unsafe { libc::prctl(libc::PR_SET_DUMPABLE, 0, 0, 0, 0) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    let zero = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    // SAFETY: zero is a valid stack-allocated rlimit struct.
    if unsafe { libc::setrlimit(libc::RLIMIT_CORE, &zero) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

/// Asserts that `PR_GET_DUMPABLE == 0` and `RLIMIT_CORE == (0, 0)`.
#[allow(unsafe_code, reason = "prctl and getrlimit take scalar/POD arguments")]
pub fn assert_dumps_disabled() -> std::io::Result<()> {
    // SAFETY: PR_GET_DUMPABLE takes no pointers.
    let dumpable = unsafe { libc::prctl(libc::PR_GET_DUMPABLE, 0, 0, 0, 0) };
    if dumpable != 0 {
        return Err(std::io::Error::other(format!(
            "process is dumpable (PR_GET_DUMPABLE={dumpable})"
        )));
    }
    let mut lim = libc::rlimit {
        rlim_cur: 1,
        rlim_max: 1,
    };
    // SAFETY: lim is a valid stack-allocated rlimit struct.
    if unsafe { libc::getrlimit(libc::RLIMIT_CORE, &mut lim) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    if lim.rlim_cur != 0 || lim.rlim_max != 0 {
        return Err(std::io::Error::other(format!(
            "RLIMIT_CORE is nonzero ({}, {})",
            lim.rlim_cur, lim.rlim_max
        )));
    }
    Ok(())
}

/// Dedicated whole-page anonymous `mmap` allocation locked in physical RAM via
/// `mlock(2)` + `MADV_DONTDUMP`.
///
/// Linux `mlock(2)`/`munlock(2)` operate on whole pages without reference
/// counting; giving each secret buffer its own private page-aligned mapping
/// ensures dropping one secret never unlocks a co-located secret on a shared
/// allocator page. Fails closed if `mmap` or `mlock` fails.
pub struct LockedPageAlloc {
    ptr: *mut u8,
    len: usize,
    map_len: usize,
}

// SAFETY: `LockedPageAlloc` owns its private anonymous mapping exclusively.
#[allow(
    unsafe_code,
    reason = "LockedPageAlloc owns its private mmap exclusively"
)]
unsafe impl Send for LockedPageAlloc {}
// SAFETY: `LockedPageAlloc` only exposes `&[u8]` through `&self` and `&mut [u8]` through `&mut self`.
#[allow(unsafe_code, reason = "LockedPageAlloc obeys Rust aliasing rules")]
unsafe impl Sync for LockedPageAlloc {}

impl LockedPageAlloc {
    #[allow(
        unsafe_code,
        reason = "mmap, madvise, mlock, and munmap manage a private anonymous page"
    )]
    pub fn new(len: usize) -> std::io::Result<Self> {
        // SAFETY: sysconf(_SC_PAGESIZE) takes a scalar constant.
        let ps = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
        let page_size = usize::try_from(ps)
            .ok()
            .filter(|&p| p >= 4096)
            .unwrap_or(4096);
        let map_len = if len == 0 {
            page_size
        } else {
            len.checked_next_multiple_of(page_size)
                .ok_or_else(|| std::io::Error::other("locked buffer size overflow"))?
        };
        // SAFETY: Anonymous private mapping with null hint and fd -1.
        let raw = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                map_len,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
                -1,
                0,
            )
        };
        if raw == libc::MAP_FAILED {
            return Err(std::io::Error::last_os_error());
        }
        // Best-effort defense-in-depth: exclude from core dumps even if PR_SET_DUMPABLE changes.
        // SAFETY: `raw` is a valid mapping of `map_len` bytes.
        let _ = unsafe { libc::madvise(raw, map_len, libc::MADV_DONTDUMP) };
        // Fail closed if the kernel refuses to lock this page in RAM.
        // SAFETY: `raw` is a valid page-aligned mapping of `map_len` bytes.
        if unsafe { libc::mlock(raw, map_len) } != 0 {
            let err = std::io::Error::last_os_error();
            // SAFETY: `raw` is a valid mapping of `map_len` bytes being released on error.
            let _ = unsafe { libc::munmap(raw, map_len) };
            return Err(err);
        }
        Ok(Self {
            ptr: raw.cast::<u8>(),
            len,
            map_len,
        })
    }

    #[allow(
        unsafe_code,
        reason = "ptr is valid for len <= map_len bytes for lifetime of self"
    )]
    pub fn as_slice(&self) -> &[u8] {
        // SAFETY: `self.ptr` is non-null, valid for `self.len` bytes, and initialized to zero by mmap.
        unsafe { std::slice::from_raw_parts(self.ptr, self.len) }
    }

    #[allow(
        unsafe_code,
        reason = "ptr is valid for len <= map_len bytes for lifetime of self"
    )]
    pub fn as_mut_slice(&mut self) -> &mut [u8] {
        // SAFETY: `self.ptr` is exclusively owned by `&mut self` and valid for `self.len` bytes.
        unsafe { std::slice::from_raw_parts_mut(self.ptr, self.len) }
    }

    pub fn map_len(&self) -> usize {
        self.map_len
    }
}

impl Drop for LockedPageAlloc {
    #[allow(
        unsafe_code,
        reason = "zeroize, munlock, and munmap release the private anonymous page"
    )]
    fn drop(&mut self) {
        use zeroize::Zeroize;
        // SAFETY: `self.ptr` is exclusively owned and valid for `self.map_len` bytes.
        unsafe {
            std::slice::from_raw_parts_mut(self.ptr, self.map_len).zeroize();
            let _ = libc::munlock(self.ptr.cast::<libc::c_void>(), self.map_len);
            let _ = libc::munmap(self.ptr.cast::<libc::c_void>(), self.map_len);
        }
    }
}

/// Registers a child-only `pre_exec` hook that clears `FD_CLOEXEC` on `raw_fd`
/// right before `execve`, so an anonymous `memfd_create(CLOEXEC)` descriptor is
/// never inheritable by any other concurrently spawned child process.
#[allow(
    unsafe_code,
    reason = "pre_exec and fcntl(F_SETFD, 0) are async-signal-safe"
)]
pub fn clear_cloexec_for_child(cmd: &mut std::process::Command, raw_fd: std::os::fd::RawFd) {
    use std::os::unix::process::CommandExt;
    // SAFETY: fcntl(raw_fd, F_SETFD, 0) is async-signal-safe and mutates only
    // the forked child's descriptor flags for the exact intended memfd.
    unsafe {
        cmd.pre_exec(move || {
            if libc::fcntl(raw_fd, libc::F_SETFD, 0) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
}
