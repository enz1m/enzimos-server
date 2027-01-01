//! What a VM backup must contain, and how a restore turns it into a VM.

use std::collections::BTreeSet;

use enzimos_server_protocol::{
    PoolKind, VmBackupFile, VmConfig, VmDisk, VmDiskSource, VmFirmware, VmImageFormat,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::names::{valid_disk_id, valid_mac, valid_pool_name, valid_uuid, valid_vm_name};
use crate::{Problem, problem};

/// Must stay readable for good, like every later one: a backup can be the only copy of a VM.
const SCHEMA: u32 = 1;
pub const NEWER: &str =
    "This backup was made by a newer version of enzimOS Server. Update this server first.";

/// `manifest.json`, written last: a backup without it is incomplete.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Manifest {
    pub schema: u32,
    pub config: VmConfig,
    pub files: Vec<VmBackupFile>,
    pub created_at: i64,
    /// Made by the schedule. Backups without this mark are never removed automatically.
    #[serde(default)]
    pub scheduled: bool,
}

pub const CONFIG: &str = "vm.json";
pub const NVRAM: &str = "nvram.fd";
pub const TPM: &str = "tpm.tar";

/// Reads `manifest.json`. A newer one is told by its schema alone, because
/// nothing else in it has to be known here.
pub fn parse_manifest(bytes: &[u8]) -> Result<Manifest, Problem> {
    let damaged = |e: serde_json::Error| problem("backup-damaged", e.to_string());
    let value: Value = serde_json::from_slice(bytes).map_err(damaged)?;
    if value["schema"].as_u64().is_some_and(|n| n > SCHEMA.into()) {
        return Err(problem("backup-newer", NEWER));
    }
    serde_json::from_value(value).map_err(damaged)
}

/// Exactly the files a backup of `config` holds.
pub fn expected_files(config: &VmConfig) -> BTreeSet<String> {
    let mut out = BTreeSet::from([CONFIG.to_owned()]);
    if config.firmware != VmFirmware::Bios {
        out.insert(NVRAM.to_owned());
    }
    if config.tpm {
        out.insert(TPM.to_owned());
    }
    for d in &config.disks {
        if matches!(d.source, VmDiskSource::Volume { .. }) {
            out.insert(format!("{}.qcow2", d.id));
        }
    }
    out
}

/// The identities and names a configuration loaded from disk must have
/// before anything is built from it.
pub fn check_config_shape(c: &VmConfig) -> Result<(), Problem> {
    let bad = |what: &str| {
        Err(problem(
            "backup-damaged",
            format!("the configuration has {what}"),
        ))
    };
    if !valid_vm_name(&c.name) {
        return bad("an invalid name");
    }
    if !valid_pool_name(&c.pool) {
        return bad("an invalid pool");
    }
    if !c.uuid.is_empty() && !valid_uuid(&c.uuid) {
        return bad("an invalid UUID");
    }
    let mut ids = BTreeSet::new();
    for d in &c.disks {
        if !valid_disk_id(&d.id) || !ids.insert(d.id.as_str()) {
            return bad("an invalid or repeated disk id");
        }
    }
    if c.networks
        .iter()
        .any(|n| !n.mac.is_empty() && !valid_mac(&n.mac))
    {
        return bad("an invalid MAC address");
    }
    Ok(())
}

/// Checks a manifest against the backup's id (`vm`) and the `vm.json` stored beside it.
pub fn check_manifest(m: &Manifest, vm: &str, stored: &VmConfig) -> Result<(), Problem> {
    if m.schema != SCHEMA {
        return Err(problem(
            "backup-damaged",
            format!("unknown backup format {}", m.schema),
        ));
    }
    check_config_shape(&m.config)?;
    if m.config.name != vm {
        return Err(problem(
            "backup-damaged",
            format!("the backup of {vm} holds {}", m.config.name),
        ));
    }
    if &m.config != stored {
        return Err(problem(
            "backup-damaged",
            "vm.json differs from the manifest",
        ));
    }
    let listed: Vec<&str> = m.files.iter().map(|f| f.name.as_str()).collect();
    let unique: BTreeSet<String> = listed.iter().map(|s| (*s).to_owned()).collect();
    if unique.len() != listed.len() {
        return Err(problem("backup-damaged", "a file is listed twice"));
    }
    if m.files.iter().any(|f| {
        f.sha256.len() != 64
            || !f.sha256.bytes().all(|b| b.is_ascii_hexdigit())
            || f.name.contains('/')
    }) {
        return Err(problem("backup-damaged", "a file entry is malformed"));
    }
    let expected = expected_files(&m.config);
    if unique != expected {
        let missing: Vec<&String> = expected.difference(&unique).collect();
        let extra: Vec<&String> = unique.difference(&expected).collect();
        return Err(problem(
            "backup-damaged",
            format!(
                "the backup's files do not match its VM (missing {missing:?}, unexpected {extra:?})"
            ),
        ));
    }
    Ok(())
}

/// Checks `qemu-img info --output=json` of a backup image: qcow2, with no
/// backing file or external data file that would make QEMU read elsewhere.
pub fn check_image_info(info: &Value) -> Result<(), Problem> {
    if info["format"] != "qcow2" {
        return Err(problem(
            "backup-damaged",
            format!("a disk image is {}, not qcow2", info["format"]),
        ));
    }
    let external = !info["backing-filename"].is_null()
        || !info["full-backing-filename"].is_null()
        || !info["format-specific"]["data"]["data-file"].is_null();
    if external {
        return Err(problem(
            "backup-damaged",
            "a disk image refers to another file",
        ));
    }
    Ok(())
}

/// Checks `tar -tvf` output of the TPM archive: only directories and regular files, all below
/// `tpm/`, no parent references. Checks a TPM archive: `verbose` is `tar -tvf` (for each member's
/// type), `names` is `tar -tf --quoting-style=escape` (each member's exact name, one per line,
/// anything unusual escaped). Only directories and regular files under `tpm/` pass.
pub fn check_tpm_listing(verbose: &str, names: &str) -> Result<(), Problem> {
    let kinds: Vec<char> = verbose
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| l.chars().next().unwrap_or('?'))
        .collect();
    let names: Vec<&str> = names.lines().filter(|l| !l.is_empty()).collect();
    if kinds.len() != names.len() {
        return Err(problem("backup-damaged", "the TPM archive cannot be read"));
    }
    for (kind, name) in kinds.into_iter().zip(names) {
        let safe_name = (name == "tpm/" || name.starts_with("tpm/"))
            && !name.contains('\\')
            && !name.split('/').any(|part| part == "..");
        if !matches!(kind, '-' | 'd') || !safe_name {
            return Err(problem(
                "backup-damaged",
                format!("the TPM archive holds {name}"),
            ));
        }
    }
    Ok(())
}

/// What a restore brings back besides the disks. Only the same VM, restored after the original is
/// gone, gets its UEFI variables and TPM back; a new VM made from a backup must not share the
/// original's TPM keys and enrolled firmware state with it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Carried {
    pub nvram: bool,
    pub tpm: bool,
}

pub fn carried(backup: &VmConfig, keep_identity: bool) -> Carried {
    Carried {
        nvram: keep_identity && backup.firmware != VmFirmware::Bios,
        tpm: keep_identity && backup.tpm,
    }
}

/// Raises the size of a disk to that of its image. Older backups can hold a smaller one.
pub fn fit(disk: &mut VmDisk, image: u64) {
    if let VmDiskSource::Volume { size_bytes, .. } = &mut disk.source
        && image > *size_bytes
        && crate::validate::valid_disk_size(image)
    {
        *size_bytes = image;
    }
}

/// Physical storage must fit even an image whose exact size is not a valid setting.
pub fn allocate(disk: &mut VmDisk, image: u64) {
    if let VmDiskSource::Volume { size_bytes, .. } = &mut disk.source
        && image > *size_bytes
    {
        *size_bytes = image.checked_next_multiple_of(crate::MIB).unwrap_or(image);
    }
}

/// The VM a restore creates. `keep_identity` restores the same VM (its UUID, MACs, schedule)
/// after the original is gone; otherwise it is a new VM. Physical disks and passthrough devices
/// stay out: they were never in the backup, and the hardware may be gone. Image formats follow
/// the destination: ZFS holds disks as raw volumes.
pub fn restore_config(
    backup: &VmConfig,
    name: &str,
    pool: &str,
    kind: PoolKind,
    keep_identity: bool,
    new_uuid: impl FnOnce() -> String,
    mut new_mac: impl FnMut() -> String,
) -> VmConfig {
    let mut c = backup.clone();
    c.name = name.to_owned();
    c.pool = pool.to_owned();
    c.disks
        .retain(|d| matches!(d.source, VmDiskSource::Volume { .. }));
    for d in &mut c.disks {
        if let VmDiskSource::Volume { format, .. } = &mut d.source
            && kind == PoolKind::Zfs
        {
            *format = VmImageFormat::Raw;
        }
    }
    for drive in &mut c.cdroms {
        drive.iso.clear();
        drive.sha256.clear();
        drive.transfer.clear();
    }
    c.pci.clear();
    c.mdev.clear();
    // A USB selector matches any device with the same ids; whatever is
    // plugged in now is chosen again, also for the same VM.
    c.usb.clear();
    if !keep_identity {
        c.uuid = new_uuid();
        for nic in &mut c.networks {
            nic.mac = new_mac();
        }
        c.backup_schedule = None;
        c.autostart.enabled = false;
    }
    c
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::presets::preset;
    use enzimos_server_protocol::{VmDisk, VmDiskBus, VmOs, VmPci, VmUsb};

    fn config() -> VmConfig {
        let mut c = preset(VmOs::Windows11, "win11", "tank", "", &[]);
        c.uuid = "6f1b1e0a-8f3c-4d2e-9a7b-0c1d2e3f4a5b".into();
        c
    }

    fn file(name: &str) -> VmBackupFile {
        VmBackupFile {
            name: name.into(),
            size_bytes: 1,
            sha256: "a".repeat(64),
        }
    }

    fn manifest(c: &VmConfig, names: &[&str]) -> Manifest {
        Manifest {
            schema: 1,
            config: c.clone(),
            files: names.iter().map(|n| file(n)).collect(),
            created_at: 1,
            scheduled: false,
        }
    }

    #[test]
    fn only_the_same_vm_gets_its_tpm_and_firmware_back() {
        let mut c = config();
        c.tpm = true;
        c.firmware = VmFirmware::UefiSecureBoot;
        assert_eq!(
            carried(&c, true),
            Carried {
                nvram: true,
                tpm: true
            }
        );
        assert_eq!(
            carried(&c, false),
            Carried {
                nvram: false,
                tpm: false
            }
        );
        c.firmware = VmFirmware::Bios;
        c.tpm = false;
        assert_eq!(
            carried(&c, true),
            Carried {
                nvram: false,
                tpm: false
            }
        );
    }

    #[test]
    fn backup_checks_configuration_file_lists_and_external_references() {
        let c = config();
        for names in [
            &[][..],
            &["vm.json", "nvram.fd", "disk0.qcow2"][..],
            &[
                "vm.json",
                "nvram.fd",
                "tpm.tar",
                "disk0.qcow2",
                "disk1.qcow2",
            ][..],
        ] {
            let e = check_manifest(&manifest(&c, names), "win11", &c).unwrap_err();
            assert_eq!(e.0, "backup-damaged", "{names:?}");
        }
        let dup = manifest(
            &c,
            &["vm.json", "vm.json", "nvram.fd", "tpm.tar", "disk0.qcow2"],
        );
        assert!(check_manifest(&dup, "win11", &c).is_err());
        let traversal = manifest(&c, &["vm.json", "nvram.fd", "tpm.tar", "../disk0.qcow2"]);
        assert!(check_manifest(&traversal, "win11", &c).is_err());
        inconsistent_configs_are_refused();
        {
            assert!(check_image_info(&serde_json::json!({"format": "qcow2"})).is_ok());
            assert!(check_image_info(&serde_json::json!({"format": "raw"})).is_err());
            assert!(
                check_image_info(
                    &serde_json::json!({"format": "qcow2", "backing-filename": "/dev/sda"})
                )
                .is_err()
            );
            assert!(
                check_image_info(
                    &serde_json::json!({"format": "qcow2", "format-specific": {"data": {"data-file": "/etc/shadow"}}})
                )
                .is_err()
            );
        }
    }

    fn inconsistent_configs_are_refused() {
        let c = config();
        let m = manifest(&c, &["vm.json", "nvram.fd", "tpm.tar", "disk0.qcow2"]);
        let mut stored = c.clone();
        stored.disks.push(VmDisk {
            id: "disk1".into(),
            bus: VmDiskBus::Virtio,
            source: VmDiskSource::Volume {
                size_bytes: 1 << 30,
                format: VmImageFormat::Raw,
            },
        });
        assert!(
            check_manifest(&m, "win11", &stored)
                .unwrap_err()
                .1
                .contains("differs")
        );
        assert!(
            check_manifest(&m, "other", &c).is_err(),
            "a backup filed under another VM"
        );
        let mut evil = c.clone();
        evil.disks[0].id = "../../etc/x".into();
        let m = manifest(
            &evil,
            &["vm.json", "nvram.fd", "tpm.tar", "../../etc/x.qcow2"],
        );
        assert!(check_manifest(&m, "win11", &evil).is_err());
        let mut other_schema = manifest(&c, &["vm.json", "nvram.fd", "tpm.tar", "disk0.qcow2"]);
        other_schema.schema = 2;
        assert!(check_manifest(&other_schema, "win11", &c).is_err());
    }

    #[test]
    fn tpm_archives_hold_only_tpm_files() {
        let good = "drwx------ tss/tss 0 2031-05-04 08:09 tpm/\n-rw------- tss/tss 9300 2031-05-04 08:09 tpm/tpm2-00.permall\n";
        assert!(check_tpm_listing(good, "tpm/\ntpm/tpm2-00.permall\n").is_ok());
        for (verbose, names) in [
            (
                "-rw-r--r-- root/root 1 2031-05-04 08:09 etc/passwd\n",
                "etc/passwd\n",
            ),
            (
                "lrwxrwxrwx root/root 0 2031-05-04 08:09 tpm/x -> /etc/shadow\n",
                "tpm/x\n",
            ),
            (
                "hrw-r--r-- root/root 0 2031-05-04 08:09 tpm/x link to tpm/y\n",
                "tpm/x\n",
            ),
            (
                "-rw-r--r-- root/root 1 2031-05-04 08:09 tpm/../../etc/x\n",
                "tpm/../../etc/x\n",
            ),
            (
                "brw-r--r-- root/root 8,0 2031-05-04 08:09 tpm/sda\n",
                "tpm/sda\n",
            ),
            (
                "-rw-r--r-- root/root 1 2031-05-04 08:09 other tpm/file\n",
                "other tpm/file\n",
            ),
            (
                "-rw-r--r-- root/root 1 2031-05-04 08:09 tpm/a\\nb\n",
                "tpm/a\\nb\n",
            ),
            (good, "tpm/\n"),
        ] {
            assert!(check_tpm_listing(verbose, names).is_err(), "{names}");
        }
    }

    #[test]
    fn restores_follow_the_destination() {
        let mut c = config();
        c.pool = "fast".into();
        c.cdroms.push(c.cdroms[0].clone());
        c.cdroms[0].iso = "install.iso".into();
        c.cdroms[0].sha256 = "a".repeat(64);
        c.cdroms[1].iso = "drivers.iso".into();
        c.cdroms[1].transfer = "download".into();
        c.disks[0].source = VmDiskSource::Volume {
            size_bytes: 1 << 30,
            format: VmImageFormat::Qcow2,
        };
        c.disks.push(VmDisk {
            id: "disk1".into(),
            bus: VmDiskBus::Sata,
            source: VmDiskSource::Physical {
                disk_id: "x".into(),
                by_id: "/dev/disk/by-id/x".into(),
                model: "m".into(),
                serial: "s".into(),
                size_bytes: 1,
            },
        });
        c.pci = vec![VmPci {
            address: "0000:02:00.0".into(),
            vendor_id: "10de".into(),
            device_id: "1".into(),
            name: "g".into(),
            rom: String::new(),
            rom_sha256: String::new(),
            path: String::new(),
            serial: String::new(),
        }];
        c.usb = vec![VmUsb {
            vendor_id: "046d".into(),
            product_id: "c52b".into(),
            name: "r".into(),
            serial: String::new(),
            port: String::new(),
        }];
        c.autostart.enabled = true;
        let r = restore_config(
            &c,
            "copy",
            "tank",
            PoolKind::Zfs,
            false,
            || "u".into(),
            || "52:54:00:00:00:09".into(),
        );
        assert_eq!(
            (r.name.as_str(), r.pool.as_str(), r.uuid.as_str()),
            ("copy", "tank", "u")
        );
        assert_eq!(r.disks.len(), 1);
        assert!(
            matches!(
                r.disks[0].source,
                VmDiskSource::Volume {
                    format: VmImageFormat::Raw,
                    ..
                }
            ),
            "qcow2 becomes a raw zvol"
        );
        assert!(r.pci.is_empty() && r.usb.is_empty() && !r.autostart.enabled);
        assert_eq!(r.networks[0].mac, "52:54:00:00:00:09");
        let same = restore_config(
            &c,
            "win11",
            "fast",
            PoolKind::Btrfs,
            true,
            || unreachable!(),
            || unreachable!(),
        );
        assert!(matches!(
            same.disks[0].source,
            VmDiskSource::Volume {
                format: VmImageFormat::Qcow2,
                ..
            }
        ));
        for restored in [&r, &same] {
            assert_eq!(restored.cdroms.len(), c.cdroms.len());
            assert!(
                restored
                    .cdroms
                    .iter()
                    .all(|d| d.iso.is_empty() && d.sha256.is_empty() && d.transfer.is_empty())
            );
        }
        assert_eq!(same.uuid, c.uuid);
        assert!(same.pci.is_empty(), "passthrough devices are chosen again");
        assert!(
            same.usb.is_empty(),
            "USB devices are chosen again, also for the same VM"
        );
    }
}
