//! Smart pool records and the pre-activation part of assembly.
//!
//! Only the locally enrolled decision chain can authorize a layout. No
//! code here activates a volume, publishes a share or erases a partition.

mod assembly;
pub mod health;
pub mod jobs;
mod journal;
mod media;
pub mod placement;
mod records;
mod store;

pub use assembly::{Assembly, MemberState};
pub use media::RecordDisk;
pub use records::{Area, Folder, Layout, Member, Revision};
pub use store::{AccountEvent, IntentMount, Store};

use crate::operation::Refusal;
use std::io::Read;

type Result<T> = std::result::Result<T, Refusal>;

fn invalid(detail: impl ToString) -> Refusal {
    Refusal("smart-record-invalid", detail.to_string())
}

fn require(condition: bool, detail: &str) -> Result<()> {
    if !condition {
        return Err(invalid(detail));
    }
    Ok(())
}

fn unavailable(e: impl ToString) -> Refusal {
    Refusal("storage-state-unavailable", e.to_string())
}

fn nonce() -> Result<String> {
    let mut bytes = [0; 16];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut bytes))
        .map_err(unavailable)?;
    Ok(data_encoding::HEXLOWER.encode(&bytes))
}

#[cfg(test)]
mod tests;
