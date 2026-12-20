//! Unraid specifics: which disks the array's configuration names, and its
//! encrypted disks.
//!
//! Unraid keeps the array's disk assignments on the flash drive as
//! `diskIdSlot.N="MODEL_SERIAL"` lines in `config/disk.cfg` (slot 0 and 29
//! are parity, `-` an empty slot), and in the binary `config/super.dat` once
//! the array has been started. An assigned disk that is not connected, or not
//! recognised, makes the array incomplete.
//!
//! Encrypted Unraid disks are LUKS partitions at sector 64 holding XFS or
//! btrfs. They are unlocked with the user's Unraid passphrase, which goes to
//! `cryptsetup` on standard input and is never stored. For a read-only
//! import they are opened read-only.

use std::io::Write;
use std::process::{Command, Stdio};

use enzimos_server_protocol::{DiskRole, MissingDisk, StorageDisk};
use serde_json::{Value, json};

use super::inventory;
use super::state::StateFiles;
use crate::operation::Refusal;

/// The disks `disk.cfg` assigns to the array, in slot order, and whether
/// each is a parity disk (slots 0 and 29).
pub fn parse_disk_cfg(text: &str) -> Vec<(String, bool)> {
    let mut slots: Vec<(u32, String)> = text
        .lines()
        .filter_map(|line| {
            let (key, value) = line.trim().split_once('=')?;
            let slot = key.strip_prefix("diskIdSlot.")?.parse().ok()?;
            let value = value.trim().trim_matches('"');
            (!value.is_empty() && value != "-").then(|| (slot, value.to_owned()))
        })
        .collect();
    slots.sort();
    slots
        .into_iter()
        .map(|(slot, name)| (name, slot == 0 || slot == 29))
        .collect()
}

/// The names in `super.dat`: printable runs that look like Unraid's disk
/// identifiers (`WDC_WD80EFZZ-68BTXN0_WD-CA1K2L3M`), in order, once each.
pub fn parse_super_dat(bytes: &[u8]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for run in bytes.split(|b| !(b.is_ascii_alphanumeric() || b"_-.".contains(b))) {
        let Ok(text) = std::str::from_utf8(run) else {
            continue;
        };
        let looks_like_disk = text.len() >= 8
            && text.contains('_')
            && !text.starts_with(['_', '-', '.'])
            && text.chars().any(|c| c.is_ascii_digit());
        if looks_like_disk && !out.iter().any(|n| n == text) {
            out.push(text.to_owned());
        }
    }
    out
}

/// Whether Unraid's name for a disk is this disk: its serial after the last
/// `_` (spaces become `_`), or its `/dev/disk/by-id` name without the bus.
pub fn names_disk(name: &str, disk: &StorageDisk) -> bool {
    let serial = disk.disk.serial.trim().replace(' ', "_");
    if !serial.is_empty() && (name == serial || name.ends_with(&format!("_{serial}"))) {
        return true;
    }
    let link = disk.by_id.rsplit('/').next().unwrap_or_default();
    ["ata-", "scsi-0", "scsi-1", "scsi-", "nvme-", "usb-"]
        .iter()
        .find_map(|bus| link.strip_prefix(bus))
        .is_some_and(|rest| rest == name)
}

/// The named disks that are not usable here, and why. `parity` names the
/// parity disks among them.
pub fn missing(names: &[String], parity: &[String], inventory: &[StorageDisk]) -> Vec<MissingDisk> {
    names
        .iter()
        .chain(parity)
        .filter_map(|name| {
            let is_parity = parity.contains(name);
            let Some(disk) = inventory.iter().find(|d| names_disk(name, d)) else {
                return Some(MissingDisk {
                    name: name.clone(),
                    reason: "missing".into(),
                    detail: String::new(),
                    parity: is_parity,
                });
            };
            let (reason, detail) = match &disk.role {
                DiskRole::UnraidData { .. } | DiskRole::UnraidParity | DiskRole::Pool { .. } => {
                    return None;
                }
                DiskRole::ZfsMember { .. } => ("zfs", String::new()),
                DiskRole::Unknown { reason } if reason.contains("reiserfs") => {
                    ("reiserfs", String::new())
                }
                DiskRole::Unknown { reason } => ("unrecognised", reason.clone()),
                DiskRole::PlainData { filesystem, .. } => ("unrecognised", filesystem.clone()),
                DiskRole::Empty => ("unrecognised", "empty".into()),
                other => (
                    "unrecognised",
                    serde_json::to_value(other)
                        .ok()
                        .and_then(|v| v["kind"].as_str().map(str::to_owned))
                        .unwrap_or_default(),
                ),
            };
            Some(MissingDisk {
                name: name.clone(),
                reason: reason.into(),
                detail,
                parity: is_parity,
            })
        })
        .collect()
}

/// The device-mapper name for an encrypted Unraid disk.
pub fn mapper_name(serial: &str) -> String {
    let clean: String = serial
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    format!("enzimos-unraid-{clean}")
}

/// The block device holding a data disk's file system: its mapping when it
/// is encrypted, otherwise its first partition.
pub fn data_device(by_id: &str, serial: &str, encrypted: bool) -> String {
    if encrypted {
        format!("/dev/mapper/{}", mapper_name(serial))
    } else {
        format!("{by_id}-part1")
    }
}

/// Runs `cryptsetup` with a secret on standard input.
fn with_secret(args: &[&str], secret: &[u8]) -> Result<std::process::Output, Refusal> {
    let mut child = Command::new("cryptsetup")
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| Refusal("command-failed", format!("cryptsetup: {e}")))?;
    child
        .stdin
        .take()
        .expect("piped stdin")
        .write_all(secret)
        .map_err(|e| Refusal("command-failed", e.to_string()))?;
    child
        .wait_with_output()
        .map_err(|e| Refusal("command-failed", e.to_string()))
}

/// Opens one LUKS partition with a passphrase or key given on standard
/// input, as Unraid passes its passphrase (the bytes, no newline). A wrong
/// passphrase is `passphrase-refused`.
pub fn open(partition: &str, name: &str, secret: &[u8], read_only: bool) -> Result<(), Refusal> {
    let mut args = vec!["open", "--type", "luks", "--key-file=-"];
    if read_only {
        args.push("--readonly");
    }
    args.extend([partition, name]);
    let out = with_secret(&args, secret)?;
    match out.status.code() {
        Some(0) => Ok(()),
        // cryptsetup's "no usable key" status.
        Some(2) => Err(Refusal(
            "passphrase-refused",
            "the passphrase does not unlock the disk".into(),
        )),
        _ => Err(Refusal(
            "command-failed",
            format!(
                "cryptsetup open {partition}: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            ),
        )),
    }
}

/// Encrypts a partition with a random key (not a passphrase, so a fast key
/// derivation is enough).
pub fn format(partition: &str, key: &[u8]) -> Result<(), Refusal> {
    let out = with_secret(
        &[
            "luksFormat",
            "--batch-mode",
            "--type",
            "luks2",
            "--pbkdf",
            "pbkdf2",
            "--pbkdf-force-iterations",
            "1000",
            "--key-file=-",
            partition,
        ],
        key,
    )?;
    if out.status.success() {
        Ok(())
    } else {
        Err(Refusal(
            "command-failed",
            format!(
                "cryptsetup luksFormat {partition}: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            ),
        ))
    }
}

/// Closes a mapping if it is open.
pub fn close(name: &str) -> Result<(), Refusal> {
    if !std::path::Path::new(&format!("/dev/mapper/{name}")).exists() {
        return Ok(());
    }
    super::run("command-failed", "cryptsetup", &["close", name]).map(drop)
}

/// A connected Unraid array's encrypted data disks, with how each is
/// unlocked now.
fn encrypted_disks(inventory: &[StorageDisk]) -> Vec<(&StorageDisk, &str)> {
    inventory
        .iter()
        .filter_map(|d| match &d.role {
            DiskRole::UnraidData {
                encrypted: true,
                unlocked,
                ..
            } => Some((d, unlocked.as_str())),
            _ => None,
        })
        .collect()
}

/// Unlocks a connected Unraid array's encrypted disks with its passphrase:
/// read-only for an import, read-write for adoption. Disks unlocked the
/// other way are locked again first.
pub fn unlock_candidate(
    state: &StateFiles,
    passphrase: &str,
    writable: bool,
) -> Result<Value, Refusal> {
    if state.runtime().imports.iter().any(|i| i.id == "unraid") {
        return Err(Refusal(
            "already-imported",
            "stop importing the array first".into(),
        ));
    }
    let inventory = inventory::gather(&state.durable())?;
    let disks = encrypted_disks(&inventory);
    if disks.is_empty() {
        return Err(Refusal(
            "request-invalid",
            "no encrypted Unraid disk is connected".into(),
        ));
    }
    let want = if writable { "read-write" } else { "read-only" };
    let mut opened: Vec<String> = Vec::new();
    for (disk, unlocked) in disks {
        if unlocked == want {
            continue;
        }
        let name = mapper_name(&disk.disk.serial);
        close(&name)?;
        let partition = format!("{}-part1", disk.by_id);
        if let Err(e) = open(&partition, &name, passphrase.as_bytes(), !writable) {
            for name in &opened {
                let _ = close(name);
            }
            return Err(e);
        }
        opened.push(name);
    }
    Ok(json!({ "unlocked": want }))
}

/// Locks a connected Unraid array's encrypted disks again.
pub fn lock_candidate(state: &StateFiles) -> Result<(), Refusal> {
    if state.runtime().imports.iter().any(|i| i.id == "unraid") {
        return Err(Refusal(
            "already-imported",
            "stop importing the array first".into(),
        ));
    }
    let inventory = inventory::gather(&state.durable())?;
    for (disk, _) in encrypted_disks(&inventory) {
        close(&mapper_name(&disk.disk.serial))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use enzimos_server_protocol::{Disk, DiskHealth};

    fn disk(serial: &str, by_id: &str, role: DiskRole) -> StorageDisk {
        StorageDisk {
            disk: Disk {
                name: "sdx".into(),
                id: format!("serial-{serial}"),
                model: "WDC WD80EFZZ".into(),
                serial: serial.into(),
                size_bytes: 1,
                rotational: true,
                transport: "sata".into(),
                health: DiskHealth::Good,
                health_notes: vec![],
                temperature_celsius: None,
                power_on_hours: None,
                asleep: false,
                slot: None,
            },
            role,
            by_id: by_id.into(),
            identity_shared: false,
        }
    }

    #[test]
    fn disk_cfg_names_the_assigned_disks() {
        // As Unraid writes it, trimmed.
        let cfg = "defaultFsType=\"xfs\"\r\ndiskIdSlot.0=\"QEMU_HARDDISK_URPARITY\"\r\n\
                   diskSpindownDelay.0=\"-1\"\r\ndiskIdSlot.2=\"QEMU_HARDDISK_URDISK2\"\r\n\
                   diskFsType.2=\"auto\"\r\ndiskIdSlot.1=\"QEMU_HARDDISK_URDISK1\"\r\n\
                   diskIdSlot.29=\"-\"\r\ndiskIdSlot.3=\"\"\r\n";
        assert_eq!(
            parse_disk_cfg(cfg),
            [
                ("QEMU_HARDDISK_URPARITY".to_owned(), true),
                ("QEMU_HARDDISK_URDISK1".to_owned(), false),
                ("QEMU_HARDDISK_URDISK2".to_owned(), false)
            ]
        );
    }

    #[test]
    fn super_dat_names_the_assigned_disks() {
        let mut bytes = vec![0u8; 4096];
        for (at, name) in [
            (16, "WDC_WD80EFZZ-68BTXN0_WD-CA1K2L3M"),
            (96, "ST8000VN004-2M2101_WKD1A2B3"),
            (176, "WDC_WD80EFZZ-68BTXN0_WD-CA1K2L3M"),
            (300, "abc"),
            (400, "no_digits_here"),
        ] {
            bytes[at..at + name.len()].copy_from_slice(name.as_bytes());
        }
        bytes[1000] = 7;
        assert_eq!(
            parse_super_dat(&bytes),
            [
                "WDC_WD80EFZZ-68BTXN0_WD-CA1K2L3M",
                "ST8000VN004-2M2101_WKD1A2B3"
            ]
        );
    }

    #[test]
    fn missing_and_unrecognised_disks_are_listed_with_the_reason() {
        let inventory = vec![
            disk(
                "WD-CA1K2L3M",
                "/dev/disk/by-id/ata-WDC_WD80EFZZ-68BTXN0_WD-CA1K2L3M",
                DiskRole::UnraidData {
                    filesystem: String::new(),
                    encrypted: true,
                    unlocked: String::new(),
                },
            ),
            disk(
                "UNRD3",
                "/dev/disk/by-id/scsi-0QEMU_QEMU_HARDDISK_UNRD3",
                DiskRole::Unknown {
                    reason: "unrecognised contents: reiserfs".into(),
                },
            ),
            disk(
                "Z1",
                "/dev/disk/by-id/ata-X_Z1",
                DiskRole::ZfsMember {
                    pool: "p".into(),
                    guid: "1".into(),
                    last_host: String::new(),
                },
            ),
        ];
        let names: Vec<String> = [
            "WDC_WD80EFZZ-68BTXN0_WD-CA1K2L3M",
            "QEMU_HARDDISK_UNRD3",
            "X_Z1",
            "ST8000VN004-2M2101_GONE",
        ]
        .map(String::from)
        .into();
        let found = missing(&names, &[], &inventory);
        let reasons: Vec<(&str, &str)> = found
            .iter()
            .map(|m| (m.name.as_str(), m.reason.as_str()))
            .collect();
        assert_eq!(
            reasons,
            [
                ("QEMU_HARDDISK_UNRD3", "reiserfs"),
                ("X_Z1", "zfs"),
                ("ST8000VN004-2M2101_GONE", "missing")
            ]
        );
    }

    #[test]
    fn encrypted_disks_are_used_through_their_mapping() {
        assert_eq!(mapper_name("WD-CA1 K2"), "enzimos-unraid-WD_CA1_K2");
        assert_eq!(
            data_device("/dev/disk/by-id/ata-X_S1", "S1", true),
            "/dev/mapper/enzimos-unraid-S1"
        );
        assert_eq!(
            data_device("/dev/disk/by-id/ata-X_S1", "S1", false),
            "/dev/disk/by-id/ata-X_S1-part1"
        );
    }
}
