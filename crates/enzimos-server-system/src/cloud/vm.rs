//! A virtual machine as files that restic can read. A VM on ZFS keeps its
//! disks as volumes, which restic would save as empty device nodes, so
//! qemu-storage-daemon shows each of them as a file.
use crate::operation::Refusal;
use crate::storage::run;
use crate::vms::{Vms, jobs, ops, run_command};
use enzimos_server_protocol::{PoolKind, VmConfig, VmDiskSource, VmFirmware};
use enzimos_server_vms::layout::{self, VmPaths};
use enzimos_server_vms::names::OFFSITE_SNAPSHOT;
use nix::mount::{MsFlags, mount};
use std::fs::{File, Permissions};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

fn failed(e: impl std::fmt::Display) -> Refusal {
    Refusal("vm-backup-failed", e.to_string())
}

/// One moment of a VM. It lasts as long as this value.
pub(super) struct Frozen {
    paths: VmPaths,
    snapshot: String,
    config: VmConfig,
    /// What stands in for the VM's folder.
    stage: PathBuf,
    /// The disks of a VM on ZFS.
    shown: Vec<jobs::Shown>,
}

impl Frozen {
    pub(super) fn take(vms: &Vms, name: &str, stage: PathBuf) -> Result<Self, Refusal> {
        let (paths, snapshot) = jobs::backup_snapshot(vms, name, OFFSITE_SNAPSHOT)?;
        let config =
            jobs::snapshot_config(&paths, &snapshot).inspect_err(|_| forget(&paths, &snapshot))?;
        let mut frozen = Self {
            paths,
            snapshot,
            config,
            stage,
            shown: Vec::new(),
        };
        if frozen.paths.kind == PoolKind::Zfs {
            frozen.build_stage()?;
        } else {
            frozen.stage = frozen.paths.snapshot_path(&frozen.snapshot).into();
        }
        Ok(frozen)
    }

    /// The small files, and an empty file for every disk to appear on.
    fn build_stage(&mut self) -> Result<(), Refusal> {
        std::fs::create_dir(&self.stage).map_err(failed)?;
        std::fs::set_permissions(&self.stage, Permissions::from_mode(0o700)).map_err(failed)?;
        let from = self.paths.snapshot_path(&self.snapshot);
        let stage = self.stage.to_string_lossy();
        for name in self.small_files() {
            let from = format!("{from}/{name}");
            run("vm-backup-failed", "cp", &["-a", "--", &from, &stage])?;
        }
        for (disk, file) in self.disks() {
            let volume = self.paths.volume_dataset(&disk);
            self.shown.push(jobs::Shown::new(volume)?);
            jobs::wait_for(&self.device(&disk))?;
            File::create_new(self.stage.join(file)).map_err(failed)?;
        }
        Ok(())
    }

    fn small_files(&self) -> Vec<&'static str> {
        let mut files = vec![layout::CONFIG_FILE];
        if self.config.firmware != VmFirmware::Bios {
            files.push(layout::NVRAM_FILE);
        }
        if self.config.tpm {
            files.push(layout::TPM_DIR);
        }
        files
    }

    /// The disks this server keeps for the VM, and their files in the backup.
    fn disks(&self) -> Vec<(String, String)> {
        let name = |id: &str, format| match self.paths.kind {
            PoolKind::Zfs => format!("{id}.raw"),
            _ => format!("{id}.{}", layout::extension(format)),
        };
        let disks = self.config.disks.iter();
        disks
            .filter_map(|d| match d.source {
                VmDiskSource::Volume { format, .. } => Some((d.id.clone(), name(&d.id, format))),
                _ => None,
            })
            .collect()
    }

    /// Whether the VM has a whole disk of its own, which is not saved.
    pub(super) fn has_physical(&self) -> bool {
        let mut disks = self.config.disks.iter();
        disks.any(|d| matches!(d.source, VmDiskSource::Physical { .. }))
    }

    fn device(&self, disk: &str) -> String {
        let volume = self.paths.volume_dataset(disk);
        format!("/dev/zvol/{volume}@{}", self.snapshot)
    }

    /// What to save. Each disk is a file system of its own for restic, so it
    /// has to be named.
    pub(super) fn files(&self) -> Vec<PathBuf> {
        let dir = PathBuf::from(self.paths.dir());
        let small = self.small_files().into_iter().map(|name| dir.join(name));
        small
            .chain(self.disks().into_iter().map(|(_, file)| dir.join(file)))
            .collect()
    }

    /// Shows the snapshot in place of the VM's folder. For a thread with a
    /// mount namespace of its own.
    pub(super) fn cover(&self) -> Result<Option<Disks>, Refusal> {
        let dir = self.paths.dir();
        let none = None::<&str>;
        mount(
            Some(&self.stage),
            dir.as_str(),
            none,
            MsFlags::MS_BIND,
            none,
        )
        .map_err(failed)?;
        let disks = self.disks();
        if self.paths.kind != PoolKind::Zfs || disks.is_empty() {
            return Ok(None);
        }
        let mut daemon = Command::new("qemu-storage-daemon");
        for (disk, file) in &disks {
            let device = self.device(disk);
            daemon.args([
                "--blockdev",
                &format!("driver=host_device,node-name={disk},filename={device},read-only=on"),
                "--export",
                &format!(
                    "type=fuse,id=show-{disk},node-name={disk},mountpoint={dir}/{file},writable=off,allow-other=off"
                ),
            ]);
        }
        let child = daemon.stdin(Stdio::null()).stdout(Stdio::null()).spawn();
        let mut shown = Disks(child.map_err(failed)?);
        let ready = |file: &str| {
            std::fs::metadata(Path::new(&dir).join(file)).is_ok_and(|disk| disk.size() > 0)
        };
        for _ in 0..100 {
            if disks.iter().all(|(_, file)| ready(file)) {
                return Ok(Some(shown));
            }
            if shown.0.try_wait().map_err(failed)?.is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        Err(failed("the disks could not be opened"))
    }
}

/// Shows a VM's disks as files until it is dropped.
pub(super) struct Disks(Child);

impl Drop for Disks {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl Drop for Frozen {
    fn drop(&mut self) {
        self.shown.clear();
        // On other pools the stage is the snapshot itself.
        if self.paths.kind == PoolKind::Zfs {
            let _ = std::fs::remove_dir_all(&self.stage);
        }
        forget(&self.paths, &self.snapshot);
    }
}

fn forget(paths: &VmPaths, snapshot: &str) {
    for command in paths.snapshot_delete(snapshot) {
        if let Err(e) = run_command("internal", &command) {
            tracing::warn!(?e, "leftover backup snapshot");
        }
    }
    let _ = ops::set_label(paths, snapshot, None);
}
