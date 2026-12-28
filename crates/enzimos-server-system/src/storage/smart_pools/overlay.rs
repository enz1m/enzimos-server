//! Offline recovery. Each verified linear LV gets a private nonpersistent
//! snapshot. Loop autoclear and deferred DM removal follow mount lifetime.
use super::linux::{command, mounted};
use super::{Result, invalid, nonce, require, unavailable};
use std::collections::BTreeSet;
use std::fs::{OpenOptions, canonicalize};
use std::os::unix::fs::OpenOptionsExt;

pub(super) struct Cow {
    device: String,
    name: String,
}
impl Cow {
    pub(super) fn path(&self) -> String {
        format!("/dev/mapper/{}", self.name)
    }
}
impl Drop for Cow {
    fn drop(&mut self) {
        // A returned folder owns its fixed mapping until after unmount.
        if self.name.starts_with("ez-rescue-folder-") {
            return;
        }
        let _ =
            super::guard::verified_dm_remove_deferred(&self.name, "ez-rescue-", Some("snapshot"));
        let _ = command("losetup", &["-d", &self.device]);
    }
}
pub(super) fn snapshot(path: &str) -> Result<Cow> {
    let name = format!("ez-rescue-{}", nonce()?);
    let device = snapshot_as(path, &name)?;
    Ok(Cow { device, name })
}
/// Maps `name` over `path`. Writes to it go to memory. Returns the loop device
/// that holds them.
pub(super) fn snapshot_as(path: &str, name: &str) -> Result<String> {
    let sectors = command("blockdev", &["--getsz", path])?
        .trim()
        .parse::<u64>()
        .map_err(invalid)?;
    let file = format!("/run/{name}.cow");
    let f = OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(&file)
        .map_err(unavailable)?;
    let result = (|| -> Result<String> {
        f.set_len(256 << 20).map_err(unavailable)?;
        let device = command("losetup", &["--find", "--show", &file])?
            .trim()
            .to_owned();
        let table = format!("0 {sectors} snapshot {path} {device} N 8");
        if let Err(e) = command("dmsetup", &["create", name, "--table", &table]) {
            let _ = command("losetup", &["-d", &device]);
            return Err(e);
        }
        Ok(device)
    })();
    if name.starts_with("ez-rescue-folder-")
        && let Ok(device) = &result
    {
        command("losetup", &["-d", device])?;
    }
    std::fs::remove_file(file).map_err(unavailable)?;
    result
}
/// Opens a copy of a closed file system once. What Btrfs writes to it is
/// thrown away.
pub(super) fn try_out(paths: &[String], uuid: &str, more: &str) -> Result<()> {
    let mut writable = Vec::new();
    for path in paths {
        if command("blockdev", &["--getro", path])?.trim() == "0" {
            writable.push(path);
        }
    }
    let dir = format!("/run/enzimos-server/try-{}", nonce()?);
    std::fs::create_dir(&dir).map_err(unavailable)?;
    let opened =
        mount(paths, &dir, uuid, more).and_then(|()| super::guard::verified_unmount(&dir, uuid));
    let _ = std::fs::remove_dir(&dir);
    for path in writable {
        command("blockdev", &["--setrw", path])?;
    }
    for path in paths {
        command("btrfs", &["device", "scan", path])?;
    }
    opened
}
pub(super) fn mount(paths: &[String], dir: &str, uuid: &str, more: &str) -> Result<()> {
    mount_with_snapshot(paths, dir, uuid, more, None)
}
pub(super) fn mount_with_snapshot(
    paths: &[String],
    dir: &str,
    uuid: &str,
    more: &str,
    fixed: Option<&str>,
) -> Result<()> {
    require(
        command("stat", &["-f", "-c", "%T", "/run"])?.trim() == "tmpfs",
        "rescue requires volatile scratch",
    )?;
    let mut cows = Vec::new();
    let mut opts = format!("ro,nodev,nosuid,noexec,subvolid=5{more}");
    let mut devices = BTreeSet::new();
    for path in paths {
        // An array that is closed for writing would keep this mark when it opens.
        if command("blockdev", &["--getro", path])?.trim() != "1" {
            command("blockdev", &["--setro", path])?;
        }
        require(
            command("blockdev", &["--getro", path])?.trim() == "1",
            "writable rescue origin",
        )?;
        command("btrfs", &["device", "scan", "--forget", path])?;
        let cow = if let Some(name) = fixed {
            Cow {
                device: snapshot_as(path, name)?,
                name: name.into(),
            }
        } else {
            snapshot(path)?
        };
        let dm = cow.path();
        devices.insert(canonicalize(&dm).map_err(unavailable)?);
        opts += &format!(",device={dm}");
        cows.push(cow);
    }
    let source = devices
        .first()
        .and_then(|d| d.to_str())
        .ok_or_else(|| invalid("missing recovery legs"))?;
    command("mount", &["-t", "btrfs", "-o", &opts, source, dir])?;
    let result = (|| {
        require(mounted(dir, uuid, 5)?, "wrong recovery mount")?;
        let mut found = BTreeSet::new();
        for row in command("btrfs", &["filesystem", "show", "--raw", dir])?.lines() {
            if let Some((_, dev)) = row.split_once(" path ")
                && dev.trim() != "MISSING"
            {
                found.insert(canonicalize(dev.trim()).map_err(unavailable)?);
            }
        }
        require(
            found == devices && devices.len() == paths.len(),
            "recovery bypassed snapshot",
        )?;
        for cow in &cows {
            let status = command("dmsetup", &["status", &cow.name])?;
            require(
                status.contains(" snapshot ")
                    && status.contains('/')
                    && !status.contains("Invalid")
                    && !status.contains("Overflow"),
                "scratch exhausted",
            )?;
        }
        Ok(())
    })();
    if result.is_err() {
        // Own just-mounted rescue overlay routed through central guard.
        super::guard::verified_unmount(dir, uuid)?;
    }
    result
}
