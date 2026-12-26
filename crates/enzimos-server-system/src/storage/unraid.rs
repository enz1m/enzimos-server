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

use super::import::{ImportDisk, check_import_identities};
use super::pools::PlannedDisk;
use super::state::{Durable, StateFiles};
use super::{erase, inventory, silent};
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

/// Whether a share's configuration lets it have files on a pool and on the
/// array at the same time.
pub fn uses_cache_and_array(cfg: &str) -> bool {
    cfg.lines()
        .filter_map(|l| l.trim().strip_prefix("shareUseCache="))
        .any(|v| ["yes", "prefer"].contains(&v.trim_matches('"')))
}

/// How an encrypted partition is unlocked now; empty while locked.
pub fn unlocked(partition: &inventory::Block) -> String {
    match partition.children.iter().find(|c| c.kind == "crypt") {
        None => String::new(),
        Some(m) if m.read_only => "read-only".into(),
        Some(_) => "read-write".into(),
    }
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
    // A task stuck in disk I/O may not exit even after SIGKILL. Reap
    // it separately so it can't keep the storage change lock.
    let start = std::time::Instant::now();
    while !matches!(child.try_wait(), Ok(Some(_))) {
        if start.elapsed() >= silent::LIMIT {
            let _ = child.kill();
            std::thread::spawn(move || {
                let _ = child.wait();
            });
            return Err(Refusal("command-failed", "cryptsetup timed out".into()));
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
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
    opened(partition, &with_secret(&args, secret)?)
}

/// Whether a passphrase opens a LUKS partition, without opening it.
pub fn test(partition: &str, secret: &[u8]) -> Result<(), Refusal> {
    let args = [
        "open",
        "--type",
        "luks",
        "--test-passphrase",
        "--key-file=-",
        partition,
    ];
    opened(partition, &with_secret(&args, secret)?)
}

fn opened(partition: &str, out: &std::process::Output) -> Result<(), Refusal> {
    match out.status.code() {
        Some(0) => Ok(()),
        // cryptsetup's "no usable key" status.
        Some(2) => Err(Refusal(
            "passphrase-refused",
            "the passphrase does not unlock the disk".into(),
        )),
        // cryptsetup's "out of memory" status, or the kernel stopped it.
        Some(3) | None => Err(Refusal(
            "out-of-memory",
            "This server has too little free memory to unlock the disk: it needs about 1 GB for a moment. Stop apps or virtual machines, or add memory, and try again.".into(),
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

/// Encrypts a partition with a passphrase.
pub fn format(partition: &str, passphrase: &[u8]) -> Result<(), Refusal> {
    let out = with_secret(
        &[
            "luksFormat",
            "--batch-mode",
            "--type",
            "luks2",
            "--pbkdf",
            "argon2id",
            "--key-file=-",
            partition,
        ],
        passphrase,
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
    silent::output(None, "cryptsetup", &["close", name])
        .filter(|o| o.status.success())
        .map(drop)
        .ok_or_else(|| Refusal("command-failed", format!("could not close {name}")))
}

/// Encrypted Unraid data disks first, then the cache.
fn encrypted_disks(inventory: &[StorageDisk]) -> Vec<&StorageDisk> {
    let mut disks: Vec<_> = inventory
        .iter()
        .filter(|d| {
            matches!(
                d.role,
                DiskRole::UnraidData {
                    encrypted: true,
                    ..
                }
            ) || is_cache(d)
        })
        .collect();
    disks.sort_by_key(|d| is_cache(d));
    disks
}

fn is_cache(disk: &StorageDisk) -> bool {
    matches!(disk.role, DiskRole::UnraidCache { .. })
}

/// ImportDisk alone cannot distinguish untouched parity from a VM disk.
pub(super) fn check_adoption(
    durable: &Durable,
    inventory: &[StorageDisk],
    data: &[ImportDisk],
    parity: &[ImportDisk],
) -> Result<(), Refusal> {
    check_import_identities(data, inventory)?;
    check_import_identities(parity, inventory)?;
    for disk in inventory {
        let is_data = data.iter().any(|d| d.id == disk.disk.id);
        let is_parity = parity.iter().any(|d| d.id == disk.disk.id);
        if !is_data && !is_parity {
            continue;
        }
        if disk.identity_shared {
            return Err(super::erase::shared_identity(disk));
        }
        durable.refuse_vm_disk(disk)?;
        if (is_data && !matches!(disk.role, DiskRole::UnraidData { .. }))
            || (is_parity && disk.role != DiskRole::UnraidParity)
        {
            return Err(Refusal("plan-stale", disk.disk.model.clone()));
        }
    }
    Ok(())
}

// A WWN can distinguish two disks whose serials give the same mapper name.
fn check_names(disks: &[&StorageDisk]) -> Result<(), Refusal> {
    let mut names = std::collections::BTreeSet::new();
    for disk in disks {
        if disk.identity_shared {
            return Err(erase::shared_identity(disk));
        }
        erase::stable_path(&PlannedDisk::of(disk))?;
        if !names.insert(mapper_name(&disk.disk.serial)) {
            return Err(Refusal(
                "disk-no-identity",
                "Two encrypted disks would use the same unlock name.".into(),
            ));
        }
    }
    Ok(())
}

fn mapped(disk: &StorageDisk) -> Result<bool, Refusal> {
    let part = erase::verify_partition(&format!("{}-part1", disk.by_id), &disk.by_id, 1)?;
    let path = format!("/dev/mapper/{}", mapper_name(&disk.disk.serial));
    let exists = std::path::Path::new(&path)
        .try_exists()
        .map_err(|e| Refusal("disk-changed", e.to_string()))?;
    if exists {
        erase::verify_mapper(&path, &part)?;
    }
    Ok(exists)
}

fn mode(disk: &StorageDisk) -> Result<&'static str, Refusal> {
    if !mapped(disk)? {
        return Ok("locked");
    }
    let path = format!("/dev/mapper/{}", mapper_name(&disk.disk.serial));
    let out = silent::output(None, "blockdev", &["--getro", &path])
        .filter(|o| o.status.success())
        .ok_or_else(|| Refusal("disk-changed", path.clone()))?;
    match out.stdout.trim_ascii() {
        b"0" => Ok("read-write"),
        b"1" => Ok("read-only"),
        _ => Err(Refusal("disk-changed", path)),
    }
}

fn unlock_one(disk: &StorageDisk, passphrase: &str, want: &str) -> Result<(), Refusal> {
    let current = mode(disk)?;
    if current == want {
        return Ok(());
    }
    let name = mapper_name(&disk.disk.serial);
    if current != "locked" {
        close(&name)?;
    }
    open(
        &format!("{}-part1", disk.by_id),
        &name,
        passphrase.as_bytes(),
        want == "read-only",
    )
}

/// Only the confirmed data members may switch to a writable mapping.
pub(super) fn promote(
    inventory: &[StorageDisk],
    data: &[ImportDisk],
    plan: &Value,
) -> Result<(), Refusal> {
    let selected: Vec<_> = encrypted_disks(inventory)
        .into_iter()
        .filter(|d| data.iter().any(|m| m.encrypted && m.id == d.disk.id))
        .collect();
    if selected.len() != data.iter().filter(|d| d.encrypted).count() {
        return Err(Refusal("plan-stale", "The encrypted disks changed.".into()));
    }
    if selected.is_empty() {
        return Ok(());
    }
    check_names(&selected)?;
    let part = |key: &str| plan[key].as_str().unwrap_or_default();
    let secret = super::encryption::PENDING_SECRETS.consume(
        part("prepId"),
        part("prepActor"),
        part("prepSession"),
    )?;
    for d in &selected {
        if mode(d)? != "read-only" || !secret.unraid.contains_key(&d.disk.id) {
            return Err(Refusal("plan-stale", "Unlock the disks again.".into()));
        }
    }
    // After a restart an array gets one password. A cache is adopted separately.
    let first = &secret.unraid[&selected[0].disk.id];
    for d in selected.iter().skip(1) {
        if first.as_bytes() != secret.unraid[&d.disk.id].as_bytes()
            && let Err(e) = test(&format!("{}-part1", d.by_id), first.as_bytes())
        {
            if e.0 != "passphrase-refused" {
                return Err(e);
            }
            return Err(Refusal(
                "passphrase-refused",
                "These disks use different passwords. Set one password that opens every array disk before taking them over. The cache can use a different password.".into(),
            ));
        }
    }
    for d in &selected {
        if let Err(e) = unlock_one(d, &secret.unraid[&d.disk.id], "read-write") {
            for disk in &selected {
                if mapped(disk).unwrap_or(false) {
                    let _ = close(&mapper_name(&disk.disk.serial));
                }
            }
            return Err(e);
        }
    }
    Ok(())
}

/// Both previews are read-only. Adoption also previews the cache.
pub fn unlock_candidate(
    state: &StateFiles,
    passphrase: &str,
    writable: bool,
    login: Option<(&str, &str)>,
) -> Result<Value, Refusal> {
    if state.runtime().imports.iter().any(|i| i.id == "unraid") {
        return Err(Refusal(
            "already-imported",
            "stop importing the array first".into(),
        ));
    }
    let durable = state.durable_checked()?;
    let inventory = inventory::gather(&durable)?;
    let mut disks = encrypted_disks(&inventory);
    check_names(&disks)?;
    if !writable {
        // A cache is only adopted.
        disks.retain(|d| !is_cache(d));
    }
    for disk in &disks {
        durable.refuse_vm_disk(disk)?;
        mapped(disk)?;
    }
    if disks.is_empty() {
        return Err(Refusal(
            "request-invalid",
            "no encrypted Unraid disk is connected".into(),
        ));
    }
    let want = "read-only";
    // A cache may use another passphrase. Leave successful disks open so
    // retrying with the other passphrase only attempts the remaining disks.
    use super::encryption::{LockedString, PENDING_SECRETS};
    let mut keys = login
        .map(|(session, actor)| PENDING_SECRETS.preview_keys(actor, session))
        .unwrap_or_default();
    keys.retain(|id, _| {
        disks
            .iter()
            .any(|d| &d.disk.id == id && mode(d).is_ok_and(|m| m == want))
    });
    let attempts: Vec<_> = disks
        .iter()
        .map(|d| {
            if login.is_some() && mode(d)? == want && !keys.contains_key(&d.disk.id) {
                test(&format!("{}-part1", d.by_id), passphrase.as_bytes())?;
            }
            unlock_one(d, passphrase, want)?;
            if login.is_some() && !keys.contains_key(&d.disk.id) {
                keys.insert(
                    d.disk.id.clone(),
                    LockedString::from_str_secret(passphrase)?,
                );
            }
            Ok(())
        })
        .collect();
    let outcomes = disks.into_iter().zip(attempts).map(|(disk, attempt)| {
        let actual = mode(disk);
        let error = attempt.err().or_else(|| actual.as_ref().err().cloned());
        (disk, actual.unwrap_or("unknown"), error)
    });
    let mut report = unlock_report(want, outcomes);
    if let Some((session, actor)) = login
        && !keys.is_empty()
    {
        let id = PENDING_SECRETS.hold_preview(actor, session, keys)?;
        if report.get("code").is_none() {
            report["prepId"] = id.into();
        }
    }
    Ok(report)
}

fn unlock_report<'a>(
    want: &str,
    outcomes: impl Iterator<Item = (&'a StorageDisk, &'static str, Option<Refusal>)>,
) -> Value {
    let mut disks = Vec::new();
    let mut messages = Vec::new();
    let mut failure = None;
    for (disk, actual, error) in outcomes {
        let kind = if is_cache(disk) {
            "Cache disk"
        } else {
            "Array disk"
        };
        let label = format!("{kind} {}", disk.disk.serial);
        let mut row = json!({"id": disk.disk.id, "mode": actual});
        if actual == want && error.is_none() {
            messages.push(format!("{label} is open ({actual})."));
        } else {
            let Refusal(code, reason) = error
                .unwrap_or_else(|| Refusal("disk-changed", "Check the disk and try again.".into()));
            failure.get_or_insert(code);
            row["code"] = json!(code);
            if code == "passphrase-refused" && actual == "locked" {
                messages.push(format!(
                    "{label} stayed locked. It didn't accept this password."
                ));
            } else {
                messages.push(format!("{label} ({actual}): {reason}"));
            }
        }
        disks.push(row);
    }
    match failure {
        Some(code) => json!({"code": code, "message": messages.join(" "), "disks": disks}),
        None => json!({"unlocked": want, "disks": disks}),
    }
}

/// Opens what else was adopted from another server with the passphrase that
/// just opened `pool`, so that it is typed once after a restart.
pub fn open_others(state: &StateFiles, pool: &str, passphrase: &str) {
    for other in state.durable().pools {
        if other.name == pool
            || super::health::pool_busy(&other.name)
            || super::mounted_at(&format!("{}/{}", super::POOL_ROOT, other.name))
        {
            continue;
        }
        let opened = if other.is_adopted_cache() {
            super::queries::unlock_btrfs(state, &other, passphrase)
        } else if other.array.as_ref().is_some_and(super::array::encrypted) {
            super::array::unlock(state, &other.name, passphrase).map(drop)
        } else {
            continue;
        };
        if let Err(e) = opened {
            tracing::info!(pool = other.name, code = e.0, "stays locked");
        }
    }
}

/// Locks a connected Unraid array's encrypted disks again.
pub fn lock_candidate(state: &StateFiles) -> Result<(), Refusal> {
    super::encryption::PENDING_SECRETS.cancel_previews();
    if state.runtime().imports.iter().any(|i| i.id == "unraid") {
        return Err(Refusal(
            "already-imported",
            "stop importing the array first".into(),
        ));
    }
    let inventory = inventory::gather(&state.durable_checked()?)?;
    let disks = encrypted_disks(&inventory);
    check_names(&disks)?;
    for disk in disks {
        if mapped(disk)? {
            close(&mapper_name(&disk.disk.serial))?;
        }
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
            silent: false,
        }
    }

    #[test]
    fn a_locked_cache_is_not_reported_as_an_unlocked_array() {
        let data = disk(
            "A",
            "a",
            DiskRole::UnraidData {
                filesystem: "xfs".into(),
                encrypted: true,
                unlocked: "read-write".into(),
            },
        );
        let cache = disk(
            "B",
            "b",
            DiskRole::UnraidCache {
                pool: "cache".into(),
                uuid: String::new(),
                unlocked: String::new(),
            },
        );
        let report = unlock_report(
            "read-write",
            [
                (&data, "read-write", None),
                (
                    &cache,
                    "locked",
                    Some(Refusal("passphrase-refused", String::new())),
                ),
            ]
            .into_iter(),
        );
        assert!(report.get("unlocked").is_none());
        assert_eq!(report["code"], "passphrase-refused");
        assert_eq!(report["disks"][0]["mode"], "read-write");
        assert_eq!(report["disks"][1]["mode"], "locked");
    }

    #[test]
    fn distinct_wwns_do_not_make_colliding_unlock_names_safe() {
        let a = disk("A-B", "/dev/disk/by-id/wwn-1", DiskRole::UnraidParity);
        let b = disk("A_B", "/dev/disk/by-id/wwn-2", DiskRole::UnraidParity);
        assert!(check_names(&[&a]).is_ok());
        assert_eq!(check_names(&[&a, &b]).unwrap_err().0, "disk-no-identity");
    }

    #[test]
    fn old_parity_given_to_a_vm_invalidates_adoption() {
        let mut inventory = [disk("P", "/dev/disk/by-id/ata-P", DiskRole::UnraidParity)];
        let parity = [super::super::import::import_disk(&inventory[0])];
        let durable = Durable::default();
        check_adoption(&durable, &inventory, &[], &parity).unwrap();
        inventory[0].role = DiskRole::Vm {
            vm: "desk".into(),
            pool: "cache".into(),
            away: false,
        };
        assert!(check_adoption(&durable, &inventory, &[], &parity).is_err());
    }

    #[test]
    fn writable_unlock_requires_readable_ownership_before_probing_disks() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("storage.json");
        std::fs::write(&path, b"{").unwrap();
        let state = StateFiles::new(path, dir.path().join("runtime.json"));
        let err = unlock_candidate(&state, "", true, None).unwrap_err();
        assert_eq!(err.0, "state-unreadable");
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
}
