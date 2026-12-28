use super::{Profile, Result, StateFiles};
use crate::storage::{
    burnin,
    inventory::{self, Block},
    try_run,
};
use enzimos_server_protocol::{DiskRole, StorageDisk};
use std::{
    fs::{self, File},
    os::fd::AsRawFd,
};

fn select(d: &StorageDisk) -> Result<&str> {
    if !d.identity_shared
        && !d.disk.id.starts_with("name-")
        && !d.by_id.is_empty()
        && let DiskRole::PlainData { filesystem, .. } = &d.role
        && matches!(
            filesystem.as_str(),
            "ext4" | "ntfs" | "exfat" | "btrfs" | "xfs"
        )
    {
        return Ok(filesystem);
    }
    Err("Choose an unmounted, unassigned disk with a unique ID and a supported filesystem".into())
}
fn volume<'a>(disk: &'a Block, kind: &str, rw: bool) -> Result<&'a Block> {
    let part = match disk.children.as_slice() {
        [] if disk.pttype.is_empty() => disk,
        [part] if disk.fstype.is_empty() && part.kind == "part" && part.children.is_empty() => part,
        _ => return Err("Only a single filesystem is supported".into()),
    };
    if disk.kind != "disk"
        || part.fstype != kind
        || part.uuid.is_empty()
        || !disk.mountpoints.is_empty()
        || !part.mountpoints.is_empty()
        || (rw && (disk.read_only || part.read_only))
    {
        return Err("The disk changed, is mounted or is write protected".into());
    }
    Ok(part)
}
fn sequence(name: &str) -> Result<String> {
    Ok(
        fs::read_to_string(format!("/sys/class/block/{name}/diskseq"))?
            .trim()
            .to_owned(),
    )
}
fn stable(p: &Profile) -> bool {
    sequence(&p.device).is_ok_and(|s| s == p.sequence)
        && fs::canonicalize(&p.by_id)
            .is_ok_and(|d| d == std::path::Path::new("/dev").join(&p.device))
}
pub(super) fn present(p: &Profile) -> bool {
    let source = std::path::Path::new("/dev").join(&p.volume);
    stable(p)
        && !p.uuid.is_empty()
        && fs::canonicalize(format!("/dev/disk/by-uuid/{}", p.uuid)).is_ok_and(|v| v == source)
        && (p.part_uuid.is_empty()
            || fs::canonicalize(format!("/dev/disk/by-partuuid/{}", p.part_uuid))
                .is_ok_and(|v| v == source))
}
fn fingerprint(disk: &Block, v: &Block, link: &str, seq: &str) -> String {
    use sha2::{Digest, Sha256};
    let fields = serde_json::json!([
        super::boot(),
        seq,
        link,
        disk.name,
        disk.raw["wwn"],
        disk.raw["serial"],
        v.name,
        v.fstype,
        v.uuid,
        v.raw["partuuid"]
    ]);
    data_encoding::HEXLOWER.encode(&Sha256::digest(fields.to_string()))
}
fn scan(path: Option<&str>) -> Result<Vec<Block>> {
    let mut args = vec![
        "--json",
        "--bytes",
        "--tree",
        "-o",
        "NAME,TYPE,WWN,SERIAL,FSTYPE,UUID,PARTUUID,PTTYPE,RO,MOUNTPOINTS",
    ];
    args.extend(path);
    let listing = try_run("lsblk", &args).ok_or("Disk scan failed")?;
    let tree: serde_json::Value = serde_json::from_str(&listing)?;
    Ok(tree["blockdevices"]
        .as_array()
        .ok_or("Missing disk list")?
        .iter()
        .map(Block::from_lsblk)
        .collect())
}
fn disk_id(disk: &Block) -> String {
    crate::query::disk(&disk.raw, &serde_json::Value::Null).id
}
// Capture diskseq before lsblk and recheck after resolving udev links. This
// selection must survive the subsequent, potentially slow, ownership scan.
pub(super) fn identities() -> Result<std::collections::BTreeMap<String, String>> {
    use std::collections::BTreeMap;
    let before: BTreeMap<_, _> = fs::read_dir("/sys/block")?
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            Some((name.clone(), sequence(&name).ok()?))
        })
        .collect();
    let disks = scan(None)?;
    let links = inventory::by_id_links(std::path::Path::new("/dev/disk/by-id"));
    let mut ids = BTreeMap::new();
    for d in disks {
        let (Some(seq), Some(link)) = (before.get(&d.name), links.get(&d.name)) else {
            continue;
        };
        let part = d.children.first().unwrap_or(&d);
        if let Ok(v) = volume(&d, &part.fstype, false)
            && sequence(&d.name).ok().as_ref() == Some(seq)
        {
            ids.insert(disk_id(&d), fingerprint(&d, v, link, seq));
        }
    }
    Ok(ids)
}
fn single_btrfs(device: &str) -> bool {
    try_run("btrfs", &["inspect-internal", "dump-super", device]).is_some_and(|s| {
        s.lines()
            .any(|l| l.split_whitespace().eq(["num_devices", "1"]))
    })
}
/// Whether btrfs was copying this file system to another disk when that
/// stopped. Opened for writing, it would go on and leave a part out.
fn copy_paused(uuid: &str) -> bool {
    let tag = format!("UUID={uuid}");
    try_run("blkid", &["-c", "/dev/null", "-t", &tag, "-o", "device"])
        .unwrap_or_default()
        .lines()
        .filter_map(|d| try_run("btrfs", &["inspect-internal", "dump-super", d.trim()]))
        .any(|s| {
            s.lines()
                .any(|l| l.split_whitespace().eq(["dev_item.devid", "0"]))
        })
}
fn options(kind: &str, rw: bool) -> Result<String> {
    Ok(match (kind, rw) {
        ("ext4", false) => "noload".into(),
        ("xfs", false) => "norecovery".into(),
        ("btrfs", false) => "rescue=nologreplay".into(),
        ("ntfs" | "exfat", _) => format!("gid={},umask=0007", super::gid()?),
        _ => String::new(),
    })
}

pub(super) fn attach(state: &StateFiles, p: &mut Profile, returning: bool) -> Result<()> {
    let durable = state.durable_checked().map_err(|e| e.1)?;
    let selected = identities()?;
    let disks = inventory::gather(&durable).map_err(|e| e.1)?;
    let d = disks
        .iter()
        .find(|d| d.disk.id == p.disk)
        .ok_or("Disk is no longer attached")?;
    let kind = select(d)?;
    if returning {
        p.identity = selected
            .get(&p.disk)
            .ok_or("Disk is no longer attached")?
            .clone();
    }
    if selected.get(&p.disk) != Some(&p.identity) {
        return Err("Disk identity changed. Refresh the disk list.".into());
    }
    burnin::guard([(p.disk.as_str(), d.by_id.as_str())]).map_err(|e| e.1)?;
    p.device = d.disk.name.clone();
    p.sequence = sequence(&p.device)?;
    let _whole = File::open(&d.by_id)?;
    let listing = scan(Some(&d.by_id))?;
    let [disk] = listing.as_slice() else {
        return Err("Disk identity changed".into());
    };
    let v = volume(disk, kind, p.write)?;
    if returning
        && (p.by_id != d.by_id
            || p.filesystem != kind
            || p.uuid != v.uuid
            || p.part_uuid != v.raw["partuuid"].as_str().unwrap_or_default())
    {
        return Err("The backup disk changed. Check the disk under Disks.".into());
    }
    p.by_id = d.by_id.clone();
    p.uuid = v.uuid.clone();
    p.part_uuid = v.raw["partuuid"].as_str().unwrap_or_default().into();
    p.volume = v.name.clone();
    if disk.name != p.device
        || disk_id(disk) != p.disk
        || fingerprint(disk, v, &d.by_id, &p.sequence) != p.identity
        || !present(p)
    {
        return Err("Disk identity changed. Refresh the disk list.".into());
    }
    let pin = File::open(format!("/dev/{}", v.name))?;
    let device = format!("/proc/{}/fd/{}", std::process::id(), pin.as_raw_fd());
    if kind == "btrfs" && p.write && copy_paused(&v.uuid) {
        return Err("Copying this file system to another disk was interrupted. Connect it read-only to copy your files.".into());
    }
    let driver = if kind == "ntfs" { "ntfs3" } else { kind };
    let opts = options(kind, p.write)?;
    if try_run("blkid", &["-p", "-s", "UUID", "-o", "value", &device])
        .as_deref()
        .map(str::trim)
        != Some(&v.uuid)
        || (kind == "btrfs"
            && (!single_btrfs(&device) || durable.pools.iter().any(|pool| pool.uuid == v.uuid)))
        || !present(p)
    {
        return Err("Cannot verify a standalone filesystem".into());
    }
    p.filesystem = kind.into();
    super::mount_fs(
        &format!("/proc/self/fd/{}", pin.as_raw_fd()),
        p,
        driver,
        &opts,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn replacement_between_inventory_and_link_lookup_invalidates_selection() {
        let mut disk = Block::from_lsblk(
            &json!({"name":"sdb","type":"disk","serial":"old","fstype":"ext4","uuid":"original","partuuid":"one"}),
        );
        let original = fingerprint(&disk, &disk, "usb-old", "31");
        let mut replacement = disk.clone();
        replacement.raw["serial"] = json!("new");
        assert_ne!(disk_id(&disk), disk_id(&replacement));
        assert_ne!(
            original,
            fingerprint(&replacement, &replacement, "usb-old", "31")
        );
        assert_ne!(original, fingerprint(&disk, &disk, "usb-new", "31"));
        assert_ne!(original, fingerprint(&disk, &disk, "usb-old", "32"));
        disk.raw["partuuid"] = json!("two");
        assert_ne!(original, fingerprint(&disk, &disk, "usb-old", "31"));
        disk.raw["partuuid"] = json!("one");
        disk.uuid = "other".into();
        assert_ne!(original, fingerprint(&disk, &disk, "usb-old", "31"));
    }

    #[test]
    fn multiple_mounted_and_write_protected_partitions_are_refused() {
        let part = Block {
            kind: "part".into(),
            fstype: "xfs".into(),
            uuid: "vol".into(),
            read_only: true,
            ..Block::default()
        };
        let mut disk = Block {
            kind: "disk".into(),
            children: vec![part.clone()],
            ..Block::default()
        };
        assert!(volume(&disk, "xfs", false).is_ok());
        assert!(volume(&disk, "xfs", true).is_err());
        disk.children.push(part);
        assert!(volume(&disk, "xfs", false).is_err());
        disk.children.pop();
        disk.children[0].mountpoints.push("/run/existing".into());
        assert!(volume(&disk, "xfs", false).is_err());
        for (fs, flag) in [
            ("ext4", "noload"),
            ("xfs", "norecovery"),
            ("btrfs", "rescue=nologreplay"),
        ] {
            assert_eq!(options(fs, false).unwrap(), flag);
            assert!(options(fs, true).unwrap().is_empty());
        }
    }
}
