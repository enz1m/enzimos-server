//! Offline recovery. Each verified linear LV gets a private nonpersistent
//! snapshot. Loop autoclear and deferred DM removal follow mount lifetime.
use super::linux::{command, mounted};
use super::{Result, invalid, nonce, require, unavailable};
use std::collections::BTreeSet;
use std::fs::{OpenOptions, canonicalize};
use std::os::unix::fs::OpenOptionsExt;

struct Cow {
    device: String,
    name: Option<String>,
}
impl Drop for Cow {
    fn drop(&mut self) {
        if let Some(name) = &self.name {
            // Own just-created `ez-rescue-<nonce>` snapshot target routed through central guard.
            let _ = super::guard::verified_dm_remove_deferred(name, "ez-rescue-", Some("snapshot"));
        }
        let _ = command("losetup", &["-d", &self.device]);
    }
}
fn snapshot(path: &str) -> Result<Cow> {
    let sectors = command("blockdev", &["--getsz", path])?
        .trim()
        .parse::<u64>()
        .map_err(invalid)?;
    let name = format!("ez-rescue-{}", nonce()?);
    let file = format!("/run/{name}.cow");
    let f = OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(&file)
        .map_err(unavailable)?;
    let result = (|| -> Result<Cow> {
        f.set_len(256 << 20).map_err(unavailable)?;
        let device = command("losetup", &["--find", "--show", &file])?
            .trim()
            .to_owned();
        let mut cow = Cow { device, name: None };
        let table = format!("0 {sectors} snapshot {path} {} N 8", cow.device);
        command("dmsetup", &["create", &name, "--table", &table])?;
        cow.name = Some(name);
        Ok(cow)
    })();
    std::fs::remove_file(file).map_err(unavailable)?;
    result
}
pub(super) fn mount(paths: &[String], dir: &str, uuid: &str) -> Result<()> {
    require(
        command("stat", &["-f", "-c", "%T", "/run"])?.trim() == "tmpfs",
        "rescue requires volatile scratch",
    )?;
    let mut cows = Vec::new();
    let mut opts = String::from("ro,nodev,nosuid,noexec,subvolid=5");
    let mut devices = BTreeSet::new();
    for path in paths {
        command("blockdev", &["--setro", path])?;
        require(
            command("blockdev", &["--getro", path])?.trim() == "1",
            "writable rescue origin",
        )?;
        command("btrfs", &["device", "scan", "--forget", path])?;
        let cow = snapshot(path)?;
        let dm = format!(
            "/dev/mapper/{}",
            cow.name
                .as_deref()
                .ok_or_else(|| invalid("missing snapshot"))?
        );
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
            if let Some((_, dev)) = row.split_once(" path ") {
                found.insert(canonicalize(dev.trim()).map_err(unavailable)?);
            }
        }
        require(
            found == devices && devices.len() == paths.len(),
            "recovery bypassed snapshot",
        )?;
        for cow in &cows {
            let status = command(
                "dmsetup",
                &[
                    "status",
                    cow.name
                        .as_deref()
                        .ok_or_else(|| invalid("missing mapping"))?,
                ],
            )?;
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
