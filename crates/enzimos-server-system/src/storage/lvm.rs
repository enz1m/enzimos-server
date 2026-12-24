//! Read-only imports of a Proxmox host's LVM volume group: its root volume
//! (with ISO images and backups under /var/lib/vz) and the thin volumes of
//! its containers and VMs.
//!
//! The volume group is activated and every volume is made read-only at the
//! block layer before anything opens it, so nothing can write to the
//! volumes and the thin pool has nothing to record. A volume holding a file
//! system is mounted read-only without journal replay; a VM disk with a
//! partition table goes through a read-only loop device and each partition's
//! file system is mounted the same way.

use std::collections::BTreeSet;

use enzimos_server_protocol::{DiskRole, ImportCandidate, ImportKind, ImportNote, StorageDisk};

use super::state::{ActiveImport, Runtime};
use super::{run, try_run};
use crate::operation::Refusal;

/// LVM's own name rules, kept to the safe subset.
pub fn valid_vg(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && !name.starts_with('-')
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"+_.-".contains(&b))
}

/// Names more than one connected volume group has. LVM keeps the name in the
/// group's metadata and names its devices after it, so such a group can't be
/// activated under another name without writing to its disks.
pub fn shared_names(inventory: &[StorageDisk]) -> BTreeSet<String> {
    if !inventory
        .iter()
        .any(|d| matches!(d.role, DiskRole::ProxmoxLvmThin { .. }))
    {
        return BTreeSet::new();
    }
    let listing =
        super::silent::lvm("vgs", &["--noheadings", "-o", "vg_name,vg_uuid"]).unwrap_or_default();
    let mut seen = BTreeSet::new();
    listing
        .lines()
        .filter_map(|l| l.split_whitespace().next())
        .filter(|name| !seen.insert(*name))
        .map(str::to_owned)
        .collect()
}

/// One candidate per Proxmox volume group found on the disks.
pub fn candidates(
    inventory: &[StorageDisk],
    runtime: &Runtime,
    shared: &BTreeSet<String>,
) -> Vec<ImportCandidate> {
    let mut groups: std::collections::BTreeMap<String, Vec<String>> = Default::default();
    for disk in inventory {
        if let DiskRole::ProxmoxLvmThin { volume_group } = &disk.role {
            groups
                .entry(volume_group.clone())
                .or_default()
                .push(disk.disk.id.clone());
        }
    }
    groups
        .into_iter()
        .map(|(vg, disks)| {
            let id = format!("lvm-{vg}");
            let active = runtime.imports.iter().find(|i| i.id == id);
            let clash = active.is_none() && shared.contains(&vg);
            let mut notes = vec![ImportNote::new("lvm-volumes", "")];
            if clash {
                notes.insert(0, ImportNote::new("lvm-name-shared", vg.clone()));
            }
            ImportCandidate {
                importable: active.is_none() && valid_vg(&vg) && !clash,
                notes,
                imported: active.is_some(),
                shares: active
                    .map(|a| a.shares.iter().map(|s| s.name.clone()).collect())
                    .unwrap_or_default(),
                id,
                kind: ImportKind::LvmVolumeGroup,
                name: vg,
                import_name: String::new(),
                disks,
                untouched_disks: Vec::new(),
                missing: Vec::new(),
                encrypted: false,
                unlocked: String::new(),
                locked_datasets: Vec::new(),
            }
        })
        .collect()
}

/// Activates a volume group and makes every volume read-only at the block
/// layer before anything opens it. A thin pool can't be activated read-only
/// (its metadata device must be writable), but with no writes to its volumes
/// it writes nothing. `thin_check` runs without clearing a pool's
/// needs-check flag, which would be a write.
pub fn activate_read_only(vg: &str) -> Result<(), Refusal> {
    // Already active (by hand, or by an LVM without this system's masked
    // auto-activation rule): start over.
    let _ = try_run("vgchange", &["-an", vg]);
    run(
        "import-failed",
        "vgchange",
        &["--config", "global/thin_check_options=[\"-q\"]", "-ay", vg],
    )?;
    let paths = run(
        "import-failed",
        "lvs",
        &[
            "--noheadings",
            "-o",
            "lv_path",
            "-S",
            "lv_active=active",
            vg,
        ],
    )?;
    for path in paths.lines().map(str::trim).filter(|p| !p.is_empty()) {
        if let Err(e) = run("import-failed", "blockdev", &["--setro", path]) {
            let _ = try_run("vgchange", &["-an", vg]);
            return Err(e);
        }
    }
    Ok(())
}

/// A volume of the group worth showing: its name and device.
#[derive(Debug, PartialEq, Eq)]
pub struct Volume {
    pub name: String,
    pub path: String,
}

/// Parses `lvs --noheadings --separator : -o lv_name,lv_path,segtype,lv_attr`:
/// thin and linear volumes, without the thin pool, its internal volumes, swap
/// or snapshots.
pub fn parse_lvs(output: &str) -> Vec<Volume> {
    output
        .lines()
        .filter_map(|line| {
            let f: Vec<&str> = line.trim().split(':').collect();
            let [name, path, segtype, attr] = f.as_slice() else {
                return None;
            };
            let wanted = matches!(*segtype, "thin" | "linear")
                && !path.is_empty()
                && !name.starts_with('[')
                && !name.starts_with("snap_")
                && *name != "swap"
                && !attr.starts_with(['s', 'S', 't']);
            wanted.then(|| Volume {
                name: (*name).to_owned(),
                path: (*path).to_owned(),
            })
        })
        .collect()
}

/// Read-only mount options that replay no journal.
fn options(filesystem: &str) -> Option<&'static str> {
    match filesystem {
        "ext4" | "ext3" => Some("ro,noload,nodev,nosuid,noexec"),
        "ext2" => Some("ro,nodev,nosuid,noexec"),
        "xfs" => Some("ro,norecovery,nouuid,nodev,nosuid,noexec"),
        "btrfs" => Some("ro,rescue=nologreplay,nodev,nosuid,noexec"),
        "vfat" | "exfat" => Some("ro,nodev,nosuid,noexec"),
        "ntfs" | "ntfs3" => Some("ro,nodev,nosuid,noexec"),
        _ => None,
    }
}

fn filesystem_of(device: &str) -> String {
    try_run("blkid", &["-p", "-o", "value", "-s", "TYPE", device])
        .unwrap_or_default()
        .trim()
        .to_owned()
}

fn mount(device: &str, filesystem: &str, target: &str) -> Result<bool, Refusal> {
    let Some(options) = options(filesystem) else {
        return Ok(false);
    };
    std::fs::create_dir_all(target).map_err(|e| Refusal("command-failed", e.to_string()))?;
    let fs = if filesystem == "ntfs" {
        "ntfs3"
    } else {
        filesystem
    };
    run(
        "import-failed",
        "mount",
        &["-t", fs, "-o", options, device, target],
    )?;
    Ok(true)
}

/// Mounts every volume's file systems read-only under `root/volumes`.
/// Returns (folder, path) for each, to share.
pub fn mount_volumes(
    vg: &str,
    root: &str,
    active: &mut ActiveImport,
) -> Result<Vec<(String, String)>, Refusal> {
    for module in ["ext4", "xfs", "btrfs", "loop"] {
        let _ = try_run("modprobe", &[module]);
    }
    let listing = run(
        "import-failed",
        "lvs",
        &[
            "--noheadings",
            "--separator",
            ":",
            "-o",
            "lv_name,lv_path,segtype,lv_attr",
            vg,
        ],
    )?;
    let mut folders = Vec::new();
    for volume in parse_lvs(&listing) {
        let base = format!("{root}/volumes/{}", volume.name);
        let filesystem = filesystem_of(&volume.path);
        if mount(&volume.path, &filesystem, &base)? {
            active.mounts.push(base.clone());
            folders.push((volume.name.clone(), base));
            continue;
        }
        // A VM disk: its partitions, through a read-only loop device.
        let has_table = try_run(
            "blkid",
            &["-p", "-o", "value", "-s", "PTTYPE", &volume.path],
        )
        .is_some_and(|t| !t.trim().is_empty());
        if !has_table {
            continue;
        }
        let device = run(
            "import-failed",
            "losetup",
            &[
                "--read-only",
                "--partscan",
                "--find",
                "--show",
                &volume.path,
            ],
        )?
        .trim()
        .to_owned();
        active.loops.push(device.clone());
        let _ = try_run("udevadm", &["settle"]);
        let name = device.trim_start_matches("/dev/").to_owned();
        let mut parts: Vec<String> = std::fs::read_dir(format!("/sys/block/{name}"))
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| {
                let n = e.file_name().to_string_lossy().into_owned();
                n.starts_with(&format!("{name}p")).then_some(n)
            })
            .collect();
        parts.sort();
        for part in parts {
            let number = part.rsplit('p').next().unwrap_or_default();
            let device = format!("/dev/{part}");
            let target = format!("{base}-part{number}");
            if mount(&device, &filesystem_of(&device), &target)? {
                active.mounts.push(target.clone());
                folders.push((format!("{}-part{number}", volume.name), target));
            }
        }
    }
    Ok(folders)
}
