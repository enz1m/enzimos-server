//! Work that takes too long for the operation queue: backups and restores
//! run here one at a time, so they never hold up other changes. Also the
//! background loops: autostart, scheduled backups, live figures and the
//! housekeeping that follows VMs stopping.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::io::Read;
use std::path::Path;
use std::sync::{
    Mutex,
    atomic::{AtomicBool, Ordering},
};
use std::time::Duration;

use enzimos_server_protocol::{
    PoolKind, VmBackupFile, VmBackupHealth, VmConfig, VmDiskSource, VmFirmware, VmImageFormat,
    VmJob, VmState,
};
use enzimos_server_vms::backup::{self, Manifest};
use enzimos_server_vms::layout::{self, VmPaths};
use enzimos_server_vms::names::{BACKUP_SNAPSHOT, new_mac, new_uuid, snapshot_id};
use enzimos_server_vms::schedule;
use sha2::{Digest, Sha256};

use super::guard::{self, hold};
use super::{Vms, refusal, run_command, trust};
use crate::operation::Refusal;
use crate::storage::{run, try_run};

/// A backup's manifest, if it parses (for listing).
pub fn read_manifest(dir: &str) -> Option<Manifest> {
    let bytes = std::fs::read(format!("{dir}/manifest.json")).ok()?;
    serde_json::from_slice(&bytes).ok()
}

/// A backup's manifest, checked: the exact files its VM needs, and a
/// configuration equal to the stored `vm.json`. `dir` was resolved through
/// trusted directories (`ops::resolve_backup`).
pub fn checked_manifest(dir: &str, vm: &str) -> Result<Manifest, Refusal> {
    let read = |name: &str| -> Result<Vec<u8>, Refusal> {
        let path = format!("{dir}/{name}");
        if let Some(why) = trust::untrusted(Path::new(&path), false) {
            return Err(Refusal("backup-damaged", why));
        }
        std::fs::read(&path).map_err(|e| Refusal("backup-damaged", format!("{name}: {e}")))
    };
    let manifest = backup::parse_manifest(
        &read("manifest.json")
            .map_err(|_| Refusal("not-found", "the backup is incomplete".into()))?,
    )
    .map_err(refusal)?;
    let stored: VmConfig = serde_json::from_slice(&read(backup::CONFIG)?)
        .map_err(|e| Refusal("backup-damaged", e.to_string()))?;
    backup::check_manifest(&manifest, vm, &stored).map_err(refusal)?;
    for f in &manifest.files {
        if let Some(why) = trust::untrusted(Path::new(&format!("{dir}/{}", f.name)), false) {
            return Err(Refusal("backup-damaged", why));
        }
    }
    Ok(manifest)
}

#[derive(Debug, Clone)]
enum Spec {
    Backup {
        vm: String,
        pool: String,
        scheduled: bool,
    },
    Restore {
        backup: String,
        name: String,
        pool: String,
    },
}

/// The job list and its queue.
#[derive(Default)]
pub struct Jobs {
    queue: Mutex<VecDeque<(String, Spec)>>,
    list: Mutex<Vec<VmJob>>,
    wake: tokio::sync::Notify,
    /// When each VM's last backup failed, for backing off.
    failed: Mutex<HashMap<String, i64>>,
    /// How each VM's backups are doing, as of the last tick or job.
    health: Mutex<HashMap<String, VmBackupHealth>>,
}

/// Finished jobs stay listed this long after they finish.
const KEEP_FINISHED: i64 = 3600;

impl Jobs {
    fn add(&self, kind: &str, vm: &str, spec: Spec) -> String {
        let id = format!("{kind}-{vm}-{}", super::now());
        self.list.lock().expect("jobs").push(VmJob {
            id: id.clone(),
            kind: kind.into(),
            vm: vm.into(),
            state: "queued".into(),
            progress: 0.0,
            detail: String::new(),
            started_at: super::now(),
            finished_at: 0,
        });
        self.queue
            .lock()
            .expect("jobs")
            .push_back((id.clone(), spec));
        self.wake.notify_one();
        id
    }

    pub fn health(&self, vm: &str) -> Option<VmBackupHealth> {
        self.health.lock().expect("jobs").get(vm).cloned()
    }

    pub fn queue_backup(&self, vm: &str, pool: &str, scheduled: bool) -> String {
        self.add(
            "backup",
            vm,
            Spec::Backup {
                vm: vm.into(),
                pool: pool.into(),
                scheduled,
            },
        )
    }

    pub fn queue_restore(&self, backup: &str, name: &str, pool: &str) -> String {
        self.add(
            "restore",
            name,
            Spec::Restore {
                backup: backup.into(),
                name: name.into(),
                pool: pool.into(),
            },
        )
    }

    /// Jobs not finished, and those finished in the last hour.
    pub fn list(&self) -> Vec<VmJob> {
        self.list_at(super::now())
    }

    pub fn list_at(&self, now: i64) -> Vec<VmJob> {
        let mut list = self.list.lock().expect("jobs");
        list.retain(|j| j.finished_at == 0 || now - j.finished_at < KEEP_FINISHED);
        list.clone()
    }

    fn busy_with(&self, vm: &str) -> bool {
        self.list
            .lock()
            .expect("jobs")
            .iter()
            .any(|j| j.vm == vm && matches!(j.state.as_str(), "queued" | "running"))
    }

    fn update(&self, id: &str, change: impl FnOnce(&mut VmJob)) {
        if let Some(j) = self
            .list
            .lock()
            .expect("jobs")
            .iter_mut()
            .find(|j| j.id == id)
        {
            change(j);
        }
    }
}

fn sha256_file(path: &str) -> std::io::Result<String> {
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 1 << 20];
    loop {
        let n = file.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        hasher.update(&buffer[..n]);
    }
    Ok(hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}

fn record(dir: &str, name: &str) -> Result<VmBackupFile, Refusal> {
    let path = format!("{dir}/{name}");
    let size_bytes = std::fs::metadata(&path)
        .map_err(|e| Refusal("vm-backup-failed", e.to_string()))?
        .len();
    let sha256 = sha256_file(&path).map_err(|e| Refusal("vm-backup-failed", e.to_string()))?;
    Ok(VmBackupFile {
        name: name.into(),
        size_bytes,
        sha256,
    })
}

/// Waits for a device node udev creates.
pub(crate) fn wait_for(path: &str) -> Result<(), Refusal> {
    let _ = try_run("udevadm", &["settle", "--timeout=30"]);
    for _ in 0..60 {
        if Path::new(path).exists() {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    Err(Refusal(
        "vm-backup-failed",
        format!("{path} did not appear"),
    ))
}

/// The configuration inside a snapshot: what a backup of it holds.
pub fn snapshot_config(paths: &VmPaths, id: &str) -> Result<VmConfig, Refusal> {
    config_in(&paths.snapshot_path(id), &paths.name)
}

/// The configuration in a directory, which must be `name`'s.
pub fn config_in(dir: &str, name: &str) -> Result<VmConfig, Refusal> {
    let file = format!("{dir}/{}", layout::CONFIG_FILE);
    let bytes =
        std::fs::read(&file).map_err(|e| Refusal("vm-backup-failed", format!("{file}: {e}")))?;
    let c: VmConfig =
        serde_json::from_slice(&bytes).map_err(|e| Refusal("vm-backup-failed", e.to_string()))?;
    backup::check_config_shape(&c).map_err(refusal)?;
    if c.name != name {
        return Err(Refusal(
            "vm-backup-failed",
            "the snapshot holds another VM".into(),
        ));
    }
    Ok(c)
}

/// A complete backup of one VM.
struct Made {
    id: String,
    created_at: i64,
    scheduled: bool,
}

/// The complete backups of exactly this VM on `pool`. Another VM can have had
/// the same name.
fn made(vms: &Vms, config: &VmConfig, pool: &str) -> Vec<Made> {
    super::queries::backups(vms, Some(&config.name))
        .into_iter()
        .filter(|b| b.pool == pool && b.complete)
        .filter_map(|b| {
            let (_, _, _, dir) = super::ops::resolve_backup(vms, &b.id).ok()?;
            is_of(&read_manifest(&dir)?, config).then_some(Made {
                id: b.id,
                created_at: b.created_at,
                scheduled: b.scheduled,
            })
        })
        .collect()
}

fn is_of(manifest: &Manifest, config: &VmConfig) -> bool {
    !config.uuid.is_empty() && manifest.config.uuid == config.uuid
}

/// How many backups read snapshots of each volume.
static SHOWN: Mutex<BTreeMap<String, usize>> = Mutex::new(BTreeMap::new());

/// Shows a volume's snapshots as devices, until nobody needs them. A local and
/// an off-site backup can read the same volume.
pub(crate) struct Shown(String);

impl Shown {
    pub(crate) fn new(volume: String) -> Result<Self, Refusal> {
        let mut shown = SHOWN.lock().unwrap_or_else(|e| e.into_inner());
        run(
            "vm-backup-failed",
            "zfs",
            &["set", "snapdev=visible", &volume],
        )?;
        *shown.entry(volume.clone()).or_default() += 1;
        Ok(Self(volume))
    }
}

impl Drop for Shown {
    fn drop(&mut self) {
        let mut shown = SHOWN.lock().unwrap_or_else(|e| e.into_inner());
        let left = shown.remove(&self.0).unwrap_or_default().saturating_sub(1);
        if left > 0 {
            shown.insert(std::mem::take(&mut self.0), left);
        } else {
            let _ = try_run("zfs", &["inherit", "snapdev", &self.0]);
        }
    }
}

/// Takes the snapshot that a backup of this VM reads. The caller deletes it.
pub(crate) fn backup_snapshot(
    vms: &Vms,
    vm: &str,
    prefix: &str,
) -> Result<(VmPaths, String), Refusal> {
    // Locked through the snapshot: what is backed up is the snapshot's own
    // configuration and disks, whatever changes afterwards.
    let lock = vms.guards.vm(vm);
    let _held = hold(&lock);
    let (_, paths) = vms.find(vm)?;
    let stamp = snapshot_id(super::now());
    let snapshot = format!("{prefix}{}", stamp.trim_start_matches("vm-"));
    super::ops::take_snapshot(vm, &paths, &snapshot, "Backup")?;
    Ok((paths, snapshot))
}

fn backup_job(
    vms: &Vms,
    jobs: &Jobs,
    id: &str,
    vm: &str,
    pool: &str,
    scheduled: bool,
) -> Result<String, Refusal> {
    super::ops::ensure_backups_root(vms, pool)?;
    jobs.update(id, |j| j.detail = "snapshot".into());
    let (paths, snapshot) = backup_snapshot(vms, vm, BACKUP_SNAPSHOT)?;
    let stamp = snapshot.trim_start_matches(BACKUP_SNAPSHOT).to_owned();
    let dir = layout::backup_dir(pool, vm, &stamp);
    let result = snapshot_config(&paths, &snapshot).and_then(|config| {
        write_backup(&dir, |stage| {
            copy_out(jobs, id, &config, &paths, &snapshot, stage, scheduled)
        })
        .map(|()| config)
    });
    for c in paths.snapshot_delete(&snapshot) {
        let _ = run_command("internal", &c);
    }
    let _ = super::ops::set_label(&paths, &snapshot, None);
    let config = result?;
    if let Some(s) = config
        .backup_schedule
        .as_ref()
        .filter(|s| scheduled && s.pool == pool)
    {
        let own = made(vms, &config, pool)
            .into_iter()
            .filter(|b| b.scheduled)
            .map(|b| (b.created_at, b.id))
            .collect();
        for old in schedule::expired(own, s.keep) {
            if let Ok((_, _, _, old_dir)) = super::ops::resolve_backup(vms, &old) {
                let _ = std::fs::remove_dir_all(old_dir);
            }
        }
    }
    Ok(layout::backup_id(pool, vm, &stamp))
}

/// Removes the snapshots of backups that never finished.
pub(crate) fn remove_snapshots(vms: &Vms, prefix: &str) {
    for (config, paths) in vms.configs() {
        let left: Vec<String> = super::ops::snapshot_inventory(&paths)
            .unwrap_or_default()
            .iter()
            .filter_map(|s| match paths.kind {
                PoolKind::Zfs => s.strip_prefix(&format!("{}@", paths.dataset())),
                PoolKind::Btrfs | PoolKind::Array => Some(s.as_str()),
            })
            .filter(|id| id.starts_with(prefix))
            .map(String::from)
            .collect();
        if left.is_empty() {
            continue;
        }
        let lock = vms.guards.vm(&config.name);
        let _held = hold(&lock);
        for id in left {
            for c in paths.snapshot_delete(&id) {
                if let Err(e) = run_command("internal", &c) {
                    tracing::warn!(?e, "leftover backup snapshot");
                }
            }
            let _ = super::ops::set_label(&paths, &id, None);
        }
    }
}

/// Removes what backups that never finished left in a pool's backup folder.
fn remove_partial(backups: &Path) {
    let folders = |dir: &Path| {
        std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
    };
    for stage in folders(backups).flat_map(|vm| folders(&vm.path())) {
        if stage.file_name().to_string_lossy().starts_with("Stage-") {
            let _ = std::fs::remove_dir_all(stage.path());
        }
    }
}

/// Writes a backup into a staging directory of its own beside `dir`, then
/// publishes it as `dir` without replacing anything there. Its data is on the
/// disk before it appears as a backup, and the new name before this returns,
/// so older backups can go. A failure removes only what this backup wrote.
fn write_backup(dir: &str, fill: impl FnOnce(&str) -> Result<(), Refusal>) -> Result<(), Refusal> {
    use std::os::unix::fs::DirBuilderExt;
    let parent = Path::new(dir)
        .parent()
        .ok_or_else(|| Refusal("internal", dir.into()))?;
    let failed =
        |e: std::io::Error| Refusal("vm-backup-failed", format!("{}: {e}", parent.display()));
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(parent)
        .map_err(failed)?;
    let stage = parent.join(super::guard::staging_name());
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&stage)
        .map_err(failed)?;
    let stage_str = stage.to_string_lossy().into_owned();
    let sync = || {
        std::fs::File::open(parent)
            .and_then(|f| Ok(rustix::fs::syncfs(&f)?))
            .map_err(failed)
    };
    let result = fill(&stage_str)
        .and_then(|()| sync())
        .and_then(|()| super::guard::rename_noreplace(&stage, Path::new(dir)));
    if result.is_err() {
        let _ = std::fs::remove_dir_all(&stage);
        return result;
    }
    sync()
}

fn copy_out(
    jobs: &Jobs,
    id: &str,
    config: &VmConfig,
    paths: &VmPaths,
    snapshot: &str,
    dir: &str,
    scheduled: bool,
) -> Result<(), Refusal> {
    let snap = paths.snapshot_path(snapshot);
    let mut files = Vec::new();
    let copy = |name: &str| -> Result<(), Refusal> {
        std::fs::copy(format!("{snap}/{name}"), format!("{dir}/{name}"))
            .map(|_| ())
            .map_err(|e| Refusal("vm-backup-failed", format!("{name}: {e}")))
    };
    copy(layout::CONFIG_FILE)?;
    files.push(record(dir, layout::CONFIG_FILE)?);
    if config.firmware != VmFirmware::Bios {
        copy(layout::NVRAM_FILE)?;
        files.push(record(dir, layout::NVRAM_FILE)?);
    }
    if config.tpm {
        run(
            "vm-backup-failed",
            "tar",
            &[
                "-C",
                &snap,
                "-cf",
                &format!("{dir}/{}", backup::TPM),
                layout::TPM_DIR,
            ],
        )?;
        files.push(record(dir, backup::TPM)?);
    }
    let volumes: Vec<(String, VmImageFormat, u64)> = config
        .disks
        .iter()
        .filter_map(|d| match d.source {
            VmDiskSource::Volume { format, size_bytes } => Some((d.id.clone(), format, size_bytes)),
            _ => None,
        })
        .collect();
    let total: u64 = volumes.iter().map(|v| v.2).sum::<u64>().max(1);
    let mut done = 0u64;
    for (disk, format, size) in &volumes {
        jobs.update(id, |j| j.detail = disk.clone());
        let mut shown = None;
        let (source, source_format) = match paths.kind {
            PoolKind::Zfs => {
                let volume = paths.volume_dataset(disk);
                shown = Some(Shown::new(volume.clone())?);
                let device = format!("/dev/zvol/{volume}@{snapshot}");
                wait_for(&device)?;
                (device, "raw")
            }
            PoolKind::Btrfs | PoolKind::Array => {
                let image = format!("{snap}/{disk}.{}", layout::extension(*format));
                if *format == VmImageFormat::Qcow2 {
                    // Root reads the image: never through a backing or data
                    // file it names.
                    let info = run(
                        "vm-backup-failed",
                        "qemu-img",
                        &["info", "--output=json", "-f", "qcow2", &image],
                    )?;
                    let info: serde_json::Value = serde_json::from_str(&info)
                        .map_err(|e| Refusal("vm-backup-failed", e.to_string()))?;
                    backup::check_image_info(&info).map_err(|p| Refusal("vm-damaged", p.1))?;
                    (image, "qcow2")
                } else {
                    (image, "raw")
                }
            }
        };
        let out = format!("{dir}/{disk}.qcow2");
        let converted = run(
            "vm-backup-failed",
            "qemu-img",
            &[
                "convert",
                "-c",
                "-f",
                source_format,
                "-O",
                "qcow2",
                &source,
                &out,
            ],
        );
        drop(shown);
        converted?;
        files.push(record(dir, &format!("{disk}.qcow2"))?);
        done += size;
        jobs.update(id, |j| j.progress = done as f64 / total as f64);
    }
    let manifest = Manifest {
        schema: 1,
        config: config.clone(),
        files,
        created_at: super::now(),
        scheduled,
    };
    std::fs::write(
        format!("{dir}/manifest.json.new"),
        serde_json::to_vec_pretty(&manifest).expect("manifest"),
    )
    .and_then(|()| {
        std::fs::rename(
            format!("{dir}/manifest.json.new"),
            format!("{dir}/manifest.json"),
        )
    })
    .map_err(|e| Refusal("vm-backup-failed", e.to_string()))
}

fn restore_job(
    vms: &Vms,
    jobs: &Jobs,
    id: &str,
    backup_id: &str,
    name: &str,
    pool: &str,
) -> Result<String, Refusal> {
    let _reserved = vms.guards.reserve(name)?;
    let (_, original, _, dir) = super::ops::resolve_backup(vms, backup_id)?;
    let manifest = checked_manifest(&dir, &original)?;
    jobs.update(id, |j| j.detail = "checking".into());
    for f in &manifest.files {
        let sum = sha256_file(&format!("{dir}/{}", f.name))
            .map_err(|e| Refusal("vm-restore-failed", e.to_string()))?;
        if sum != f.sha256 {
            return Err(Refusal(
                "backup-damaged",
                format!("{} does not match its checksum", f.name),
            ));
        }
        if f.name.ends_with(".qcow2") {
            let info = run(
                "backup-damaged",
                "qemu-img",
                &[
                    "info",
                    "--output=json",
                    "-f",
                    "qcow2",
                    &format!("{dir}/{}", f.name),
                ],
            )?;
            let info: serde_json::Value = serde_json::from_str(&info)
                .map_err(|e| Refusal("backup-damaged", e.to_string()))?;
            backup::check_image_info(&info).map_err(refusal)?;
        }
    }
    let kind = vms.pool_kind(pool)?;
    let keep = name == original && !vms.states().contains_key(name);
    let carried = backup::carried(&manifest.config, keep);
    if carried.tpm {
        let archive = format!("{dir}/{}", backup::TPM);
        let verbose = run("backup-damaged", "tar", &["-tvf", &archive])?;
        let names = run(
            "backup-damaged",
            "tar",
            &["--quoting-style=escape", "-tf", &archive],
        )?;
        backup::check_tpm_listing(&verbose, &names).map_err(refusal)?;
    }
    let mut taken: Vec<String> = vms
        .configs()
        .into_iter()
        .flat_map(|(c, _)| c.networks.into_iter().map(|n| n.mac))
        .collect();
    let config = backup::restore_config(&manifest.config, name, pool, kind, keep, new_uuid, || {
        let mac = new_mac(&taken);
        taken.push(mac.clone());
        mac
    });
    jobs.update(id, |j| j.detail = "creating".into());
    let total: u64 = config
        .disks
        .iter()
        .map(|d| match d.source {
            VmDiskSource::Volume { size_bytes, .. } => size_bytes,
            _ => 0,
        })
        .sum::<u64>()
        .max(1);
    super::ops::build_staged(vms, &config, |stage| {
        run_all_cmds(&stage.create_commands(&[], true))?;
        let mut done = 0;
        for disk in &config.disks {
            let VmDiskSource::Volume { format, size_bytes } = disk.source else {
                continue;
            };
            jobs.update(id, |j| j.detail = disk.id.clone());
            let input = format!("{dir}/{}.qcow2", disk.id);
            let target = stage.volume_path(&disk.id, format);
            match (kind, format) {
                (PoolKind::Btrfs, VmImageFormat::Qcow2) => {
                    run(
                        "vm-restore-failed",
                        "qemu-img",
                        &["convert", "-f", "qcow2", "-O", "qcow2", &input, &target],
                    )?;
                }
                _ => {
                    run_all_cmds(&stage.volume_create(disk))?;
                    if kind == PoolKind::Zfs {
                        wait_for(&target)?;
                    }
                    run(
                        "vm-restore-failed",
                        "qemu-img",
                        &["convert", "-n", "-f", "qcow2", "-O", "raw", &input, &target],
                    )?;
                }
            }
            done += size_bytes;
            jobs.update(id, |j| j.progress = done as f64 / total as f64);
        }
        if carried.nvram {
            std::fs::copy(format!("{dir}/{}", backup::NVRAM), stage.nvram())
                .map_err(|e| Refusal("vm-restore-failed", e.to_string()))?;
        } else if config.firmware != VmFirmware::Bios {
            super::ops::fresh_firmware(&config, stage)?;
        }
        if carried.tpm {
            // The archive was checked to hold only tpm/ files and directories.
            run(
                "vm-restore-failed",
                "tar",
                &[
                    "--no-same-owner",
                    "--no-same-permissions",
                    "-C",
                    &stage.dir(),
                    "-xf",
                    &format!("{dir}/{}", backup::TPM),
                ],
            )?;
            own_tpm(stage)?;
        }
        Ok(())
    })?;
    Ok(name.to_owned())
}

/// Gives a restored TPM to the account that runs it.
pub(crate) fn own_tpm(paths: &VmPaths) -> Result<(), Refusal> {
    let tpm = paths.tpm();
    for (tool, how) in [
        ("chown", ["-R", "-h", "tss:tss"].as_slice()),
        ("chmod", &["-R", "go-rwx"]),
    ] {
        let args: Vec<_> = how.iter().copied().chain(["--", &tpm]).collect();
        run("vm-restore-failed", tool, &args)?;
    }
    Ok(())
}

fn run_all_cmds(commands: &[Vec<String>]) -> Result<(), Refusal> {
    for c in commands {
        run_command("vm-restore-failed", c)?;
    }
    Ok(())
}

/// Runs queued jobs one at a time, for as long as the service runs.
pub async fn run_jobs(vms: Vms) {
    loop {
        // Jobs run one after another, so nothing writes a local backup
        // here. Off-site backups have snapshots of their own.
        let v = vms.clone();
        let _ = tokio::task::spawn_blocking(move || {
            remove_snapshots(&v, BACKUP_SNAPSHOT);
            for (pool, _) in v.pools() {
                if super::trust::named_state(&pool, super::trust::BACKUPS)
                    == super::trust::Root::Trusted
                {
                    remove_partial(Path::new(&layout::backups_dir(&pool)));
                }
            }
        })
        .await;
        let next = vms.jobs.queue.lock().expect("jobs").pop_front();
        let Some((id, spec)) = next else {
            vms.jobs.wake.notified().await;
            continue;
        };
        vms.jobs.update(&id, |j| j.state = "running".into());
        let v = vms.clone();
        let job = id.clone();
        let backup_vm = match &spec {
            Spec::Backup { vm, scheduled, .. } => Some((vm.clone(), *scheduled)),
            Spec::Restore { .. } => None,
        };
        let outcome = tokio::task::spawn_blocking(move || match spec {
            Spec::Backup {
                vm,
                pool,
                scheduled,
            } => backup_job(&v, &v.jobs, &job, &vm, &pool, scheduled),
            Spec::Restore {
                backup: b,
                name,
                pool,
            } => restore_job(&v, &v.jobs, &job, &b, &name, &pool),
        })
        .await
        .unwrap_or_else(|e| Err(Refusal("internal", e.to_string())));
        match &outcome {
            Ok(result) => tracing::info!(id, result, "VM job finished"),
            Err(e) => tracing::warn!(id, %e, "VM job failed"),
        }
        if let Some((vm, scheduled)) = backup_vm {
            {
                let mut failed = vms.jobs.failed.lock().expect("jobs");
                if outcome.is_ok() {
                    failed.remove(&vm);
                } else if scheduled {
                    failed.insert(vm.clone(), super::now());
                }
            }
            let v = vms.clone();
            let _ = tokio::task::spawn_blocking(move || {
                if let Ok((config, _)) = v.find(&vm) {
                    refresh_health(&v, &config, super::now());
                }
            })
            .await;
        }
        vms.jobs.update(&id, |j| {
            j.finished_at = super::now();
            match outcome {
                Ok(result) => {
                    j.state = "completed".into();
                    j.progress = 1.0;
                    j.detail = result;
                }
                Err(e) => {
                    j.state = "failed".into();
                    j.detail = e.to_string();
                }
            }
        });
    }
}

/// How long a failed scheduled backup waits before it is tried again.
const RETRY_AFTER: i64 = 3600;

/// Queues the scheduled backups that are due: after the latest slot there
/// is no complete backup, and no failure in the last hour.
pub fn backup_tick(vms: &Vms, now: i64) {
    let tz = jiff::tz::TimeZone::system();
    for (config, _) in vms.configs() {
        let last = refresh_health(vms, &config, now);
        let Some(s) = &config.backup_schedule else {
            continue;
        };
        if vms.jobs.busy_with(&config.name) {
            continue;
        }
        let failed_at = vms
            .jobs
            .failed
            .lock()
            .expect("jobs")
            .get(&config.name)
            .copied();
        if waiting_to_retry(failed_at, now) {
            continue;
        }
        if schedule::due(s, last, now, &tz) {
            tracing::info!(vm = config.name, pool = s.pool, "scheduled VM backup");
            vms.jobs.queue_backup(&config.name, &s.pool, true);
        }
    }
}

/// Notes how a VM's backups are doing and returns when the last complete one
/// on the scheduled pool was made. Interrupted ones do not count, so the
/// schedule tries again.
fn refresh_health(vms: &Vms, config: &VmConfig, now: i64) -> Option<i64> {
    let schedule = config.backup_schedule.as_ref();
    let pools: Vec<String> = match schedule {
        Some(s) => vec![s.pool.clone()],
        None => vms.pools().into_iter().map(|(p, _)| p).collect(),
    };
    let last = pools
        .iter()
        .flat_map(|pool| made(vms, config, pool))
        .map(|b| b.created_at)
        .max();
    let overdue = schedule.is_some_and(|s| {
        // Before the first backup, the time counts from the last change of
        // the VM's settings, such as turning the schedule on.
        let since = last.or_else(|| {
            let (_, paths) = vms.find(&config.name).ok()?;
            let changed = std::fs::metadata(paths.config()).ok()?.modified().ok()?;
            let changed = changed.duration_since(std::time::UNIX_EPOCH).ok()?;
            i64::try_from(changed.as_secs()).ok()
        });
        since.is_some_and(|since| schedule::overdue(s, since, now, &jiff::tz::TimeZone::system()))
    });
    let failed_at = vms
        .jobs
        .failed
        .lock()
        .expect("jobs")
        .get(&config.name)
        .copied();
    vms.jobs.health.lock().expect("jobs").insert(
        config.name.clone(),
        VmBackupHealth {
            failed_at,
            overdue,
            last_at: last,
        },
    );
    last
}

/// Whether a failed scheduled backup still waits before it is tried again.
fn waiting_to_retry(failed_at: Option<i64>, now: i64) -> bool {
    failed_at.is_some_and(|t| now - t < RETRY_AFTER)
}

/// Defines every VM in libvirt from its configuration, so libvirt knows the
/// VMs of pools mounted since it last ran. Only configurations that
/// validate against the host as it is now are defined.
pub fn reconcile(vms: &Vms) {
    let states = vms.states();
    for (config, paths) in vms.configs() {
        let running = matches!(
            states.get(&config.name),
            Some(VmState::Running | VmState::Paused)
        );
        if running {
            continue;
        }
        if let Err(p) = enzimos_server_vms::validate::check(&config, &vms.host_view(&config.name)) {
            tracing::warn!(vm = config.name, %p, "not defining a VM that does not fit this server now");
            continue;
        }
        if let Err(e) = vms.define(&config, &paths) {
            tracing::warn!(vm = config.name, %e, "cannot define a VM");
        }
    }
}

/// Starts the VMs marked to start with the server, in order, once per
/// boot. Waits for each VM's pool to be mounted (up to two minutes).
pub async fn autostart(vms: Vms) {
    let marker = format!("{}/autostarted", super::RUNTIME_DIR);
    if Path::new(&marker).exists() {
        AUTOSTARTED.store(true, Ordering::Relaxed);
        return;
    }
    let _ = std::fs::create_dir_all(super::RUNTIME_DIR);
    let _ = std::fs::write(&marker, b"");
    let mut waited = 0;
    while waited < 120 {
        let admitted = tokio::task::spawn_blocking(|| {
            crate::storage::smart_pools::workloads::waiting().is_ok_and(|w| w.is_empty())
        })
        .await
        .unwrap_or(false);
        if admitted && vms.pools().iter().all(|(p, _)| vms.pool_mounted(p)) {
            break;
        }
        tokio::time::sleep(Duration::from_secs(5)).await;
        waited += 5;
    }
    let v = vms.clone();
    let _ = tokio::task::spawn_blocking(move || reconcile(&v)).await;
    let _ = tokio::task::spawn_blocking(move || {
        let configs = vms.configs().into_iter().map(|(c, _)| c).collect();
        start_in_order(&vms, configs)
    })
    .await;
    AUTOSTARTED.store(true, Ordering::Relaxed);
}

static AUTOSTARTED: AtomicBool = AtomicBool::new(false);

/// Whether the VMs that start with the server had their turn.
pub fn autostarted() -> bool {
    AUTOSTARTED.load(Ordering::Relaxed)
}

/// Starts those of these VMs that are marked to start with the server and
/// aren't running. Returns the names of those that could not.
pub fn start_in_order(vms: &Vms, configs: Vec<VmConfig>) -> Vec<String> {
    // Devices go to a VM only once the host's own network is up, leases
    // included: until then a USB or PCI network adapter may be the one the
    // server is about to be reached through.
    let network_up = !configs
        .iter()
        .any(|c| c.autostart.enabled && takes_devices(c))
        || guard::bounded(150, "nm-online", &["-s", "-q", "--timeout=120"]);
    let mut failed = Vec::new();
    for (name, delay) in schedule::autostart_order(&configs) {
        let config = configs.iter().find(|c| c.name == name);
        if let Some(why) = config.and_then(|c| held_for_network(c, network_up)) {
            tracing::warn!(vm = name, why, "not started with the server");
            super::hold_autostart(&name, &why);
            failed.push(name);
            continue;
        }
        let risky = config.is_some_and(|c| !c.pci.is_empty());
        if risky && !try_again(Path::new(TRIES_DIR), &name) {
            let why = "Not started with the server: the server stopped working the last two times it started this VM with its devices. Start it by hand when you want to try again.";
            tracing::warn!(vm = name, why, "not started with the server");
            super::hold_autostart(&name, why);
            failed.push(name);
            continue;
        }
        if risky {
            let name = name.clone();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_secs(300));
                forget_tries(&name);
            });
        }
        let started = guard::confirmed_stopped(&name).and_then(|stopped| {
            if stopped {
                super::ops::start(vms, &name)
            } else {
                Ok(())
            }
        });
        match started {
            Ok(()) => tracing::info!(vm = name, delay, "started with the server"),
            // Someone else was faster.
            Err(_) if guard::confirmed_stopped(&name).is_ok_and(|stopped| !stopped) => {}
            Err(e) => {
                tracing::warn!(vm = name, %e, "could not start with the server");
                failed.push(name);
            }
        }
        if delay > 0 {
            std::thread::sleep(Duration::from_secs(delay.into()));
        }
    }
    failed
}

/// How often the server started a VM with PCI devices by itself without
/// still running five minutes later: one file each. A device can take the
/// whole server down with it, at every start again.
const TRIES_DIR: &str = "/var/lib/enzimos-server-system/vms/tries";

/// Counts a start with the server, on the disk before it happens. False
/// after two that the server didn't survive.
fn try_again(dir: &Path, name: &str) -> bool {
    let path = dir.join(name);
    let tries: u32 = std::fs::read_to_string(&path)
        .ok()
        .and_then(|s| s.trim().parse().ok())
        .unwrap_or(0);
    if tries >= 2 {
        return false;
    }
    let written = std::fs::create_dir_all(dir)
        .and_then(|()| std::fs::File::create(&path))
        .and_then(|mut f| {
            std::io::Write::write_all(&mut f, (tries + 1).to_string().as_bytes())?;
            f.sync_all()
        })
        .and_then(|()| std::fs::File::open(dir)?.sync_all());
    if let Err(e) = written {
        tracing::warn!(vm = name, %e, "cannot count a start with the server");
    }
    true
}

/// The server stops in good order: its starts of VMs went well.
pub fn stopping() {
    let _ = std::fs::remove_dir_all(TRIES_DIR);
}

/// The server outlived the start, or a person starts the VM themselves.
pub fn forget_tries(name: &str) {
    let _ = std::fs::remove_file(Path::new(TRIES_DIR).join(name));
}

fn takes_devices(c: &VmConfig) -> bool {
    !c.usb.is_empty() || !c.pci.is_empty()
}

/// Why a VM with USB or PCI devices does not start with the server: the
/// host's network was not confirmed up.
pub fn held_for_network(c: &VmConfig, network_up: bool) -> Option<String> {
    (!network_up && takes_devices(c)).then(|| {
        "Not started with the server: its USB or PCI devices go to it only once the server's own network is up, and that was not confirmed. Start it once the server is reachable as usual.".to_owned()
    })
}

/// Samples every ten seconds (two while watched), and every
/// half minute gives back what VMs that stopped by themselves held.
pub async fn sampler(vms: Vms) {
    let mut interval = tokio::time::interval(Duration::from_secs(2));
    let mut ticks = 0u32;
    loop {
        interval.tick().await;
        ticks = ticks.wrapping_add(1);
        let watching = vms.stats.lock().expect("stats lock").watching();
        if watching || ticks.is_multiple_of(5) {
            let v = vms.clone();
            let _ = tokio::task::spawn_blocking(move || super::queries::sample(&v)).await;
        }
        if ticks.is_multiple_of(15) {
            let v = vms.clone();
            let _ = tokio::task::spawn_blocking(move || {
                super::ops::reconcile_after_stop(&v);
                guard::thaw_recorded(&v.guards);
            })
            .await;
        }
    }
}

/// The loops VMs need, started once the service has its bus name.
pub fn spawn(vms: &Vms) {
    tokio::task::spawn_blocking(super::bootctl::finish_at_start);
    tokio::spawn(run_jobs(vms.clone()));
    tokio::spawn(sampler(vms.clone()));
    tokio::spawn(autostart(vms.clone()));
    super::usb_hotplug::spawn_monitor(vms.clone());
    let v = vms.clone();
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(5 * 60));
        loop {
            interval.tick().await;
            let v = v.clone();
            let _ = tokio::task::spawn_blocking(move || backup_tick(&v, super::now())).await;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_vm_that_took_the_server_down_twice_waits_for_a_person() {
        let dir = tempfile::tempdir().unwrap();
        assert!(try_again(dir.path(), "desk") && try_again(dir.path(), "desk"));
        assert!(!try_again(dir.path(), "desk"));
        assert!(try_again(dir.path(), "other"));
    }

    #[test]
    fn vms_with_devices_wait_for_the_hosts_network() {
        let mut c = enzimos_server_vms::presets::preset(
            enzimos_server_protocol::VmOs::Linux,
            "win11",
            "tank",
            "x.iso",
            &[],
        );
        assert_eq!(
            held_for_network(&c, false),
            None,
            "no devices, nothing to wait for"
        );
        c.usb.push(enzimos_server_protocol::VmUsb {
            vendor_id: "0bda".into(),
            product_id: "8153".into(),
            name: "USB Ethernet".into(),
            serial: String::new(),
            port: String::new(),
        });
        assert!(held_for_network(&c, false).is_some());
        assert_eq!(held_for_network(&c, true), None);
    }

    #[test]
    fn interrupted_backups_are_retried_after_a_pause() {
        assert!(!waiting_to_retry(None, 10_000));
        assert!(waiting_to_retry(Some(10_000), 10_000 + RETRY_AFTER - 1));
        assert!(!waiting_to_retry(Some(10_000), 10_000 + RETRY_AFTER));
    }

    #[test]
    fn a_backup_never_replaces_or_removes_another() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("win11/20261218-101500");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("manifest.json"), b"complete").unwrap();
        let dir = dir.to_string_lossy().into_owned();
        // A copy fails halfway: the existing backup keeps every byte.
        let failed = write_backup(&dir, |stage| {
            std::fs::write(format!("{stage}/manifest.json"), b"partial").unwrap();
            Err(Refusal("vm-backup-failed", "disk full".into()))
        });
        assert!(failed.is_err());
        assert_eq!(
            std::fs::read(format!("{dir}/manifest.json")).unwrap(),
            b"complete"
        );
        // A finished backup with the same stamp is not published over it.
        let taken = write_backup(&dir, |stage| {
            std::fs::write(format!("{stage}/manifest.json"), b"newer").unwrap();
            Ok(())
        });
        assert_eq!(taken.unwrap_err().0, "name-taken");
        assert_eq!(
            std::fs::read(format!("{dir}/manifest.json")).unwrap(),
            b"complete"
        );
        let left: Vec<_> = std::fs::read_dir(root.path().join("win11"))
            .unwrap()
            .collect();
        assert_eq!(left.len(), 1, "staging directories are removed");
        // What an interrupted backup left goes, and nothing else.
        std::fs::create_dir(root.path().join("win11/Stage-0123456789ab")).unwrap();
        remove_partial(root.path());
        let left = std::fs::read_dir(root.path().join("win11")).unwrap();
        assert_eq!(left.count(), 1);
        assert!(Path::new(&dir).exists());
        // A free stamp is published.
        let fresh = root
            .path()
            .join("win11/20261218-101501")
            .to_string_lossy()
            .into_owned();
        write_backup(&fresh, |stage| {
            std::fs::write(format!("{stage}/manifest.json"), b"new").unwrap();
            Ok(())
        })
        .unwrap();
        assert_eq!(
            std::fs::read(format!("{fresh}/manifest.json")).unwrap(),
            b"new"
        );
    }

    #[test]
    fn jobs_are_listed_until_an_hour_after_they_finish() {
        let jobs = Jobs::default();
        let id = jobs.queue_backup("win11", "tank", false);
        assert!(jobs.busy_with("win11"));
        let started = jobs.list()[0].started_at;
        // A long job: it finishes three hours after it started.
        let finished = started + 3 * 3600;
        jobs.update(&id, |j| {
            j.state = "completed".into();
            j.finished_at = finished;
        });
        assert!(!jobs.busy_with("win11"));
        assert_eq!(
            jobs.list_at(finished + 60).len(),
            1,
            "still listed right after it finished"
        );
        assert_eq!(jobs.list_at(finished + KEEP_FINISHED - 1).len(), 1);
        assert!(jobs.list_at(finished + KEEP_FINISHED).is_empty());
    }

    #[test]
    fn manifests_round_trip_and_hash() {
        let dir = tempfile::tempdir().unwrap();
        let config = enzimos_server_vms::presets::preset(
            enzimos_server_protocol::VmOs::Linux,
            "deb",
            "tank",
            "",
            &[],
        );
        let m = Manifest {
            schema: 1,
            config,
            files: vec![],
            created_at: 1,
            scheduled: true,
        };
        // A backup from before the mark existed, and one of an earlier VM of
        // the same name, are not the schedule's to remove.
        let mut old = serde_json::to_value(&m).unwrap();
        old.as_object_mut().unwrap().remove("scheduled");
        assert!(!serde_json::from_value::<Manifest>(old).unwrap().scheduled);
        let mut vm = m.config.clone();
        vm.uuid = "a".into();
        assert!(!is_of(&m, &vm));
        std::fs::write(
            dir.path().join("manifest.json"),
            serde_json::to_vec(&m).unwrap(),
        )
        .unwrap();
        assert_eq!(
            read_manifest(dir.path().to_str().unwrap())
                .unwrap()
                .config
                .name,
            "deb"
        );
        assert!(read_manifest("/nonexistent").is_none());
        std::fs::write(dir.path().join("x"), b"abc").unwrap();
        assert_eq!(
            sha256_file(dir.path().join("x").to_str().unwrap()).unwrap(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    /// A backup's disks come from the snapshot's configuration, not from a
    /// configuration read before it: a disk added meanwhile is in it.
    #[test]
    fn backups_follow_the_snapshot_configuration() {
        let dir = tempfile::tempdir().unwrap();
        let paths = VmPaths::new(PoolKind::Btrfs, "tank", "deb");
        let mut config = enzimos_server_vms::presets::preset(
            enzimos_server_protocol::VmOs::Linux,
            "deb",
            "tank",
            "",
            &[],
        );
        config.disks.push(enzimos_server_protocol::VmDisk {
            id: "disk1".into(),
            bus: enzimos_server_protocol::VmDiskBus::Virtio,
            source: VmDiskSource::Volume {
                size_bytes: 1 << 30,
                format: VmImageFormat::Raw,
            },
        });
        let snap = dir.path().join("snap");
        std::fs::create_dir_all(&snap).unwrap();
        std::fs::write(snap.join("vm.json"), serde_json::to_vec(&config).unwrap()).unwrap();
        let read = config_in(snap.to_str().unwrap(), "deb").unwrap();
        assert_eq!(
            backup::expected_files(&read).len(),
            4,
            "vm.json, nvram, disk0 and disk1"
        );
        assert!(
            config_in(snap.to_str().unwrap(), "other").is_err(),
            "a snapshot of another VM"
        );
        assert!(snapshot_config(&paths, "vm-missing").is_err());
    }
}
