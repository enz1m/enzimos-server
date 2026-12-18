//! Clearing a disk a pool has let go of, so it shows as empty and can be
//! used again.
//!
//! What may be cleared is decided before the pool lets go, from what the
//! pool itself lists: only the devices that leave, and ZFS's reserved
//! partition beside a leaf ZFS made on the whole disk. At the wipe, one
//! exclusive claim on the whole disk (which the kernel refuses while
//! anything holds any of its partitions) covers a fresh look at the disk
//! and every write, which goes through that same claim: the signature areas
//! of the verified partitions and, only when the whole disk was the pool's,
//! the partition table. A cleanup that can't finish is kept as a pending
//! wipe for the owner to retry.

use std::os::unix::fs::{FileExt, OpenOptionsExt};

use serde::{Deserialize, Serialize};

use super::state::{PendingWipe, StateFiles};
use super::{run, try_run};
use crate::operation::Refusal;

/// One block device of a disk.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Listed {
    pub name: String,
    pub kind: String,
    pub size: u64,
    pub fstype: String,
    pub mount: String,
    /// The GPT partition type, lower case.
    pub parttype: String,
    /// The file system's id: a ZFS pool's GUID, a btrfs UUID.
    pub uuid: String,
    pub partn: Option<u32>,
    pub partuuid: String,
}

const LSBLK_COLUMNS: &str = "NAME,TYPE,SIZE,FSTYPE,MOUNTPOINT,PARTTYPE,UUID,PARTN,PARTUUID";

/// ZFS's partition types on a whole disk it was given: its data partition
/// (number 1) and the reserved one (number 9, 8 MiB).
pub const ZFS_DATA_TYPE: &str = "6a898cc3-1dd2-11b2-99a6-080020736631";
pub const ZFS_RESERVED_TYPE: &str = "6a945a3b-1dd2-11b2-99a6-080020736631";
pub const ZFS_RESERVED_SIZE: u64 = 8 << 20;

pub fn parse_listing(listing: &str) -> Result<Vec<Listed>, Refusal> {
    let mut out = Vec::new();
    for line in listing.lines().filter(|l| !l.trim().is_empty()) {
        let f: Vec<&str> = line.split(' ').collect();
        let field = |i: usize| f.get(i).copied().unwrap_or_default();
        let (name, kind) = (field(0), field(1));
        if !matches!(kind, "disk" | "part") {
            return Err(Refusal("disk-busy", format!("{name} is in use ({kind})")));
        }
        out.push(Listed {
            name: name.to_owned(),
            kind: kind.to_owned(),
            size: field(2).parse().unwrap_or(0),
            fstype: field(3).to_owned(),
            mount: field(4).to_owned(),
            parttype: field(5).to_ascii_lowercase(),
            uuid: field(6).to_owned(),
            partn: field(7).parse().ok(),
            partuuid: field(8).to_ascii_lowercase(),
        });
    }
    Ok(out)
}

/// What is leaving a pool: the devices being released (from the pool's
/// own list, before anything is torn down), the pool's other devices, its
/// file system type and id, and the folder it may be mounted at.
pub struct Owner<'a> {
    pub departing: &'a [String],
    pub survivors: &'a [String],
    pub fstype: &'a str,
    pub id: &'a str,
    pub mount: Option<&'a str>,
    /// Cache devices, which may carry no pool id.
    pub unlabelled: &'a [String],
    /// Leaves whose ZFS label says ZFS was given the whole disk.
    pub whole_disk: &'a [String],
}

/// What a wipe may touch on one disk.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Scope {
    pub by_id: String,
    /// The disk itself (`/dev/sdb`).
    pub disk: String,
    /// The devices verified, the disk included.
    pub devices: Vec<Listed>,
    /// The whole disk was the pool's: its partition table goes too.
    pub whole: bool,
}

fn busy(why: String) -> Refusal {
    Refusal("disk-busy", why)
}

/// Decides what may be cleared on a disk, before anything is torn down.
/// Every device on it must positively be the pool's: one of the departing
/// devices, labelled as the pool's file system with its id (or no id, for a
/// cache device), or ZFS's one reserved partition (number 9, its type, 8
/// MiB) beside a departing leaf ZFS made on the whole disk. A disk with a
/// part of the pool that stays, anything else on it however small, or a
/// mount but the pool's own folder, refuses.
pub fn wipe_scope(by_id: &str, listing: &str, owner: &Owner) -> Result<Scope, Refusal> {
    let listed = parse_listing(listing)?;
    let member = |d: &Listed| {
        owner.departing.contains(&d.name)
            && d.fstype == owner.fstype
            && (d.uuid == owner.id || (owner.unlabelled.contains(&d.name) && d.uuid.is_empty()))
    };
    if let Some(d) = listed.iter().find(|d| owner.survivors.contains(&d.name)) {
        return Err(busy(format!(
            "{} is still part of the pool; nothing was changed",
            d.name
        )));
    }
    let whole_leaf = owner.fstype == "zfs_member"
        && listed.iter().any(|d| {
            member(d)
                && d.kind == "part"
                && d.partn == Some(1)
                && d.parttype == ZFS_DATA_TYPE
                && owner.whole_disk.contains(&d.name)
        });
    let reserve = |d: &Listed| {
        whole_leaf
            && d.kind == "part"
            && d.fstype.is_empty()
            && d.partn == Some(9)
            && d.parttype == ZFS_RESERVED_TYPE
            && d.size == ZFS_RESERVED_SIZE
    };
    if !listed.iter().any(member) {
        return Err(busy(
            "the pool isn't on this disk any more; nothing was changed".into(),
        ));
    }
    if listed.iter().filter(|d| reserve(d)).count() > 1 {
        return Err(busy(
            "more than one ZFS reserved partition; nothing was changed".into(),
        ));
    }
    let mut disk = None;
    for d in &listed {
        if !d.mount.is_empty() && !(member(d) && owner.mount == Some(d.mount.as_str())) {
            return Err(busy(format!("{} is mounted at {}", d.name, d.mount)));
        }
        let known = match d.kind.as_str() {
            "disk" => {
                disk = Some(d.name.clone());
                d.fstype.is_empty() || member(d)
            }
            _ => member(d) || reserve(d),
        };
        if !known {
            return Err(busy(format!(
                "{} holds something that isn't this pool's ({}); nothing was changed",
                d.name,
                if d.fstype.is_empty() {
                    "a partition"
                } else {
                    &d.fstype
                }
            )));
        }
    }
    let disk = disk.ok_or_else(|| busy(format!("{by_id} is not a disk")))?;
    // The table goes only with a disk that was all the pool's: a leaf ZFS
    // made on the whole disk, or a disk that is itself the member.
    let partitions = listed.iter().filter(|d| d.kind == "part").count();
    let whole = whole_leaf || (partitions == 0 && listed.iter().any(member));
    Ok(Scope {
        by_id: by_id.to_owned(),
        disk,
        devices: listed,
        whole,
    })
}

/// The leaves among `devices` whose ZFS label says ZFS was given the whole
/// disk (it made the data partition and the reserved one itself).
pub fn whole_disk_leaves(devices: &[String]) -> Vec<String> {
    devices
        .iter()
        .filter(|d| {
            try_run("zdb", &["-l", d])
                .is_some_and(|label| label.lines().any(|l| l.trim() == "whole_disk: 1"))
        })
        .cloned()
        .collect()
}

fn lsblk(by_id: &str) -> Result<String, Refusal> {
    run("command-failed", "lsblk", &["-nrpbo", LSBLK_COLUMNS, by_id])
}

/// [`wipe_scope`] of one disk now.
pub fn scope_of(by_id: &str, owner: &Owner) -> Result<Scope, Refusal> {
    super::burnin::guard([("", by_id)])?;
    wipe_scope(by_id, &lsblk(by_id)?, owner)
}

/// A device as it is on the disk now, read from the device itself rather
/// than a cache: its signature and its partition table entry.
fn probe(name: &str, kind: &str) -> Result<Listed, Refusal> {
    let kernel = name.trim_start_matches("/dev/");
    let sectors: u64 = std::fs::read_to_string(format!("/sys/class/block/{kernel}/size"))
        .map_err(|e| busy(format!("{name} can't be read ({e})")))?
        .trim()
        .parse()
        .unwrap_or(0);
    // blkid exits 2 when it finds no signature: that is an answer too.
    let out = std::process::Command::new("blkid")
        .args(["-p", "-o", "export", name])
        .output()
        .map_err(|e| Refusal("command-failed", format!("blkid: {e}")))?;
    if !matches!(out.status.code(), Some(0 | 2)) {
        return Err(busy(format!("{name} can't be probed")));
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let value = |key: &str| {
        text.lines()
            .find_map(|l| l.strip_prefix(&format!("{key}=")))
            .unwrap_or_default()
            .to_owned()
    };
    Ok(Listed {
        name: name.to_owned(),
        kind: kind.to_owned(),
        size: sectors * 512,
        fstype: value("TYPE"),
        mount: String::new(),
        parttype: value("PART_ENTRY_TYPE").to_ascii_lowercase(),
        uuid: value("UUID"),
        partn: value("PART_ENTRY_NUMBER").parse().ok(),
        partuuid: value("PART_ENTRY_UUID").to_ascii_lowercase(),
    })
}

/// The disk and its partitions now, from sysfs and the devices.
fn probe_disk(disk: &str) -> Result<Vec<Listed>, Refusal> {
    let kernel = disk.trim_start_matches("/dev/");
    let mut out = vec![probe(disk, "disk")?];
    let entries = std::fs::read_dir(format!("/sys/class/block/{kernel}"))
        .map_err(|e| busy(format!("{disk} can't be read ({e})")))?;
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with(kernel) && entry.path().join("partition").exists() {
            out.push(probe(&format!("/dev/{name}"), "part")?);
        }
    }
    Ok(out)
}

/// The identity of a device that must not change between the check and
/// the wipe: its name, kind, size and partition table entry.
fn identity(d: &Listed) -> (&str, &str, u64, Option<u32>, &str, &str) {
    (&d.name, &d.kind, d.size, d.partn, &d.parttype, &d.partuuid)
}

/// Whether a device still shows what the check saw: the same file system
/// and id, or none (the pool cleared its label on leaving; a reserved
/// partition had none). Anything else was written since.
fn unchanged_contents(now: &Listed, checked: &Listed) -> bool {
    (now.fstype == checked.fstype && now.uuid == checked.uuid)
        || (now.fstype.is_empty() && now.uuid.is_empty())
}

/// Every reason a checked disk may not be wiped now: its devices or their
/// partition entries changed, something was written to them, or one is
/// still part of the pool.
pub fn wipe_refusal(now: &[Listed], scope: &[Listed], still_members: &[String]) -> Option<String> {
    let sorted = |l: &[Listed]| {
        let mut v = l.to_vec();
        v.sort_by(|a, b| a.name.cmp(&b.name));
        v
    };
    let (now, scope) = (sorted(now), sorted(scope));
    if now.len() != scope.len()
        || now
            .iter()
            .zip(&scope)
            .any(|(a, b)| identity(a) != identity(b))
    {
        return Some("its partitions changed since it was checked".into());
    }
    for (d, checked) in now.iter().zip(&scope) {
        if !unchanged_contents(d, checked) {
            return Some(format!("{} was written to since it was checked", d.name));
        }
        if still_members.contains(&d.name) {
            return Some(format!("{} is still part of the pool", d.name));
        }
    }
    None
}

/// Byte ranges to zero: the start and end of each partition (ZFS keeps two
/// labels at each end, btrfs its superblock at 64 KiB and copies at 64 MiB
/// and 256 GiB), and, for a disk that was all the pool's, the start and end
/// of the disk (the partition table and its backup). `parts` are each
/// partition's start and size in bytes; for a disk without partitions, the
/// disk itself is the one "partition" at 0.
pub fn zero_ranges(parts: &[(u64, u64)], disk_size: u64, whole: bool) -> Vec<(u64, u64)> {
    const EDGE: u64 = 4 << 20;
    const TABLE: u64 = 1 << 20;
    let mut out = Vec::new();
    for &(start, size) in parts {
        out.push((start, size.min(EDGE)));
        if size > EDGE {
            out.push((start + size - EDGE.min(size - EDGE), EDGE.min(size - EDGE)));
        }
        for copy in [64u64 << 20, 256 << 30] {
            if size > copy + 4096 {
                out.push((start + copy, 4096));
            }
        }
    }
    if whole && disk_size > 2 * TABLE {
        out.push((0, TABLE));
        out.push((disk_size - TABLE, TABLE));
    }
    out
}

fn sysfs_number(path: &str) -> Result<u64, Refusal> {
    std::fs::read_to_string(path)
        .map_err(|e| busy(format!("{path}: {e}")))?
        .trim()
        .parse()
        .map_err(|_| busy(format!("{path} isn't a number")))
}

/// Clears what [`wipe_scope`] allowed, through one exclusive claim on the
/// whole disk: the kernel refuses that claim while anything, a mount, ZFS
/// or a mapping, holds any of its partitions. Under it the disk must show
/// exactly what was checked, nothing written since, and none of it in the
/// pool (`still_members`, read under the claim, failing closed). Nothing
/// is written before every check passes.
pub fn wipe_claimed(
    scope: &Scope,
    still_members: impl Fn() -> Result<Vec<String>, Refusal>,
) -> Result<(), Refusal> {
    super::burnin::guard([("", scope.by_id.as_str())])?;
    let disk = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(libc::O_EXCL)
        .open(&scope.disk)
        .map_err(|e| busy(format!("{} is in use ({e}); not wiped", scope.disk)))?;
    let now = probe_disk(&scope.disk)?;
    let still = still_members()?;
    if let Some(why) = wipe_refusal(&now, &scope.devices, &still) {
        return Err(busy(format!("{}: {why}; not wiped", scope.disk)));
    }
    let kernel = scope.disk.trim_start_matches("/dev/");
    let disk_size = sysfs_number(&format!("/sys/class/block/{kernel}/size"))? * 512;
    let mut parts = Vec::new();
    for d in scope.devices.iter().filter(|d| d.kind == "part") {
        let name = d.name.trim_start_matches("/dev/");
        let start = sysfs_number(&format!("/sys/class/block/{name}/start"))? * 512;
        let size = sysfs_number(&format!("/sys/class/block/{name}/size"))? * 512;
        parts.push((start, size));
    }
    if parts.is_empty() {
        parts.push((0, disk_size));
    }
    let fail = |e: std::io::Error| Refusal("command-failed", format!("{}: {e}", scope.disk));
    for (offset, len) in zero_ranges(&parts, disk_size, scope.whole) {
        disk.write_all_at(&vec![0u8; len as usize], offset)
            .map_err(fail)?;
    }
    disk.sync_all().map_err(fail)?;
    drop(disk);
    if scope.whole {
        // Every write is done; the kernel forgets the old partitions once
        // nothing has the disk open.
        let mut forgotten = false;
        for _ in 0..15 {
            if try_run("blockdev", &["--rereadpt", &scope.disk]).is_some()
                || try_run("partx", &["-d", &scope.disk]).is_some()
            {
                forgotten = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_secs(1));
        }
        if !forgotten {
            tracing::warn!(disk = %scope.disk, "the kernel keeps the old partition list until the next start");
        }
    }
    let _ = try_run("udevadm", &["settle"]);
    Ok(())
}

/// [`wipe_claimed`], keeping a cleanup that can't finish (the pool has
/// already let go) as a pending wipe to show and retry. Returns a note for
/// the operation's result when it was kept.
pub fn wipe_or_keep(
    state: &StateFiles,
    pool: &str,
    disk_id: &str,
    scope: &Scope,
    still_members: impl Fn() -> Result<Vec<String>, Refusal>,
) -> Result<Option<String>, Refusal> {
    match wipe_claimed(scope, still_members) {
        Ok(()) => {
            state.update_durable(|s| {
                s.pending_wipes.retain(|w| w.disk != disk_id);
                Ok(())
            })?;
            Ok(None)
        }
        Err(e) => {
            tracing::warn!(disk = %scope.disk, error = %e.1, "disk not cleared; kept to try again");
            let kept = PendingWipe {
                disk: disk_id.to_owned(),
                pool: pool.to_owned(),
                reason: e.1.clone(),
                scope: scope.clone(),
            };
            state.update_durable(|s| {
                s.pending_wipes.retain(|w| w.disk != disk_id);
                s.pending_wipes.push(kept.clone());
                Ok(())
            })?;
            Ok(Some(format!(
                "{} left the pool but wasn't cleared: {}",
                scope.by_id, e.1
            )))
        }
    }
}

/// `disk-cleanup`: `{disk}`. Tries again to clear a disk a pool let go of.
pub struct Cleanup {
    pub state: StateFiles,
}

impl crate::provider::Provider for Cleanup {
    fn name(&self) -> &'static str {
        "disk-cleanup"
    }

    fn plan(&self, params: &serde_json::Value) -> Result<serde_json::Value, Refusal> {
        let disk = super::param_str(params, "disk")?;
        let kept = self
            .state
            .durable()
            .pending_wipes
            .into_iter()
            .find(|w| w.disk == disk)
            .ok_or_else(|| Refusal("not-found", format!("{disk} has nothing left to clear")))?;
        Ok(serde_json::json!({
            "disk": disk,
            "byId": kept.scope.by_id,
            "pool": kept.pool,
            "reason": kept.reason,
            "erases": true,
            "stepIds": ["disk-cleanup"],
        }))
    }

    fn run(
        &self,
        plan: serde_json::Value,
        progress: crate::provider::ProgressFn,
    ) -> crate::provider::RunFuture {
        let state = self.state.clone();
        Box::pin(async move {
            tokio::task::spawn_blocking(move || {
                let disk = super::param_str(&plan, "disk")?.to_owned();
                let kept = state
                    .durable()
                    .pending_wipes
                    .into_iter()
                    .find(|w| w.disk == disk)
                    .ok_or_else(|| {
                        Refusal("plan-stale", format!("{disk} has nothing left to clear"))
                    })?;
                if Some(kept.scope.by_id.as_str()) != plan["byId"].as_str() {
                    return Err(Refusal("plan-stale", "the disk changed".into()));
                }
                progress("disk-cleanup");
                let pool = kept.pool.clone();
                match wipe_or_keep(&state, &kept.pool, &disk, &kept.scope, || {
                    live_zfs_members(&pool)
                })? {
                    None => Ok(serde_json::json!({ "cleared": disk })),
                    Some(note) => Err(Refusal("disk-busy", note)),
                }
            })
            .await
            .map_err(|e| Refusal("internal", e.to_string()))?
        })
    }
}

/// The devices a ZFS pool still lists, failing closed: a pool that no
/// longer exists lists none; any other failure to read it is an error.
pub fn live_zfs_members(pool: &str) -> Result<Vec<String>, Refusal> {
    let out = std::process::Command::new("zpool")
        .args(["status", "-P", pool])
        .output()
        .map_err(|e| Refusal("command-failed", format!("zpool: {e}")))?;
    if !out.status.success() {
        let text = String::from_utf8_lossy(&out.stderr);
        if text.contains("no such pool") {
            return Ok(Vec::new());
        }
        return Err(Refusal(
            "command-failed",
            format!("the pool's members can't be read: {}", text.trim()),
        ));
    }
    Ok(
        super::layout::member_roles(&String::from_utf8_lossy(&out.stdout))
            .into_iter()
            .filter_map(|(_, p)| std::fs::canonicalize(p).ok())
            .map(|p| p.to_string_lossy().into_owned())
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One `lsblk` line: name, kind, size, file system, mount, partition
    /// type, file system id, partition number, partition id.
    #[allow(clippy::too_many_arguments)]
    fn dev(
        name: &str,
        kind: &str,
        size: u64,
        fs: &str,
        mount: &str,
        ptype: &str,
        uuid: &str,
        n: &str,
        puuid: &str,
    ) -> String {
        format!("{name} {kind} {size} {fs} {mount} {ptype} {uuid} {n} {puuid}\n")
    }

    const LINUX: &str = "0fc63daf-8483-4772-8e79-3d69d8477de4";

    fn zfs_disk(data_uuid: &str) -> String {
        format!(
            "{}{}{}",
            dev("/dev/sdb", "disk", 1 << 40, "", "", "", "", "", ""),
            dev(
                "/dev/sdb1",
                "part",
                (1 << 40) - (16 << 20),
                "zfs_member",
                "",
                ZFS_DATA_TYPE,
                data_uuid,
                "1",
                "p1"
            ),
            dev(
                "/dev/sdb9",
                "part",
                ZFS_RESERVED_SIZE,
                "",
                "",
                ZFS_RESERVED_TYPE,
                "",
                "9",
                "p9"
            ),
        )
    }

    #[test]
    fn a_whole_disk_leaf_takes_its_table_and_reserve_along() {
        let leaf = vec!["/dev/sdb1".to_owned()];
        let owner = Owner {
            departing: &leaf,
            survivors: &[],
            fstype: "zfs_member",
            id: "42",
            mount: None,
            unlabelled: &[],
            whole_disk: &leaf,
        };
        let scope = wipe_scope("/dev/disk/by-id/ata-B", &zfs_disk("42"), &owner).unwrap();
        assert!(scope.whole && scope.disk == "/dev/sdb" && scope.devices.len() == 3);
        // The same layout where ZFS wasn't given the whole disk: partition 9
        // is someone's, however it looks.
        let partial = Owner {
            whole_disk: &[],
            ..owner
        };
        let refused = wipe_scope("/dev/disk/by-id/ata-B", &zfs_disk("42"), &partial).unwrap_err();
        assert!(refused.1.contains("/dev/sdb9"), "{}", refused.1);
    }

    #[test]
    fn only_the_released_leaf_is_cleared() {
        // Two caches of one pool: removing one leaves the other.
        let gone = vec!["/dev/sdb1".to_owned()];
        let stays = vec!["/dev/sdc1".to_owned()];
        let owner = Owner {
            departing: &gone,
            survivors: &stays,
            fstype: "zfs_member",
            id: "42",
            mount: None,
            unlabelled: &gone,
            whole_disk: &gone,
        };
        assert!(wipe_scope("b", &zfs_disk(""), &owner).unwrap().whole);
        // A data leaf and a cache leaf on one disk: the disk isn't wiped.
        let pair = format!(
            "{}{}{}",
            dev("/dev/sdb", "disk", 1 << 40, "", "", "", "", "", ""),
            dev(
                "/dev/sdb1",
                "part",
                1 << 39,
                "zfs_member",
                "",
                ZFS_DATA_TYPE,
                "",
                "1",
                "p1"
            ),
            dev(
                "/dev/sdb2",
                "part",
                1 << 39,
                "zfs_member",
                "",
                LINUX,
                "42",
                "2",
                "p2"
            ),
        );
        let data = vec!["/dev/sdb2".to_owned()];
        let refused = wipe_scope(
            "b",
            &pair,
            &Owner {
                survivors: &data,
                ..owner
            },
        )
        .unwrap_err();
        assert!(
            refused.1.contains("still part of the pool"),
            "{}",
            refused.1
        );
        // Without a pool id only a listed cache counts.
        assert!(
            wipe_scope(
                "b",
                &zfs_disk(""),
                &Owner {
                    unlabelled: &[],
                    ..owner
                }
            )
            .is_err()
        );
        // Someone else's small raw partition beside the leaf.
        let raw = format!(
            "{}{}",
            zfs_disk("42"),
            dev(
                "/dev/sdb2",
                "part",
                ZFS_RESERVED_SIZE,
                "",
                "",
                LINUX,
                "",
                "2",
                "p2"
            )
        );
        assert!(
            wipe_scope("b", &raw, &owner)
                .unwrap_err()
                .1
                .contains("/dev/sdb2")
        );
    }

    #[test]
    fn a_btrfs_disk_mounted_at_its_folder_only() {
        let devices = vec!["/dev/sdc".to_owned()];
        let owner = Owner {
            departing: &devices,
            survivors: &[],
            fstype: "btrfs",
            id: "u-1",
            mount: Some("/srv/pools/fast"),
            unlabelled: &[],
            whole_disk: &[],
        };
        let at = |mount: &str, uuid: &str| {
            dev(
                "/dev/sdc",
                "disk",
                1 << 40,
                "btrfs",
                mount,
                "",
                uuid,
                "",
                "",
            )
        };
        assert!(
            wipe_scope("c", &at("/srv/pools/fast", "u-1"), &owner)
                .unwrap()
                .whole
        );
        assert!(wipe_scope("c", &at("", "u-1"), &owner).is_ok());
        assert!(wipe_scope("c", &at("/srv/data", "u-1"), &owner).is_err());
        assert!(wipe_scope("c", &at("", "u-2"), &owner).is_err());
    }

    #[test]
    fn nothing_written_since_the_check_is_wiped() {
        let line = |fs: &str, uuid: &str, ptype: &str, puuid: &str| {
            parse_listing(&dev(
                "/dev/sdb1",
                "part",
                8,
                fs,
                "",
                ptype,
                uuid,
                "1",
                puuid,
            ))
            .unwrap()
        };
        let checked = line("zfs_member", "42", ZFS_DATA_TYPE, "p1");
        // ZFS cleared its label on leaving: fine.
        assert_eq!(
            wipe_refusal(&line("", "", ZFS_DATA_TYPE, "p1"), &checked, &[]),
            None
        );
        // Formatted since, in the same partition entry, or the entry itself
        // replaced or retyped: refused.
        assert!(wipe_refusal(&line("ext4", "n", ZFS_DATA_TYPE, "p1"), &checked, &[]).is_some());
        assert!(
            wipe_refusal(&line("zfs_member", "7", ZFS_DATA_TYPE, "p1"), &checked, &[]).is_some()
        );
        assert!(wipe_refusal(&line("", "", ZFS_DATA_TYPE, "other"), &checked, &[]).is_some());
        assert!(wipe_refusal(&line("", "", ZFS_RESERVED_TYPE, "p1"), &checked, &[]).is_some());
        // Still in the pool after the release.
        assert!(wipe_refusal(&checked, &checked, &["/dev/sdb1".to_owned()]).is_some());
        // A reserve that gained a signature.
        let reserve = |fs: &str| {
            parse_listing(&dev(
                "/dev/sdb9",
                "part",
                ZFS_RESERVED_SIZE,
                fs,
                "",
                ZFS_RESERVED_TYPE,
                "",
                "9",
                "p9",
            ))
            .unwrap()
        };
        assert!(wipe_refusal(&reserve("vfat"), &reserve(""), &[]).is_some());
        assert_eq!(wipe_refusal(&reserve(""), &reserve(""), &[]), None);
    }

    #[test]
    fn the_writes_stay_on_the_verified_partitions() {
        let gib = 1u64 << 30;
        // A whole-disk leaf: both ends of the data partition, its superblock
        // copies, the reserve's ends, and the table at both ends of the disk.
        let ranges = zero_ranges(
            &[(1 << 20, 100 * gib), (100 * gib + (1 << 20), 8 << 20)],
            101 * gib,
            true,
        );
        assert!(
            ranges.contains(&(0, 1 << 20)) && ranges.contains(&(101 * gib - (1 << 20), 1 << 20))
        );
        for (offset, len) in &ranges {
            assert!(offset + len <= 101 * gib);
        }
        // A partition that isn't the whole disk's: nothing outside it, the
        // table left alone.
        let start = 10 * gib;
        let size = 20 * gib;
        for (offset, len) in zero_ranges(&[(start, size)], 101 * gib, false) {
            assert!(
                offset >= start && offset + len <= start + size,
                "{offset}+{len}"
            );
        }
    }
}
