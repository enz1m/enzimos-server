//! Replication decisions are durable. Finishing a native receive never
//! publishes a recovery point by itself.
pub mod budget;
mod control;
pub mod journal;
pub mod native;
pub mod stream;
pub use control::request;
mod pipes;
mod transfer;
pub use transfer::watch;

/// Keep the lease deadline independent of slow ZFS maintenance.
pub fn expire_leases() {
    pipes::cancel(None, None);
}
