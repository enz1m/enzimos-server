//! Smart pool records, pre-activation checks and resumable Linux jobs.
//! Only locally enrolled decisions authorize a layout.

pub mod activation;
mod adoption;
mod assembly;
mod audit;
pub mod backend;
mod conversion;
mod discard;
mod folders;
mod growth;
pub mod health;
pub mod jobs;
mod journal;
pub mod ledger;
mod linux;
pub mod live_change;
mod manifest;
mod media;
mod overlay;
pub mod parity;
pub mod placement;
pub mod policy;
pub mod preview;
pub mod provision;
pub mod readiness;
mod records;
mod snapshots;
mod store;
mod topology;
pub mod writers;

pub use assembly::{Assembly, MemberState};
pub use media::RecordDisk;
pub use records::{Area, Folder, Layout, Member, Revision};
pub use store::{AccountEvent, IntentMount, Store};

use crate::operation::Refusal;
use std::io::Read;

type Result<T> = std::result::Result<T, Refusal>;

// Guest-only ordering evidence. A collector forwards each marker to
// the host witness before acknowledging. Never open a socket in release.
#[inline]
pub(super) fn boundary(_event: &str, _index: u64) {
    #[cfg(all(feature = "m0-guest", debug_assertions, not(test)))]
    {
        use std::{
            io::{Read, Write},
            os::unix::net::UnixStream,
            time::Duration,
        };
        if let Ok(mut s) = UnixStream::connect("/root/spf/m1-witness.sock") {
            let _ = s.set_read_timeout(Some(Duration::from_secs(2)));
            let _ = s.set_write_timeout(Some(Duration::from_secs(2)));
            let _ = writeln!(s, "boundary {_event} {_index}");
            let _ = s.read_exact(&mut [0u8]);
        }
    }
}

// Pause disposable guests at exact device boundaries for external kills.
fn pause(_name: &str) {
    #[cfg(all(feature = "m0-guest", debug_assertions, not(test)))]
    {
        let marker = format!("/root/spf/pause-{_name}");
        if std::fs::remove_file(marker).is_ok() {
            let waiting = format!("/root/spf/out/wait-{_name}");
            if std::fs::write(&waiting, b"ready").is_ok() {
                for _ in 0..900 {
                    if !std::path::Path::new(&waiting).exists() {
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(100));
                }
            }
        }
    }
}

// One-shot injection only in the isolated debug fixture.
fn failpoint(_name: &str) -> Result<()> {
    #[cfg(all(feature = "m0-guest", debug_assertions, not(test)))]
    if std::fs::remove_file(format!("/root/spf/fail-{_name}")).is_ok() {
        boundary("injected", 0);
        return Err(unavailable("injected before durability barrier"));
    }
    Ok(())
}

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
