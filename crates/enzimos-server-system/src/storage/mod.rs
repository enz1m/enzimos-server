//! Storage: disk inventory, pools, read-only imports, shares and snapshots.
//!
//! Rule zero: a disk this server did not create is never written. Only disks
//! the inventory classifies as empty can join a new pool, and imports mount
//! read-only with journal and log replay disabled.

pub mod array;
pub mod backups;
pub mod burnin;
pub mod health;
pub mod import;
pub mod inventory;
pub mod layout;
pub mod lvm;
pub mod nfs;
pub mod pools;
pub mod queries;
pub mod replace;
pub mod shares;
pub mod smart;
pub mod snapshots;
pub mod state;
pub mod unraid;
pub mod zfs_keys;

use std::process::Command;

use crate::operation::Refusal;

/// Where pools are mounted.
pub const POOL_ROOT: &str = "/srv/pools";
/// Where imported storage is mounted, read-only. Gone after a reboot.
pub const IMPORT_ROOT: &str = "/run/enzimos-server/import";

/// Runs a command and returns its standard output, or a refusal with
/// `code` and the command's error output.
pub fn run(code: &'static str, program: &str, args: &[&str]) -> Result<String, Refusal> {
    tracing::debug!(program, ?args, "running");
    let output = Command::new(program)
        .args(args)
        .env("LC_ALL", "C")
        .output()
        .map_err(|e| Refusal(code, format!("{program}: {e}")))?;
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr);
        Err(Refusal(
            code,
            format!("{program} {}: {}", args.join(" "), stderr.trim()),
        ))
    }
}

/// Seconds since the Unix epoch.
pub fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Like [`run`], but a missing program or a failure yields `None`.
pub fn try_run(program: &str, args: &[&str]) -> Option<String> {
    run("internal", program, args).ok()
}

/// Names users give pools, datasets and shares: a lowercase letter, then up
/// to 31 lowercase letters, digits, `-` and `_`.
pub fn valid_name(name: &str) -> bool {
    let mut bytes = name.bytes();
    matches!(bytes.next(), Some(b'a'..=b'z'))
        && name.len() <= 32
        && bytes.all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_'))
}

/// Pool names ZFS keeps for itself: `zpool create` refuses them.
pub fn reserved_pool_name(name: &str) -> bool {
    ["mirror", "raidz", "draid", "spare"]
        .iter()
        .any(|p| name.starts_with(p))
        || name == "log"
        || (name.starts_with('c') && name[1..].starts_with(|c: char| c.is_ascii_digit()))
}

pub(crate) fn param_str<'a>(params: &'a serde_json::Value, key: &str) -> Result<&'a str, Refusal> {
    params[key]
        .as_str()
        .ok_or_else(|| Refusal("request-invalid", format!("{key} is required")))
}

#[cfg(test)]
mod tests {
    #[test]
    fn names_zfs_keeps_are_refused() {
        for name in [
            "spare", "spares", "mirror2", "raidz", "draid1", "log", "c0", "c1t0",
        ] {
            assert!(super::reserved_pool_name(name), "{name}");
        }
        for name in ["tank", "logs", "cold", "extra", "c", "cache"] {
            assert!(!super::reserved_pool_name(name), "{name}");
        }
    }

    #[test]
    fn names() {
        for good in ["tank", "media-2", "a_b", "x"] {
            assert!(super::valid_name(good), "{good}");
        }
        for bad in ["", "2tank", "Tank", "a/b", "a b", "../x", &"a".repeat(33)] {
            assert!(!super::valid_name(bad), "{bad}");
        }
    }
}
