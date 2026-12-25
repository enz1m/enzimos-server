//! Where a VM lives on its pool, and the commands that create, grow and
//! remove its storage.
//!
//! ZFS: the dataset `POOL/vms/NAME` holds `vm.json`, the UEFI variables and
//! the TPM state; each disk is a sparse zvol `POOL/vms/NAME/diskN` below it,
//! so one recursive snapshot covers all of them at the same instant.
//!
//! btrfs: the subvolume `POOL/vms/NAME` holds the same files and one image
//! file per disk, with copy-on-write turned off for the images. Snapshots are
//! read-only subvolumes under `POOL/vms/.snapshots/NAME`.

use enzimos_server_protocol::{PoolKind, VmDisk, VmDiskSource, VmImageFormat};

/// Where pools are mounted (`enzimos-server-system`'s `POOL_ROOT`).
pub const POOL_ROOT: &str = "/srv/pools";
/// Where the ISO library dataset is mounted, for the API to write into.
pub const LIBRARY_PATH: &str = "/srv/vm-library";
/// Library transfer limit, checked again before reading a disk for import.
pub const MAX_IMAGE_BYTES: u64 = 32 << 30;
/// The API writes nothing into the library without this file, so it never
/// fills the boot drive when the dataset is not mounted.
pub const LIBRARY_MARKER: &str = ".enzimos-vm-library";
/// The configuration file in each VM's dataset.
pub const CONFIG_FILE: &str = "vm.json";
/// The VM's UEFI variable store.
pub const NVRAM_FILE: &str = "nvram.fd";
/// The VM's swtpm state directory.
pub const TPM_DIR: &str = "tpm";
/// ZFS volume block size: a good default for guests' 4 KiB file systems
/// with compression.
pub const VOLBLOCKSIZE: &str = "16K";

fn s(parts: &[&str]) -> Vec<String> {
    parts.iter().map(|p| (*p).to_owned()).collect()
}

/// A VM's places on its pool.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VmPaths {
    pub kind: PoolKind,
    pub pool: String,
    pub name: String,
}

impl VmPaths {
    /// Arrays never hold VMs (the pool lookup refuses them); they share the
    /// btrfs layout only to keep the matches complete.
    pub fn new(kind: PoolKind, pool: &str, name: &str) -> Self {
        Self {
            kind,
            pool: pool.to_owned(),
            name: name.to_owned(),
        }
    }

    /// `POOL/vms`.
    pub fn parent_dataset(&self) -> String {
        format!("{}/vms", self.pool)
    }

    /// `POOL/vms/NAME`.
    pub fn dataset(&self) -> String {
        format!("{}/vms/{}", self.pool, self.name)
    }

    /// The mounted directory of `POOL/vms`.
    pub fn parent_dir(&self) -> String {
        format!("{POOL_ROOT}/{}/vms", self.pool)
    }

    /// The mounted directory of the VM's dataset.
    pub fn dir(&self) -> String {
        format!("{POOL_ROOT}/{}/vms/{}", self.pool, self.name)
    }

    pub fn config(&self) -> String {
        format!("{}/{CONFIG_FILE}", self.dir())
    }

    pub fn nvram(&self) -> String {
        format!("{}/{NVRAM_FILE}", self.dir())
    }

    pub fn tpm(&self) -> String {
        format!("{}/{TPM_DIR}", self.dir())
    }

    /// `POOL/vms/NAME/diskN` (ZFS).
    pub fn volume_dataset(&self, disk: &str) -> String {
        format!("{}/{disk}", self.dataset())
    }

    /// Where QEMU opens a managed volume.
    pub fn volume_path(&self, disk: &str, format: VmImageFormat) -> String {
        match self.kind {
            PoolKind::Zfs => format!("/dev/zvol/{}", self.volume_dataset(disk)),
            PoolKind::Btrfs | PoolKind::Array => {
                format!("{}/{disk}.{}", self.dir(), extension(format))
            }
        }
    }

    /// Where btrfs snapshots of this VM are kept.
    pub fn snapshot_dir(&self) -> String {
        format!("{}/.snapshots/{}", self.parent_dir(), self.name)
    }

    /// A snapshot's path: the ZFS `.zfs/snapshot` directory, or the btrfs
    /// snapshot subvolume.
    pub fn snapshot_path(&self, id: &str) -> String {
        match self.kind {
            PoolKind::Zfs => format!("{}/.zfs/snapshot/{id}", self.dir()),
            PoolKind::Btrfs | PoolKind::Array => format!("{}/{id}", self.snapshot_dir()),
        }
    }

    /// The commands that create the VM's dataset and its new volumes. The
    /// parent `POOL/vms` is created first when `parent_exists` is false.
    pub fn create_commands(&self, disks: &[VmDisk], parent_exists: bool) -> Vec<Vec<String>> {
        let mut out = Vec::new();
        match self.kind {
            PoolKind::Zfs => {
                if !parent_exists {
                    out.push(s(&["zfs", "create", &self.parent_dataset()]));
                }
                out.push(s(&["zfs", "create", &self.dataset()]));
            }
            PoolKind::Btrfs | PoolKind::Array => {
                if !parent_exists {
                    out.push(s(&["btrfs", "subvolume", "create", &self.parent_dir()]));
                }
                out.push(s(&["btrfs", "subvolume", "create", &self.dir()]));
                // Images stay copy-on-write. Without it they have no
                // checksums, and mirrored copies can differ unnoticed.
            }
        }
        for disk in disks {
            out.extend(self.volume_create(disk));
        }
        out
    }

    /// Creates one managed volume; nothing for a physical disk.
    pub fn volume_create(&self, disk: &VmDisk) -> Vec<Vec<String>> {
        let VmDiskSource::Volume { size_bytes, format } = disk.source else {
            return Vec::new();
        };
        let size = size_bytes.to_string();
        match self.kind {
            PoolKind::Zfs => vec![s(&[
                "zfs",
                "create",
                "-s",
                "-V",
                &size,
                "-o",
                &format!("volblocksize={VOLBLOCKSIZE}"),
                "-o",
                "compression=lz4",
                &self.volume_dataset(&disk.id),
            ])],
            PoolKind::Btrfs | PoolKind::Array => {
                let path = self.volume_path(&disk.id, format);
                match format {
                    VmImageFormat::Raw => vec![s(&["truncate", "-s", &size, &path])],
                    VmImageFormat::Qcow2 => vec![s(&[
                        "qemu-img", "create", "-q", "-f", "qcow2", &path, &size,
                    ])],
                }
            }
        }
    }

    /// Grows a managed volume to `size_bytes`.
    pub fn volume_resize(&self, disk: &VmDisk, size_bytes: u64) -> Vec<Vec<String>> {
        let VmDiskSource::Volume { format, .. } = disk.source else {
            return Vec::new();
        };
        let size = size_bytes.to_string();
        match self.kind {
            PoolKind::Zfs => vec![s(&[
                "zfs",
                "set",
                &format!("volsize={size}"),
                &self.volume_dataset(&disk.id),
            ])],
            PoolKind::Btrfs | PoolKind::Array => {
                let path = self.volume_path(&disk.id, format);
                match format {
                    VmImageFormat::Raw => vec![s(&["truncate", "-s", &size, &path])],
                    VmImageFormat::Qcow2 => {
                        vec![s(&["qemu-img", "resize", "-q", &path, &size])]
                    }
                }
            }
        }
    }

    /// Deletes a managed volume.
    pub fn volume_remove(&self, disk: &VmDisk) -> Vec<Vec<String>> {
        let VmDiskSource::Volume { format, .. } = disk.source else {
            return Vec::new();
        };
        match self.kind {
            PoolKind::Zfs => vec![s(&["zfs", "destroy", &self.volume_dataset(&disk.id)])],
            PoolKind::Btrfs | PoolKind::Array => {
                vec![s(&["rm", "-f", "--", &self.volume_path(&disk.id, format)])]
            }
        }
    }

    /// Takes a snapshot of everything the VM keeps on the pool.
    pub fn snapshot_create(&self, id: &str) -> Vec<Vec<String>> {
        match self.kind {
            PoolKind::Zfs => vec![s(&[
                "zfs",
                "snapshot",
                "-r",
                &format!("{}@{id}", self.dataset()),
            ])],
            PoolKind::Btrfs | PoolKind::Array => vec![
                s(&[
                    "install",
                    "-d",
                    "-m",
                    "0700",
                    &format!("{}/.snapshots", self.parent_dir()),
                ]),
                s(&["install", "-d", "-m", "0700", &self.snapshot_dir()]),
                s(&[
                    "btrfs",
                    "subvolume",
                    "snapshot",
                    "-r",
                    &self.dir(),
                    &self.snapshot_path(id),
                ]),
            ],
        }
    }

    pub fn rollback_stage(&self) -> Self {
        Self::new(self.kind, &self.pool, &format!("{}.swap", self.name))
    }

    /// Returns the VM to a snapshot. The VM must be stopped. On ZFS, later
    /// snapshots are destroyed with it (`-r`), which the plan says.
    pub fn snapshot_rollback(&self, id: &str, volumes: &[String]) -> Vec<Vec<String>> {
        match self.kind {
            PoolKind::Zfs => {
                let mut out = vec![s(&[
                    "zfs",
                    "rollback",
                    "-r",
                    &format!("{}@{id}", self.dataset()),
                ])];
                for v in volumes {
                    out.push(s(&[
                        "zfs",
                        "rollback",
                        "-r",
                        &format!("{}@{id}", self.volume_dataset(v)),
                    ]));
                }
                out
            }
            PoolKind::Btrfs | PoolKind::Array => {
                let aside = self.rollback_stage().dir();
                vec![
                    s(&[
                        "btrfs",
                        "subvolume",
                        "snapshot",
                        &self.snapshot_path(id),
                        &aside,
                    ]),
                    s(&[
                        "mv",
                        "--exchange",
                        "--no-copy",
                        "-T",
                        "--",
                        &aside,
                        &self.dir(),
                    ]),
                    s(&["btrfs", "subvolume", "delete", &aside]),
                ]
            }
        }
    }

    pub fn snapshot_delete(&self, id: &str) -> Vec<Vec<String>> {
        match self.kind {
            PoolKind::Zfs => vec![s(&[
                "zfs",
                "destroy",
                "-r",
                &format!("{}@{id}", self.dataset()),
            ])],
            PoolKind::Btrfs | PoolKind::Array => vec![s(&[
                "btrfs",
                "subvolume",
                "delete",
                &self.snapshot_path(id),
            ])],
        }
    }

    /// Makes `target` a copy of this VM at snapshot `id`. On ZFS a clone
    /// shares blocks with the snapshot, which then cannot be deleted while
    /// the clone exists; a btrfs snapshot is independent.
    pub fn clone_to(&self, target: &VmPaths, id: &str, volumes: &[String]) -> Vec<Vec<String>> {
        match self.kind {
            PoolKind::Zfs => {
                let mut out = vec![s(&[
                    "zfs",
                    "clone",
                    &format!("{}@{id}", self.dataset()),
                    &target.dataset(),
                ])];
                for v in volumes {
                    out.push(s(&[
                        "zfs",
                        "clone",
                        &format!("{}@{id}", self.volume_dataset(v)),
                        &target.volume_dataset(v),
                    ]));
                }
                out
            }
            PoolKind::Btrfs | PoolKind::Array => vec![s(&[
                "btrfs",
                "subvolume",
                "snapshot",
                &self.snapshot_path(id),
                &target.dir(),
            ])],
        }
    }

    /// Removes the VM's dataset with its volumes and snapshots.
    pub fn destroy(&self) -> Vec<Vec<String>> {
        match self.kind {
            PoolKind::Zfs => vec![s(&["zfs", "destroy", "-r", &self.dataset()])],
            // Each snapshot is a subvolume of its own: deleted as one, then
            // the folder that held them.
            PoolKind::Btrfs | PoolKind::Array => vec![
                s(&["btrfs", "subvolume", "delete", "-R", &self.dir()]),
                s(&[
                    "install",
                    "-d",
                    "-m",
                    "0700",
                    &format!("{}/.snapshots", self.parent_dir()),
                ]),
                s(&["install", "-d", "-m", "0700", &self.snapshot_dir()]),
                s(&[
                    "find",
                    &self.snapshot_dir(),
                    "-mindepth",
                    "1",
                    "-maxdepth",
                    "1",
                    "-exec",
                    "btrfs",
                    "subvolume",
                    "delete",
                    "-R",
                    "{}",
                    "+",
                ]),
                s(&["rmdir", "--", &self.snapshot_dir()]),
            ],
        }
    }
}

pub fn extension(format: VmImageFormat) -> &'static str {
    match format {
        VmImageFormat::Raw => "raw",
        VmImageFormat::Qcow2 => "qcow2",
    }
}

/// `POOL/vm-backups`: where VM backups go on a pool.
pub fn backups_dataset(pool: &str) -> String {
    format!("{pool}/vm-backups")
}

pub fn backups_dir(pool: &str) -> String {
    format!("{POOL_ROOT}/{pool}/vm-backups")
}

/// One backup's directory: `POOL/vm-backups/VM/STAMP`.
pub fn backup_dir(pool: &str, vm: &str, stamp: &str) -> String {
    format!("{}/{vm}/{stamp}", backups_dir(pool))
}

/// Backup ids name their pool, VM and time: `POOL:VM:STAMP`.
pub fn backup_id(pool: &str, vm: &str, stamp: &str) -> String {
    format!("{pool}:{vm}:{stamp}")
}

pub fn parse_backup_id(id: &str) -> Option<(&str, &str, &str)> {
    let mut parts = id.splitn(3, ':');
    let (pool, vm, stamp) = (parts.next()?, parts.next()?, parts.next()?);
    let stamp_ok = stamp.len() == 15
        && stamp.bytes().enumerate().all(|(i, b)| {
            if i == 8 {
                b == b'-'
            } else {
                b.is_ascii_digit()
            }
        });
    (crate::names::valid_vm_name(vm) && crate::names::valid_pool_name(pool) && stamp_ok)
        .then_some((pool, vm, stamp))
}

#[cfg(test)]
mod tests {
    use super::*;
    use enzimos_server_protocol::VmDiskBus;

    fn volume(id: &str, gib: u64, format: VmImageFormat) -> VmDisk {
        VmDisk {
            id: id.into(),
            bus: VmDiskBus::Virtio,
            source: VmDiskSource::Volume {
                size_bytes: gib * crate::GIB,
                format,
            },
        }
    }

    #[test]
    fn zfs_layout_keeps_state_and_volumes_together() {
        let p = VmPaths::new(PoolKind::Zfs, "tank", "win11");
        assert_eq!(p.dataset(), "tank/vms/win11");
        assert_eq!(p.config(), "/srv/pools/tank/vms/win11/vm.json");
        assert_eq!(
            p.volume_path("disk0", VmImageFormat::Raw),
            "/dev/zvol/tank/vms/win11/disk0"
        );
        let cmds = p.create_commands(&[volume("disk0", 64, VmImageFormat::Raw)], false);
        assert_eq!(cmds[0], ["zfs", "create", "tank/vms"]);
        assert_eq!(cmds[1], ["zfs", "create", "tank/vms/win11"]);
        assert_eq!(
            cmds[2],
            [
                "zfs",
                "create",
                "-s",
                "-V",
                "68719476736",
                "-o",
                "volblocksize=16K",
                "-o",
                "compression=lz4",
                "tank/vms/win11/disk0"
            ]
        );
        assert_eq!(
            p.snapshot_create("vm-1"),
            [["zfs", "snapshot", "-r", "tank/vms/win11@vm-1"]]
        );
        let rollback = p.snapshot_rollback("vm-1", &["disk0".into()]);
        assert_eq!(rollback.len(), 2);
        assert_eq!(
            rollback[1],
            ["zfs", "rollback", "-r", "tank/vms/win11/disk0@vm-1"]
        );
        let clone = p.clone_to(
            &VmPaths::new(PoolKind::Zfs, "tank", "win11-b"),
            "vm-1",
            &["disk0".into()],
        );
        assert_eq!(
            clone[1],
            [
                "zfs",
                "clone",
                "tank/vms/win11/disk0@vm-1",
                "tank/vms/win11-b/disk0"
            ]
        );
        assert_eq!(p.destroy(), [["zfs", "destroy", "-r", "tank/vms/win11"]]);
    }

    #[test]
    fn deleting_a_btrfs_vm_deletes_its_snapshot_subvolumes() {
        let p = VmPaths::new(PoolKind::Btrfs, "fast", "bt");
        let cmds = p.destroy();
        let snaps = "/srv/pools/fast/vms/.snapshots/bt";
        assert!(
            cmds.iter().any(|c| c[0] == "find"
                && c[1] == snaps
                && c.windows(3).any(|w| w == ["btrfs", "subvolume", "delete"])),
            "{cmds:?}"
        );
        assert!(
            !cmds.iter().any(|c| c[0] == "rm"),
            "rm stops at subvolumes, which are other devices: {cmds:?}"
        );
        assert_eq!(cmds.last().unwrap(), &["rmdir", "--", snaps]);
    }

    #[test]
    fn btrfs_layout_keeps_checksummed_files() {
        let p = VmPaths::new(PoolKind::Btrfs, "fast", "debian");
        let cmds = p.create_commands(
            &[
                volume("disk0", 20, VmImageFormat::Raw),
                volume("disk1", 10, VmImageFormat::Qcow2),
            ],
            true,
        );
        assert_eq!(
            cmds[0],
            ["btrfs", "subvolume", "create", "/srv/pools/fast/vms/debian"]
        );
        assert_eq!(
            cmds[1],
            [
                "truncate",
                "-s",
                "21474836480",
                "/srv/pools/fast/vms/debian/disk0.raw"
            ]
        );
        assert_eq!(cmds[2][0..5], ["qemu-img", "create", "-q", "-f", "qcow2"]);
        assert_eq!(
            p.snapshot_path("vm-1"),
            "/srv/pools/fast/vms/.snapshots/debian/vm-1"
        );
        let rollback = p.snapshot_rollback("vm-1", &[]);
        assert_eq!(rollback[0][4], p.rollback_stage().dir());
        assert_eq!(rollback[1][..3], ["mv", "--exchange", "--no-copy"]);
        assert_eq!(rollback[1][5..], [p.rollback_stage().dir(), p.dir()]);
        assert_eq!(rollback[2][3], p.rollback_stage().dir());
        let resize = p.volume_resize(&volume("disk1", 10, VmImageFormat::Qcow2), 12 * crate::GIB);
        assert_eq!(resize[0][0..3], ["qemu-img", "resize", "-q"]);
    }

    #[test]
    fn physical_disks_need_no_storage_commands() {
        let p = VmPaths::new(PoolKind::Zfs, "tank", "nas");
        let disk = VmDisk {
            id: "disk1".into(),
            bus: VmDiskBus::Sata,
            source: VmDiskSource::Physical {
                disk_id: "wwn-0x5".into(),
                by_id: "/dev/disk/by-id/wwn-0x5".into(),
                model: "M".into(),
                serial: "S".into(),
                size_bytes: 1,
            },
        };
        assert!(p.volume_create(&disk).is_empty());
        assert!(p.volume_remove(&disk).is_empty());
    }

    #[test]
    fn backup_ids() {
        let id = backup_id("tank", "win11", "20310504-080910");
        assert_eq!(
            parse_backup_id(&id),
            Some(("tank", "win11", "20310504-080910"))
        );
        assert_eq!(parse_backup_id("tank:win11:../../x"), None);
        assert_eq!(parse_backup_id("tank:Win:20310504-080910"), None);
        // A pool field that walks out of the pools directory is refused.
        for bad in [
            "../etc:win11:20310504-080910",
            "tank/media:win11:20310504-080910",
            ":win11:20310504-080910",
        ] {
            assert_eq!(parse_backup_id(bad), None, "{bad}");
        }
        assert_eq!(
            backup_dir("tank", "win11", "20310504-080910"),
            "/srv/pools/tank/vm-backups/win11/20310504-080910"
        );
    }
}
