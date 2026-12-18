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
pub mod config_backup;
pub mod diagnostics;
pub mod files;
pub mod network;
pub mod operation;
pub mod power;
pub mod power_settings;
pub mod provider;
pub mod query;
pub mod replication;
pub(crate) mod safe_fs;
pub mod service;
pub mod settings;
pub mod storage;
pub mod timezone;
pub mod totp;
pub mod update;
pub mod ups;
pub mod vms;
pub mod vpn;

pub use operation::{Record, State, Store};
pub use provider::{Provider, Registry};
pub use query::{Queries, Query};
pub use service::{BUS_NAME, OBJECT_PATH, ServerSystemProxy, Service};

/// Core collectors can ignore RLIMIT_CORE when core_pattern is a pipe.
#[allow(unsafe_code, reason = "prctl takes only scalar arguments here")]
pub fn disable_dumps() -> std::io::Result<()> {
    // SAFETY: PR_SET_DUMPABLE consumes an integer and no pointers.
    if unsafe { libc::prctl(libc::PR_SET_DUMPABLE, 0, 0, 0, 0) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}
