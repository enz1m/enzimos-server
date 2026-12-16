//! The server's time zone: what snapshot schedules and logs use.

use std::path::Path;

use jiff::tz::TimeZone;

use crate::operation::Refusal;
use crate::storage::{run, try_run};

const LOCALTIME: &str = "/etc/localtime";

/// The IANA name of the configured zone, from the `/etc/localtime` link.
pub fn name() -> String {
    name_of(Path::new(LOCALTIME)).unwrap_or_else(|| "UTC".to_owned())
}

fn name_of(link: &Path) -> Option<String> {
    let target = std::fs::read_link(link).ok()?;
    let target = target.to_string_lossy();
    let (_, zone) = target.split_once("zoneinfo/")?;
    Some(zone.to_owned())
}

/// The configured zone, read again on every call so a change applies at
/// once. Falls back to UTC.
pub fn current() -> TimeZone {
    jiff::tz::db().get(&name()).unwrap_or(TimeZone::UTC)
}

/// Every zone the system knows, as `timedatectl` lists them.
pub fn available() -> Vec<String> {
    try_run("timedatectl", &["list-timezones", "--no-pager"])
        .map(|out| out.lines().map(str::to_owned).collect())
        .unwrap_or_else(|| jiff::tz::db().available().map(|n| n.to_string()).collect())
}

/// Whether `zone` looks like an IANA name (`Area/City`, `UTC`): checked
/// before it reaches `timedatectl`.
pub fn plausible(zone: &str) -> bool {
    !zone.is_empty()
        && zone.len() <= 64
        && !zone.starts_with('/')
        && !zone.contains("..")
        && zone
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"/_-+".contains(&b))
}

/// Sets the system time zone.
pub fn set(zone: &str) -> Result<(), Refusal> {
    if !plausible(zone) || !available().iter().any(|z| z == zone) {
        return Err(Refusal(
            "request-invalid",
            format!("unknown time zone {zone}"),
        ));
    }
    run("timezone-failed", "timedatectl", &["set-timezone", zone]).map(drop)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        for good in [
            "UTC",
            "Europe/Dublin",
            "America/Argentina/Buenos_Aires",
            "Etc/GMT+5",
        ] {
            assert!(plausible(good), "{good}");
        }
        for bad in ["", "/etc/passwd", "../x", "Europe/Dub lin", "a;b"] {
            assert!(!plausible(bad), "{bad}");
        }
    }

    #[test]
    fn name_from_the_link() {
        let dir = tempfile::tempdir().unwrap();
        let link = dir.path().join("localtime");
        std::os::unix::fs::symlink("/usr/share/zoneinfo/Europe/Dublin", &link).unwrap();
        assert_eq!(name_of(&link).as_deref(), Some("Europe/Dublin"));
        assert_eq!(name_of(&dir.path().join("missing")), None);
    }
}
