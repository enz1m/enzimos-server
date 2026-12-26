//! Adopted arrays: an Unraid array taken over read-write. Its data disks keep
//! their own XFS or btrfs file systems, mounted under `/srv/arrays/NAME`, and
//! mergerfs merges them into the pool at `/srv/pools/NAME`. Their top-level
//! folders, Unraid's shares, become ordinary shares.
//!
//! Parity is a separate, explicit choice. Adoption never opens the old parity
//! disk, so until a parity mode is chosen the array is unprotected and the
//! old parity disk stays exactly as it was. Choosing SnapRAID erases that disk,
//! or an empty one, and keeps SnapRAID parity on it.
//!
//! The mounts are systemd units, so the array comes back at every start
//! without this service. An array with encrypted disks stays locked after a
//! start until the user unlocks it with the Unraid passphrase, which is
//! never stored: its units are started by the unlock, not at boot. Disks this
//! server encrypts itself (SnapRAID's parity disk, replacement disks) get the
//! same passphrase: a key kept on the other disks could be lost with them.

use std::collections::BTreeMap;
use std::os::unix::process::ExitStatusExt;
use std::path::Path;
use std::process::{Command, Stdio};

use enzimos_server_protocol::{
    ArrayParity, DiskRole, ImportKind, MissingDisk, PoolKind, PoolLayout, ShareAccess, StorageDisk,
};
use serde_json::{Value, json};

use super::encryption::LockedString;
use super::import::{ImportDisk, candidates, check_import_identities};
use super::state::{ArrayConfig, ArrayDisk, Durable, ManagedPool, ShareConfig, StateFiles};
use super::{POOL_ROOT, inventory, param_str, run, shares, try_run, valid_name};
use crate::operation::Refusal;
use crate::provider::{ProgressFn, Provider, RunFuture};

pub const ARRAY_ROOT: &str = "/srv/arrays";
pub(super) const UNITS: &str = "/etc/systemd/system";
pub(super) const PARITY_LABEL: &str = "snapraid";
pub(super) const SNAPRAID_CONF: &str = "/etc/snapraid.conf";
const NO_MEMORY: &str = "This server ran out of memory while working on the parity. Try again when less is running, or add memory.";
/// What SnapRAID keeps in memory for each block of data, in bytes.
const BLOCK_MEMORY: u64 = 20;
/// How much SnapRAID works through before it saves how far it got. After a
/// power cut it goes on from there.
const AUTOSAVE_GB: u64 = 500;
pub(super) const SNAPRAID_STATE: &str = "/var/lib/enzimos-server-system/snapraid";
/// Where earlier versions kept random keys for disks this server encrypted.
const KEY_DIR: &str = ".enzimos/keys";
/// mergerfs places new files on the disk with the most free space.
const MERGERFS_OPTIONS: &str =
    "allow_other,cache.files=off,dropcacheonclose=true,category.create=mfs,moveonenospc=true";

/// What uses the pools.
const USERS: &str = "enzimos-server-pool-unlock.service smb.service nfsv4-server.service nfs-server.service docker.service virtqemud.service libvirt-guests.service enzimos-server-ai.service enzimos-server-system.service";

/// The space mergerfs keeps free on each disk: 4 GiB, or a twentieth of the
/// smallest disk when that is less.
pub fn min_free(disks: &[ArrayDisk]) -> u64 {
    let smallest = disks.iter().map(|d| d.size_bytes).min().unwrap_or(0);
    (smallest / 20).min(4 << 30)
}

/// The top-level folders of an array's merged view: its datasets and shares.
pub fn folders(pool: &str) -> Vec<String> {
    let mut out: Vec<String> = std::fs::read_dir(format!("{POOL_ROOT}/{pool}"))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|kind| kind.is_dir()))
        .filter_map(|e| e.file_name().to_str().map(str::to_owned))
        .filter(|n| folder_name(n))
        .map(|n| format!("{pool}/{n}"))
        .collect();
    out.sort();
    out
}

/// A folder an Unraid share can come from: one path component, not hidden
/// and not a file system's own folder. Its name goes into the Samba and NFS
/// configuration, so it has no control characters, quotes, backslashes or
/// `%` (Samba's substitutions).
pub fn folder_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 255
        && !name.starts_with('.')
        && name != "lost+found"
        && !name
            .chars()
            .any(|c| c.is_control() || matches!(c, '/' | '"' | '\\' | '%'))
}

fn mounted(path: &str) -> bool {
    try_run("findmnt", &["-n", "-o", "TARGET", "--mountpoint", path]).is_some()
}

/// Whether an array disk is mounted and still connected. One that is pulled
/// out stays mounted.
fn works(disk: &ArrayDisk) -> bool {
    try_run(
        "findmnt",
        &["-n", "-o", "SOURCE", "--mountpoint", &disk.mount],
    )
    .and_then(|source| std::fs::canonicalize(source.trim()).ok())
    .and_then(|device| Some(device.file_name()?.to_str()?.to_owned()))
    .is_some_and(|name| super::mirror::is_connected(&name))
}

/// `online` with every disk and the merged view mounted; `locked` while
/// encrypted disks wait for the passphrase; `degraded` when a data disk is
/// missing (its files are gone from the merged view, which then opens
/// read-only); otherwise `unavailable`.
pub fn health(pool: &ManagedPool) -> String {
    let Some(array) = &pool.array else {
        return "unavailable".into();
    };
    let open = mounted(&format!("{POOL_ROOT}/{}", pool.name));
    if open && array.disks.iter().all(works) {
        return "online".into();
    }
    let present = |d: &ArrayDisk| Path::new(&d.by_id).exists();
    let locked = |d: &ArrayDisk| {
        d.encrypted && present(d) && !Path::new(&format!("/dev/mapper/{}", d.mapper)).exists()
    };
    // Also with a disk missing: the others need the passphrase first.
    if !open && array.disks.iter().any(locked) {
        return "locked".into();
    }
    if open || array.disks.iter().any(|d| !present(d)) {
        return "degraded".into();
    }
    "unavailable".into()
}

/// Whether every disk of an array can be read. The files on a missing one are
/// just gone from the merged view.
pub(crate) fn whole(pool: &ManagedPool) -> bool {
    pool.array.is_some() && health(pool) == "online"
}

/// The disks to open an array from while others are missing.
fn left_open(
    array: &ArrayConfig,
    connected: impl Fn(&ArrayDisk) -> bool,
    works: impl Fn(&ArrayDisk) -> bool,
) -> Option<Vec<&ArrayDisk>> {
    let left: Vec<&ArrayDisk> = array.disks.iter().filter(|d| connected(d)).collect();
    let missing = left.len() < array.disks.len();
    // The folder of a disk that isn't mounted is on the system disk.
    (missing && !left.is_empty() && left.iter().all(|d| works(d))).then_some(left)
}

/// Opens arrays that a missing disk kept closed read-only from the disks that
/// are left. Their own unit needs every disk, and has given up when this
/// service starts.
pub fn open_left(state: &StateFiles) {
    for pool in state.durable().pools {
        let Some(array) = &pool.array else { continue };
        let path = format!("{POOL_ROOT}/{}", pool.name);
        let durable = state.durable();
        if !super::health::pool_busy(&pool.name)
            && let Err(e) = super::mirror::array_not_rebuilt(state, &pool.name)
        {
            tracing::warn!(pool = pool.name, %e, "after a replacement that stopped");
        }
        if rebuilding_data(&durable, &pool) {
            if let Some(key) = claim_unchanged(state, &durable, &pool) {
                close_unfinished(&durable, &pool);
                super::health::release(&key);
            }
            continue;
        }
        if let Err(e) = restore_units(state, &durable, &pool) {
            tracing::warn!(pool = pool.name, %e, "the units of an array could not be written again");
        }
        if mounted(&path) {
            if durable.stopped.contains_key(&pool.name)
                && !super::mirror::is_read_only(state, &pool)
                && !super::health::pool_busy(&pool.name)
                && let Err(e) = super::mirror::open_array(state, &pool)
            {
                tracing::warn!(pool = pool.name, %e, "what was stopped for a replacement");
            }
            continue;
        }
        // Stopped between the end of a rebuild and opening it again.
        if array.parity_mode == "snapraid" && !encrypted(array) && array.disks.iter().all(works) {
            let Some(key) = claim_unchanged(state, &durable, &pool) else {
                continue;
            };
            let opened = open_rebuilt(&pool);
            super::health::release(&key);
            if let Err(e) = opened.and_then(|()| shares::sync_runtime_exports(state)) {
                tracing::warn!(pool = pool.name, %e, "an array with all its disks did not open");
            }
            continue;
        }
        let connected = |d: &ArrayDisk| Path::new(&d.by_id).exists();
        let Some(left) = left_open(array, connected, works) else {
            continue;
        };
        let Some(key) = claim_unchanged(state, &durable, &pool) else {
            continue;
        };
        let opened = mount_left(state, &pool.name, &path, &left);
        if opened.is_err()
            && let Err(e) = make_writable(&pool)
        {
            tracing::warn!(pool = pool.name, %e, "a disk of an array stays read-only");
        }
        super::health::release(&key);
        if let Err(e) = opened.and_then(|()| shares::sync_runtime_exports(state)) {
            tracing::warn!(pool = pool.name, %e, "an array with a missing disk did not open");
        }
    }
}

/// Claims an array for a repair. Not when it was released or changed, or a
/// replacement began or ended, after `durable` was read.
fn claim_unchanged(state: &StateFiles, durable: &Durable, pool: &ManagedPool) -> Option<String> {
    let key = format!("{}/unlock", pool.name);
    if super::health::pool_busy(&pool.name) || !super::health::claim(&key) {
        return None;
    }
    let now = state.durable();
    if now.pools.contains(pool) && rebuilding_data(&now, pool) == rebuilding_data(durable, pool) {
        return Some(key);
    }
    super::health::release(&key);
    None
}

/// Writes the units of a recorded array again when a power cut right after the
/// takeover lost them, and opens it if it needs no passphrase.
fn restore_units(state: &StateFiles, durable: &Durable, pool: &ManagedPool) -> Result<(), Refusal> {
    let Some(array) = &pool.array else {
        return Ok(());
    };
    let at_boot = !encrypted(array);
    let there = |unit: &str| {
        let wanted = format!("{UNITS}/multi-user.target.wants/{unit}");
        std::fs::metadata(format!("{UNITS}/{unit}")).is_ok_and(|m| m.len() > 0)
            && (!at_boot || Path::new(&wanted).exists())
    };
    let mut units = Vec::new();
    let mut texts = Vec::new();
    for disk in &array.disks {
        units.push(unit_name(&disk.mount)?);
        let text = disk_unit(&device(disk), &disk.mount, &disk.filesystem, at_boot);
        texts.push((disk.mount.clone(), text));
    }
    let mounts: Vec<String> = array.disks.iter().map(|d| d.mount.clone()).collect();
    let text = merged_unit(&pool.name, &mounts, &units, min_free(&array.disks), at_boot);
    let merged = format!("{POOL_ROOT}/{}", pool.name);
    units.push(unit_name(&merged)?);
    texts.push((merged, text));
    if let Some(disk) = used_parity(array) {
        units.push(unit_name(&disk.mount)?);
        texts.push((
            disk.mount.clone(),
            disk_unit(&device(disk), &disk.mount, "xfs", at_boot),
        ));
    }
    if units.iter().all(|unit| there(unit)) {
        return Ok(());
    }
    let Some(key) = claim_unchanged(state, durable, pool) else {
        return Ok(());
    };
    let restored = || -> Result<(), Refusal> {
        for (unit, (mount, text)) in units.iter().zip(&texts) {
            std::fs::create_dir_all(mount).map_err(|e| Refusal("command-failed", e.to_string()))?;
            write_file(&format!("{UNITS}/{unit}"), text)?;
        }
        run("command-failed", "systemctl", &["daemon-reload"])?;
        if at_boot {
            let all: Vec<&str> = units.iter().map(String::as_str).collect();
            run(
                "mount-failed",
                "systemctl",
                &[&["enable", "--now"], &all[..]].concat(),
            )?;
            let_shares_in(state, &pool.name)?;
            shares::sync_runtime_exports(state)?;
        }
        Ok(())
    };
    let restored = restored();
    super::health::release(&key);
    restored
}

/// The power cut can also have lost the permissions that let the shares into
/// their folders.
fn let_shares_in(state: &StateFiles, pool: &str) -> Result<(), Refusal> {
    let inside = format!("{pool}/");
    for share in state.durable().shares {
        if !share.source.starts_with(&inside) {
            continue;
        }
        let group = try_run("stat", &["-c", "%G", &share.path]);
        if group.is_some_and(|group| group.trim() != shares::GROUP) {
            run("command-failed", "chgrp", &[shares::GROUP, &share.path])?;
            run("command-failed", "chmod", &["2770", &share.path])?;
        }
    }
    Ok(())
}

fn mount_left(
    state: &StateFiles,
    pool: &str,
    path: &str,
    left: &[&ArrayDisk],
) -> Result<(), Refusal> {
    // The parity can only bring the missing files back as long as nothing
    // changes on the other disks.
    for disk in left {
        remount(disk, "remount,ro")?;
    }
    state.update_runtime(|r| {
        r.locked_pools
            .insert(pool.to_owned(), super::mirror::READ_ONLY.to_owned());
        Ok(())
    })?;
    let from: Vec<&str> = left.iter().map(|d| d.mount.as_str()).collect();
    let options = format!("ro,{MERGERFS_OPTIONS},fsname={pool}");
    // In its own scope, mergerfs goes on when this service restarts.
    let mount = ["--scope", "--collect", "--quiet", "mount", "-t", "mergerfs"];
    let what = ["-o", &options, &from.join(":"), path];
    let mounted = run("mount-failed", "systemd-run", &[&mount[..], &what].concat());
    if mounted.is_err() {
        state.update_runtime(|r| {
            r.locked_pools.remove(pool);
            Ok(())
        })?;
    }
    mounted.map(|_| ())
}

fn remount(disk: &ArrayDisk, how: &str) -> Result<(), Refusal> {
    run("mount-failed", "mount", &["-o", how, &disk.mount]).map(drop)
}

/// Lets a rebuild and the parity update write to the disks of an array that
/// was open read-only.
pub(super) fn make_writable(pool: &ManagedPool) -> Result<(), Refusal> {
    let mut disks = pool.array.iter().flat_map(|a| &a.disks);
    disks.try_for_each(|disk| match works(disk) {
        true => remount(disk, "remount,rw"),
        false => Ok(()),
    })
}

/// The disks that have their own folder, with SnapRAID's parity disk.
pub(super) fn mounted_disks(array: &ArrayConfig) -> impl Iterator<Item = &ArrayDisk> {
    array.disks.iter().chain(used_parity(array))
}

/// Takes the folder of a disk that is gone out of an open array, so that new
/// files go to the other disks, and puts it back when the disk is.
pub fn follow_disks(state: &StateFiles) {
    for pool in state.durable().pools {
        let Some(array) = &pool.array else { continue };
        let path = format!("{POOL_ROOT}/{}", pool.name);
        if mounted(&path)
            && !super::mirror::is_read_only(state, &pool)
            && !super::health::pool_busy(&pool.name)
            && let Err(e) = merge_connected(&path, &array.disks)
        {
            tracing::warn!(pool = pool.name, %e, "the merged folder can keep a missing disk");
        }
    }
}

/// Has a mounted mergerfs use the folders of the disks that are there.
fn merge_connected(path: &str, disks: &[ArrayDisk]) -> std::io::Result<()> {
    let control = format!("{path}/.mergerfs");
    let key = "user.mergerfs.branches";
    let mut buf = vec![0; 64 * 1024];
    let len = rustix::fs::getxattr(&control, key, &mut buf[..])?;
    let now = String::from_utf8_lossy(&buf[..len]);
    let now: Vec<&str> = now
        .split(':')
        .map(|b| b.split('=').next().unwrap_or(b))
        .collect();
    // Not asked for each disk: a question that fails must not look like a disk
    // that is gone.
    let mounts = std::fs::read_to_string("/proc/self/mountinfo")?;
    let there = |d: &&ArrayDisk| {
        mounts.lines().any(|line| {
            line.split_once(" - ").is_some_and(|(place, source)| {
                place.split(' ').nth(4) == Some(d.mount.as_str())
                    && source
                        .split(' ')
                        .nth(1)
                        .and_then(|device| std::fs::canonicalize(device).ok())
                        .and_then(|device| Some(device.file_name()?.to_str()?.to_owned()))
                        .is_some_and(|name| super::mirror::is_connected(&name))
            })
        })
    };
    let left: Vec<&str> = disks
        .iter()
        .filter(there)
        .map(|d| d.mount.as_str())
        .collect();
    if left.is_empty() || left == now {
        return Ok(());
    }
    tracing::warn!(path, ?left, "the disks of the merged folder changed");
    let flags = rustix::fs::XattrFlags::empty();
    Ok(rustix::fs::setxattr(
        &control,
        key,
        left.join(":").as_bytes(),
        flags,
    )?)
}

/// The block device holding an array disk's file system.
pub fn device(disk: &ArrayDisk) -> String {
    if disk.encrypted {
        format!("/dev/mapper/{}", disk.mapper)
    } else {
        format!("{}-part1", disk.by_id)
    }
}

pub(super) fn encrypted(array: &ArrayConfig) -> bool {
    array.disks.iter().any(|d| d.encrypted)
}

/// The array's parity as the dashboard shows it. `last_sync` is when it was
/// last completed.
pub fn parity_status(array: &ArrayConfig, last_sync: Option<i64>) -> ArrayParity {
    ArrayParity {
        mode: array.parity_mode.clone(),
        disk: array.parity_disk.as_ref().map(|d| d.id.clone()),
        last_sync: last_sync.filter(|_| array.parity_mode == "snapraid"),
        encrypted: encrypted(array),
    }
}

/// The systemd mount unit for a path (`systemd-escape --path --suffix=mount`).
pub(super) fn unit_name(path: &str) -> Result<String, Refusal> {
    Ok(run(
        "command-failed",
        "systemd-escape",
        &["--path", "--suffix=mount", path],
    )?
    .trim()
    .to_owned())
}

/// A disk's mount unit: its partition by its stable name, or its mapping.
/// `at_boot` is false for an encrypted array, whose units the unlock starts.
/// The system's own folders are mounted first and don't wait for it: a disk
/// that doesn't answer would keep the whole start waiting.
pub fn disk_unit(device: &str, mount: &str, filesystem: &str, at_boot: bool) -> String {
    // nouuid: Unraid can leave XFS disks with the same file system UUID.
    let options = match filesystem {
        "xfs" => "nouuid,nodev,nosuid,nofail",
        _ => "nodev,nosuid,nofail",
    };
    format!(
        "# Written by enzimOS Server: a disk of an adopted array.\n\
         [Unit]\nDescription=Array disk {mount}\nAfter=local-fs.target\n\
         [Mount]\nWhat={device}\nWhere={mount}\nType={filesystem}\nOptions={options}\n{install}",
        install = install(at_boot),
    )
}

fn install(at_boot: bool) -> &'static str {
    if at_boot {
        "[Install]\nWantedBy=multi-user.target\n"
    } else {
        ""
    }
}

/// The merged view's mount unit: needs every data disk. The type is
/// `mergerfs`, which runs mergerfs's own mount helper; `fuse.mergerfs` would
/// need a `mount.fuse` helper the system does not have. What uses the pools
/// starts after it and stops before it.
pub fn merged_unit(
    pool: &str,
    disks: &[String],
    disk_units: &[String],
    min_free: u64,
    at_boot: bool,
) -> String {
    let units = disk_units.join(" ");
    format!(
        "# Written by enzimOS Server: the merged view of an adopted array.\n\
         [Unit]\nDescription=Array {pool}\nRequires={units}\nAfter={units}\nBefore={USERS}\n\
         [Mount]\nWhat={what}\nWhere={POOL_ROOT}/{pool}\nType=mergerfs\n\
         Options={MERGERFS_OPTIONS},minfreespace={min_free},fsname={pool},nofail\n{install}",
        what = disks.join(":"),
        install = install(at_boot),
    )
}

/// Runs SnapRAID with an array's configuration: whether it worked, and what
/// it said.
pub(super) fn snapraid(args: &[&str]) -> (bool, String) {
    let output = Command::new("snapraid")
        .args(["--conf", SNAPRAID_CONF])
        .args(args)
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .and_then(|child| {
            super::stop_first(&child);
            child.wait_with_output()
        });
    let output = match output {
        Ok(output) => output,
        Err(e) => return (false, format!("snapraid: {e}")),
    };
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    if output.status.signal() == Some(9) || text.contains("Low Memory") {
        return (false, NO_MEMORY.into());
    }
    (output.status.success(), text)
}

/// Like [`snapraid`], for a step that has to work.
pub(super) fn parity(code: &'static str, args: &[&str]) -> Result<(), Refusal> {
    let (ok, text) = snapraid(args);
    ok.then_some(())
        .ok_or_else(|| Refusal(code, super::health::last_lines(&text, 4)))
}

/// The block size in KiB that lets SnapRAID handle an array of this size in a
/// third of the memory. It can't be changed later without new parity. Larger
/// blocks waste more room on small files, so past 2 MiB there is none.
fn block_size(bytes: u64, memory: u64) -> Option<u64> {
    [256, 512, 1024, 2048]
        .into_iter()
        .find(|kib| bytes / (kib * 1024) * BLOCK_MEMORY <= memory / 3)
}

fn array_block_size(disks: &[ArrayDisk]) -> Result<u64, Refusal> {
    let bytes = disks.iter().map(|d| d.size_bytes).sum();
    let system = rustix::system::sysinfo();
    let memory = system.totalram as u64 * u64::from(system.mem_unit);
    block_size(bytes, memory).ok_or_else(|| {
        Refusal(
            "request-invalid",
            "This array is too large for the memory in this server. Add memory, then turn on parity.".into(),
        )
    })
}

/// SnapRAID's configuration for one array: the parity file on the parity
/// disk, a content file on every data disk and one on the system disk.
pub fn snapraid_conf(
    pool: &str,
    parity_mount: &str,
    disks: &[ArrayDisk],
    block_size: u64,
) -> String {
    let mut out = format!(
        "# Written by enzimOS Server for the adopted array {pool}.\n\
         blocksize {block_size}\n\
         parity {parity_mount}/snapraid.parity\n\
         content {SNAPRAID_STATE}/snapraid.content\n\
         autosave {AUTOSAVE_GB}\n"
    );
    for disk in disks {
        out.push_str(&format!("content {}/.snapraid.content\n", disk.mount));
    }
    for (n, disk) in disks.iter().enumerate() {
        out.push_str(&format!("data d{} {}\n", n + 1, disk.mount));
    }
    out.push_str(
        "exclude /lost+found/\nexclude *.unrecoverable\nexclude /tmp/\nexclude /.enzimos/\n",
    );
    out
}

fn write_file(path: &str, text: &str) -> Result<(), Refusal> {
    super::pools::write_unit(path, text)
}

fn largest(disks: &[ArrayDisk]) -> u64 {
    disks.iter().map(|d| d.size_bytes).max().unwrap_or(0)
}

/// A new partition's UUID, known before the disk is touched.
pub(super) fn partition_uuid() -> Result<String, Refusal> {
    std::fs::read_to_string("/proc/sys/kernel/random/uuid")
        .map(|uuid| uuid.trim().to_owned())
        .map_err(|e| Refusal("command-failed", e.to_string()))
}

fn partition_at(uuid: &str) -> Option<std::path::PathBuf> {
    (!uuid.is_empty())
        .then(|| std::fs::canonicalize(format!("/dev/disk/by-partuuid/{uuid}")).ok())
        .flatten()
}

/// Whether the disk at `by_id` still has the partition made for the array.
pub(super) fn holds(by_id: &str, partition: &str) -> bool {
    partition_at(partition).is_some_and(|made| {
        std::fs::canonicalize(format!("{by_id}-part1")).is_ok_and(|here| here == made)
    })
}

/// The mapping of a disk that this server encrypts for an array.
fn new_mapper(id: &str) -> String {
    let clean: String = id
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    format!("enzimos-array-{clean}")
}

/// Whether files of a data disk aren't all back on a new disk yet.
pub(super) fn rebuilding_data(durable: &Durable, pool: &ManagedPool) -> bool {
    let data = |old: &String| {
        let array = pool.array.as_ref();
        array.is_some_and(|a| a.disks.iter().any(|d| d.id == *old))
    };
    let attempts = durable.rebuilding_array(&pool.name);
    attempts.iter().any(|(_, r)| data(&r.old))
}

/// Opens an array whose disks are all back, now and after each restart.
pub(super) fn open_rebuilt(pool: &ManagedPool) -> Result<(), Refusal> {
    let Some(array) = &pool.array else {
        return Ok(());
    };
    if !array.disks.iter().all(|d| mounted(&d.mount)) {
        return Ok(());
    }
    let merged = unit_name(&format!("{POOL_ROOT}/{}", pool.name))?;
    if encrypted(array) {
        run("mount-failed", "systemctl", &["start", &merged])?;
    } else {
        run("mount-failed", "systemctl", &["enable", "--now", &merged])?;
    }
    Ok(())
}

/// Unmounts a disk of an array also when something still has files open on it.
/// The merged folder must be closed first.
pub(super) fn close(path: &str) -> Result<(), Refusal> {
    let stopped = run("command-failed", "systemctl", &["stop", &unit_name(path)?]);
    if mounted(path) {
        run("command-failed", "umount", &["--lazy", path])?;
    }
    if mounted(path) {
        stopped?;
    }
    Ok(())
}

/// Unmounts new disks whose files aren't all back, so that the replacement
/// can be tried again and nothing takes them for the old disk.
pub(super) fn close_unfinished(durable: &Durable, pool: &ManagedPool) {
    let Some(array) = &pool.array else { return };
    for (new, attempt) in durable.rebuilding_array(&pool.name) {
        let Some(slot) = mounted_disks(array).find(|d| d.id == attempt.old) else {
            continue;
        };
        let mapping = format!("/dev/mapper/{}", new_mapper(new));
        let source = try_run(
            "findmnt",
            &["-n", "-o", "SOURCE", "--mountpoint", &slot.mount],
        );
        let ours = source.is_some_and(|source| {
            source.trim() == mapping
                || std::fs::canonicalize(source.trim()).ok() == partition_at(&attempt.partition)
        });
        if ours {
            let _ = close(&slot.mount);
        }
        if Path::new(&mapping).exists() && !mounted(&slot.mount) {
            let _ = super::unraid::close(&new_mapper(new));
        }
    }
}

/// Erases a disk and gives it one partition with XFS for an array: plain, or
/// in an encrypted array LUKS with the array's `passphrase`. The mapping is
/// left open. The caller has made sure that no Smart Pool has the disk.
pub(super) fn prepare_disk(
    array: &ArrayConfig,
    disk: &super::pools::PlannedDisk,
    reviewed: &super::erase::Contents,
    mount: &str,
    label: &str,
    partition: &str,
    passphrase: Option<&str>,
) -> Result<ArrayDisk, Refusal> {
    if encrypted(array) && passphrase.is_none() {
        return Err(passphrase_needed());
    }
    let prepared = super::erase::erase_held(disk, reviewed)?;
    let mut changes = super::erase::Changes::default();
    changes.done(format!("{} {} was erased", disk.model, disk.serial));
    super::erase::handoff(&[prepared], || {
        format_disk(array, disk, mount, label, partition, passphrase)
    })
    .map_err(|e| changes.fail(e))
}

/// [`prepare_disk`] once the disk is erased.
fn format_disk(
    array: &ArrayConfig,
    disk: &super::pools::PlannedDisk,
    mount: &str,
    label: &str,
    uuid: &str,
    passphrase: Option<&str>,
) -> Result<ArrayDisk, Refusal> {
    let (id, by_id, size_bytes) = (disk.id.as_str(), disk.by_id.as_str(), disk.size_bytes);
    run(
        "command-failed",
        "sh",
        &[
            "-c",
            "printf 'label: gpt\\ntype=linux, uuid=%s\\n' \"$2\" | sfdisk --quiet \"$1\"",
            "sfdisk",
            by_id,
            uuid,
        ],
    )?;
    run("command-failed", "udevadm", &["settle"])?;
    let partition = format!("{by_id}-part1");
    // Each command below opens the new partition (or its mapping) by path:
    // right before and after each, the path must still be partition 1 of
    // this disk, and the mapping must sit on it.
    let part = || super::erase::verify_partition(&partition, by_id, 1);
    let kname = part()?;
    let mut disk = ArrayDisk {
        id: id.to_owned(),
        by_id: by_id.to_owned(),
        filesystem: "xfs".into(),
        size_bytes,
        mount: mount.to_owned(),
        encrypted: false,
        key: String::new(),
        mapper: String::new(),
    };
    if let Some(passphrase) = passphrase.filter(|_| encrypted(array)) {
        disk.mapper = new_mapper(id);
        super::unraid::format(&partition, passphrase.as_bytes())?;
        if part()? != kname {
            return Err(Refusal(
                "disk-changed",
                format!("{partition} changed while it was encrypted"),
            ));
        }
        super::unraid::close(&disk.mapper)?;
        super::unraid::open(&partition, &disk.mapper, passphrase.as_bytes(), false)?;
        disk.encrypted = true;
        disk.key = "passphrase".into();
    }
    let target = device(&disk);
    let check = || {
        if part()? != kname {
            return Err(Refusal(
                "disk-changed",
                format!("{partition} is another partition now"),
            ));
        }
        if disk.encrypted {
            super::erase::verify_mapper(&target, &kname)?;
        }
        Ok(())
    };
    check()?;
    let mut mkfs = vec!["-f", "-q", "-L", label];
    if label == PARITY_LABEL {
        // What XFS keeps free for these is missing for the parity of a full
        // disk of the same size.
        mkfs.extend(["-m", "reflink=0,rmapbt=0"]);
    }
    mkfs.push(&target);
    run("command-failed", "mkfs.xfs", &mkfs)?;
    check()?;
    Ok(disk)
}

fn passphrase_needed() -> Refusal {
    Refusal(
        "confirmation-required",
        "enter the array's passphrase first".into(),
    )
}

/// Checks the array's passphrase against a connected disk, for a new disk
/// that gets the same one.
pub fn check_passphrase(array: &ArrayConfig, passphrase: &str) -> Result<(), Refusal> {
    let disk = array
        .disks
        .iter()
        .chain(used_parity(array))
        .find(|d| d.key == "passphrase" && Path::new(&d.by_id).exists())
        .ok_or_else(|| {
            Refusal(
                "missing-member",
                "no disk with this passphrase is connected".into(),
            )
        })?;
    super::unraid::test(&format!("{}-part1", disk.by_id), passphrase.as_bytes())
}

/// The passphrase that was entered for this one change of an encrypted array.
pub(super) fn held_passphrase(
    array: &ArrayConfig,
    plan: &Value,
) -> Result<Option<LockedString>, Refusal> {
    if !encrypted(array) {
        return Ok(None);
    }
    let part = |key: &str| plan[key].as_str().unwrap_or_default();
    super::encryption::PENDING_SECRETS
        .consume(part("prepId"), part("prepActor"), part("prepSession"))
        .map(|secret| Some(secret.recovery_key))
}

/// The parity disk once SnapRAID uses it.
pub(super) fn used_parity(array: &ArrayConfig) -> Option<&ArrayDisk> {
    array
        .parity_disk
        .as_ref()
        .filter(|_| array.parity_mode == "snapraid")
}

/// Reads a disk's key from any mounted passphrase disk.
fn read_key(array: &ArrayConfig, mapper: &str) -> Option<Vec<u8>> {
    array
        .disks
        .iter()
        .filter(|d| d.key == "passphrase" && mounted(&d.mount))
        .find_map(|d| std::fs::read(format!("{}/{KEY_DIR}/{mapper}.key", d.mount)).ok())
}

/// Opens an encrypted array's disks and starts its mounts: the passphrase
/// disks with the user's passphrase, then those with a key kept on them. A
/// missing disk is skipped. The files open without the parity disk too.
pub fn unlock(state: &StateFiles, pool: &str, passphrase: &str) -> Result<Value, Refusal> {
    let durable = state.durable_checked()?;
    let managed = durable
        .pools
        .iter()
        .find(|p| p.name == pool)
        .ok_or_else(|| Refusal("pool-not-found", pool.into()))?;
    let array = managed
        .array
        .as_ref()
        .filter(|a| encrypted(a))
        .ok_or_else(|| Refusal("request-invalid", format!("{pool} is not encrypted")))?;
    // The place of a disk whose files aren't all back stays empty, and the
    // merged view closed.
    let rebuilding = durable.rebuilding_array(pool);
    let closed = rebuilding_data(&durable, managed);
    let usable = |d: &&ArrayDisk| !rebuilding.iter().any(|(_, r)| r.old == d.id);
    let open_now = |d: &ArrayDisk| Path::new(&format!("/dev/mapper/{}", d.mapper)).exists();
    let mut opened: Vec<String> = Vec::new();
    for disk in array
        .disks
        .iter()
        .filter(|d| d.key == "passphrase")
        .filter(usable)
    {
        if open_now(disk) || !Path::new(&disk.by_id).exists() {
            continue;
        }
        let partition = format!("{}-part1", disk.by_id);
        if let Err(e) = super::unraid::open(&partition, &disk.mapper, passphrase.as_bytes(), false)
        {
            for name in &opened {
                let _ = super::unraid::close(name);
            }
            return Err(e);
        }
        opened.push(disk.mapper.clone());
    }
    let parity = used_parity(array)
        .filter(|d| d.key == "passphrase")
        .filter(usable);
    if let Some(disk) = parity.filter(|d| !open_now(d) && Path::new(&d.by_id).exists()) {
        let partition = format!("{}-part1", disk.by_id);
        if let Err(e) = super::unraid::open(&partition, &disk.mapper, passphrase.as_bytes(), false)
        {
            if !array.disks.iter().any(open_now) {
                return Err(e);
            }
            tracing::warn!(pool, %e, "the parity disk did not open");
        }
    }
    let start = |disk: &ArrayDisk| -> Result<(), Refusal> {
        if open_now(disk) && !mounted(&disk.mount) {
            run(
                "mount-failed",
                "systemctl",
                &["start", &unit_name(&disk.mount)?],
            )?;
        }
        Ok(())
    };
    for disk in array
        .disks
        .iter()
        .filter(|d| d.key == "passphrase")
        .filter(usable)
    {
        start(disk)?;
    }
    if let Some(Err(e)) = parity.map(start) {
        tracing::warn!(pool, %e, "the parity disk was not mounted");
    }
    let keyed: Vec<&ArrayDisk> = array
        .disks
        .iter()
        .chain(used_parity(array))
        .filter(|d| d.key == "keyfile")
        .filter(usable)
        .collect();
    for disk in keyed {
        if !open_now(disk) && Path::new(&disk.by_id).exists() {
            let key = read_key(array, &disk.mapper)
                .ok_or_else(|| Refusal("locked", format!("no key found for {}", disk.mount)))?;
            super::unraid::open(&format!("{}-part1", disk.by_id), &disk.mapper, &key, false)?;
        }
        start(disk)?;
    }
    if !closed && array.disks.iter().all(|d| mounted(&d.mount)) {
        let merged = unit_name(&format!("{POOL_ROOT}/{pool}"))?;
        run("mount-failed", "systemctl", &["start", &merged])?;
        let_shares_in(state, pool)?;
    }
    Ok(json!({ "pool": pool, "health": health(managed) }))
}

/// `import-adopt`: `{candidate: "unraid", name, access: [{user, level}],
/// without: [disk name]}`. `without` names disks that are gone for good.
/// Takes an Unraid array over read-write as a pool; parity stays untouched.
pub struct ImportAdopt {
    pub state: StateFiles,
}

impl Provider for ImportAdopt {
    fn name(&self) -> &'static str {
        "import-adopt"
    }

    fn plan(&self, params: &Value) -> Result<Value, Refusal> {
        let id = param_str(params, "candidate")?;
        let name = param_str(params, "name")?;
        if !valid_name(name) {
            return Err(Refusal(
                "request-invalid",
                "pool names are lowercase letters, digits, - and _".into(),
            ));
        }
        let access: Vec<ShareAccess> =
            serde_json::from_value(params["access"].clone()).unwrap_or_default();
        if access.iter().any(|a| !shares::valid_user(&a.user)) {
            return Err(Refusal("request-invalid", "access names accounts".into()));
        }
        if !Path::new("/usr/bin/mergerfs").exists() {
            return Err(Refusal("unavailable", "mergerfs is not installed".into()));
        }
        let durable = self.state.durable_checked()?;
        super::pools::check_name_free(&durable, name)?;
        let runtime = self.state.runtime();
        if runtime.imports.iter().any(|i| i.id == id) {
            return Err(Refusal(
                "already-imported",
                "release the read-only import first".into(),
            ));
        }
        let inventory = inventory::gather(&durable)?;
        let found = candidates(&inventory, &runtime, &Default::default());
        let candidate = found
            .iter()
            .find(|c| c.id == id && c.kind == ImportKind::UnraidArray)
            .ok_or_else(|| Refusal("not-found", format!("no Unraid array named {id}")))?;
        let without: Vec<String> =
            serde_json::from_value(params["without"].clone()).unwrap_or_default();
        let needed = still_needed(&candidate.missing, &without);
        if !needed.is_empty() {
            let list: Vec<String> = needed
                .iter()
                .map(|m| match m.reason.as_str() {
                    "missing" => format!("{} is not connected", m.name),
                    "zfs" => format!("{} holds ZFS, which an array can't use", m.name),
                    "reiserfs" => {
                        format!("{} holds ReiserFS, which this server can't read", m.name)
                    }
                    _ if m.detail.is_empty() => format!("{} is not recognised", m.name),
                    _ => format!("{} is not recognised ({})", m.name, m.detail),
                })
                .collect();
            return Err(Refusal(
                "array-incomplete",
                format!(
                    "the array's configuration names disks that can't be used: {}",
                    list.join("; ")
                ),
            ));
        }
        if candidate.encrypted && candidate.unlocked != "read-only" {
            return Err(Refusal(
                "locked",
                "unlock the encrypted disks for adoption with the Unraid passphrase first".into(),
            ));
        }
        let disks: Vec<ImportDisk> = inventory
            .iter()
            .filter(|d| candidate.disks.contains(&d.disk.id))
            .map(super::import::import_disk)
            .collect();
        if let Some(d) = disks
            .iter()
            .find(|d| !["xfs", "btrfs"].contains(&d.filesystem.as_str()))
        {
            return Err(Refusal(
                "not-importable",
                format!(
                    "{} has a file system this server can't adopt: {}",
                    d.model, d.filesystem
                ),
            ));
        }
        let parity: Vec<ImportDisk> = inventory
            .iter()
            .filter(|d| candidate.untouched_disks.contains(&d.disk.id))
            .map(super::import::import_disk)
            .collect();
        let shares: Vec<String> = candidate
            .notes
            .iter()
            .find(|n| n.id == "flash-shares")
            .map(|n| n.value.split(", ").map(str::to_owned).collect())
            .unwrap_or_default();
        Ok(json!({
            "candidate": id,
            "prepId": params["prepId"],
            "prepActor": params["prepActor"],
            "prepSession": params["prepSession"],
            "name": name,
            "path": format!("{POOL_ROOT}/{name}"),
            "disks": disks,
            "untouchedDisks": parity,
            "flashShares": shares,
            "access": access,
            "without": without,
            "stepIds": ["array-mount", "array-merge", "array-shares", "parity-untouched"],
            "adopts": true,
        }))
    }

    fn run(&self, plan: Value, progress: ProgressFn) -> RunFuture {
        let state = self.state.clone();
        Box::pin(async move {
            tokio::task::spawn_blocking(move || adopt(&state, &plan, &progress))
                .await
                .map_err(|e| Refusal("internal", e.to_string()))?
        })
    }
}

/// The missing data disks that the user hasn't said to go on without.
fn still_needed<'a>(missing: &'a [MissingDisk], without: &[String]) -> Vec<&'a MissingDisk> {
    missing
        .iter()
        .filter(|m| !m.parity && !without.contains(&m.name))
        .collect()
}

fn adopt(state: &StateFiles, plan: &Value, progress: &ProgressFn) -> Result<Value, Refusal> {
    let name = param_str(plan, "name")?.to_owned();
    if !valid_name(&name) {
        return Err(Refusal("plan-invalid", name));
    }
    let disks: Vec<ImportDisk> = serde_json::from_value(plan["disks"].clone())
        .map_err(|e| Refusal("plan-invalid", e.to_string()))?;
    let parity: Vec<ImportDisk> =
        serde_json::from_value(plan["untouchedDisks"].clone()).unwrap_or_default();
    let access: Vec<ShareAccess> =
        serde_json::from_value(plan["access"].clone()).unwrap_or_default();
    if disks.is_empty() || access.iter().any(|a| !shares::valid_user(&a.user)) {
        return Err(Refusal("plan-invalid", "disks or access".into()));
    }
    progress("checking-disks");
    let durable = state.durable_checked()?;
    if durable.pools.iter().any(|p| p.name == name) {
        return Err(Refusal("name-taken", name));
    }
    let inventory = inventory::gather(&durable)?;
    super::unraid::check_adoption(&durable, &inventory, &disks, &parity)?;
    super::unraid::promote(&inventory, &disks, plan)?;
    progress("mounting");
    for module in ["xfs", "btrfs", "fuse"] {
        let _ = try_run("modprobe", &[module]);
    }
    let at_boot = !disks.iter().any(|d| d.encrypted);
    let mut members = Vec::new();
    let mut units = Vec::new();
    for (n, disk) in disks.iter().enumerate() {
        let mount = format!("{ARRAY_ROOT}/{name}/disk{}", n + 1);
        std::fs::create_dir_all(&mount).map_err(|e| Refusal("command-failed", e.to_string()))?;
        let member = ArrayDisk {
            id: disk.id.clone(),
            by_id: disk.by_id.clone(),
            filesystem: disk.filesystem.clone(),
            size_bytes: disk.size_bytes,
            mount: mount.clone(),
            encrypted: disk.encrypted,
            key: if disk.encrypted {
                "passphrase".into()
            } else {
                String::new()
            },
            mapper: if disk.encrypted {
                super::unraid::mapper_name(&disk.serial)
            } else {
                String::new()
            },
        };
        let unit = unit_name(&mount)?;
        write_file(
            &format!("{UNITS}/{unit}"),
            &disk_unit(&device(&member), &mount, &disk.filesystem, at_boot),
        )?;
        units.push(unit);
        members.push(member);
    }
    let merged = format!("{POOL_ROOT}/{name}");
    std::fs::create_dir_all(&merged).map_err(|e| Refusal("command-failed", e.to_string()))?;
    let merged_unit_name = unit_name(&merged)?;
    let mounts: Vec<String> = members.iter().map(|d| d.mount.clone()).collect();
    write_file(
        &format!("{UNITS}/{merged_unit_name}"),
        &merged_unit(&name, &mounts, &units, min_free(&members), at_boot),
    )?;
    run("command-failed", "systemctl", &["daemon-reload"])?;
    let mut all = units.clone();
    all.push(merged_unit_name.clone());
    // Do not boot from an array until the ownership record is durable.
    let verb: &[&str] = &["start"];
    let started = run(
        "mount-failed",
        "systemctl",
        &[
            verb,
            &all.iter().map(String::as_str).collect::<Vec<_>>()[..],
        ]
        .concat(),
    );
    if let Err(e) = started {
        // Undo: nothing stays mounted or enabled.
        let _ = try_run(
            "systemctl",
            &[
                &["disable", "--now"][..],
                &all.iter().rev().map(String::as_str).collect::<Vec<_>>()[..],
            ]
            .concat(),
        );
        for unit in &all {
            let _ = std::fs::remove_file(format!("{UNITS}/{unit}"));
        }
        let _ = try_run("systemctl", &["daemon-reload"]);
        return Err(e);
    }
    progress("sharing");
    let held = super::smart_pools::names::hold()?;
    let mut taken = super::smart_pools::names::taken(state)?;
    taken.extend(durable.shares.iter().map(|s| s.name.clone()));
    let mut new_shares = Vec::new();
    let root = crate::safe_fs::open_dir(Path::new(&merged))
        .map_err(|e| Refusal("command-failed", e.to_string()))?;
    for dataset in folders(&name) {
        let folder = dataset.split_once('/').map_or(dataset.as_str(), |(_, f)| f);
        let Some(share) = super::import::share_name(folder, &taken) else {
            continue;
        };
        taken.push(share.clone());
        let path = format!("{POOL_ROOT}/{dataset}");
        shares::prepare_adopted(&root, folder)?;
        new_shares.push(ShareConfig {
            name: share,
            path,
            source: dataset.clone(),
            read_only: false,
            access: access.clone(),
            groups: vec![],
            nfs: None,
            time_machine: None,
            previous_versions: None,
            recycle_days: 0,
            guest: None,
        });
    }
    // The pool is only recorded once its folders' new permissions are on the
    // disks. After a power cut, its shares would refuse everyone.
    for disk in &members {
        run("command-failed", "sync", &["-f", &disk.mount])?;
    }
    let names: Vec<String> = new_shares.iter().map(|s| s.name.clone()).collect();
    let parity_disk = parity.first().map(unused_parity);
    state.update_durable(|s| {
        // From an earlier array of this name.
        s.replacements.retain(|_, r| r.pool != name);
        s.not_restored.remove(&name);
        s.gone_files.remove(&name);
        s.pools.push(ManagedPool {
            name: name.clone(),
            kind: PoolKind::Array,
            layout: PoolLayout::Independent,
            disks: members.iter().map(|d| d.id.clone()).collect(),
            uuid: String::new(),
            datasets: Vec::new(),
            array: Some(ArrayConfig {
                source: "unraid".into(),
                disks: members.clone(),
                parity_mode: "none".into(),
                parity_disk: parity_disk.clone(),
            }),
            encrypted: false,
            tpm_auto_unlock: false,
            pool_guid: String::new(),
            luks_members: Vec::new(),
        });
        s.shares.extend(new_shares.clone());
        s.shares.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(())
    })?;
    drop(held);
    if at_boot {
        let names = all.iter().map(String::as_str).collect::<Vec<_>>();
        run(
            "mount-failed",
            "systemctl",
            &[&["enable"][..], &names].concat(),
        )?;
    }
    shares::apply(state)?;
    Ok(json!({ "pool": name, "shares": names, "parity": "none" }))
}

/// A parity disk that SnapRAID doesn't use yet.
fn unused_parity(disk: &ImportDisk) -> ArrayDisk {
    ArrayDisk {
        id: disk.id.clone(),
        by_id: disk.by_id.clone(),
        filesystem: String::new(),
        size_bytes: disk.size_bytes,
        mount: String::new(),
        encrypted: false,
        key: String::new(),
        mapper: String::new(),
    }
}

/// The disk to use for parity: the array's own, or an empty one.
fn parity_choice<'a>(
    array: &ArrayConfig,
    inventory: &'a [StorageDisk],
    chosen: Option<&str>,
) -> Result<&'a StorageDisk, Refusal> {
    let own = array.parity_disk.as_ref();
    let id = chosen
        .or(own.map(|d| d.id.as_str()))
        .ok_or_else(|| Refusal("request-invalid", "choose a disk for the parity".into()))?;
    let disk = inventory
        .iter()
        .find(|d| d.disk.id == id)
        .ok_or_else(|| Refusal("disk-not-found", "the parity disk is not connected".into()))?;
    let is_own = own.is_some_and(|d| d.id == id && d.by_id == disk.by_id);
    if !is_own && disk.role != DiskRole::Empty {
        return Err(Refusal(
            "disk-not-empty",
            format!("{} {} is not empty", disk.disk.model, disk.disk.serial),
        ));
    }
    if disk.by_id.is_empty() {
        return Err(Refusal("disk-no-identity", disk.disk.model.clone()));
    }
    if disk.identity_shared {
        return Err(super::erase::shared_identity(disk));
    }
    if disk.disk.size_bytes < largest(&array.disks) {
        return Err(Refusal(
            "request-invalid",
            "the parity disk is smaller than the largest data disk".into(),
        ));
    }
    Ok(disk)
}

/// The parity takes whole blocks for every file: on average, half a block
/// more than its size.
fn parity_bytes(used: u64, files: u64, block_kib: u64) -> u64 {
    used + files * block_kib * 512
}

fn room_for_parity(array: &ArrayConfig, size: u64, block_kib: u64) -> Result<(), Refusal> {
    for disk in &array.disks {
        let fs = rustix::fs::statvfs(disk.mount.as_str())
            .map_err(|e| Refusal("command-failed", format!("{}: {e}", disk.mount)))?;
        let used = (fs.f_blocks - fs.f_bfree) * fs.f_frsize;
        let needed = parity_bytes(used, fs.f_files.saturating_sub(fs.f_ffree), block_kib);
        if needed > size - size / 100 {
            return Err(Refusal(
                "request-invalid",
                format!(
                    "this disk is too small for the parity: {} holds many small files, which need about {} GB of parity. Use a larger disk",
                    disk.id.strip_prefix("serial-").unwrap_or(&disk.id),
                    needed / 1_000_000_000
                ),
            ));
        }
    }
    Ok(())
}

/// `array-parity`: `{pool, mode: "snapraid", disk}`. Erases the array's old
/// parity disk or an empty one, and keeps SnapRAID parity on it.
pub struct ArrayParitySet {
    pub state: StateFiles,
}

impl Provider for ArrayParitySet {
    fn name(&self) -> &'static str {
        "array-parity"
    }

    fn plan(&self, params: &Value) -> Result<Value, Refusal> {
        let pool = param_str(params, "pool")?;
        let mode = param_str(params, "mode")?;
        if mode != "snapraid" {
            return Err(Refusal("request-invalid", "mode is snapraid".into()));
        }
        if !Path::new("/usr/bin/snapraid").exists() {
            return Err(Refusal("unavailable", "SnapRAID is not installed".into()));
        }
        let durable = self.state.durable_checked()?;
        let managed = durable
            .pools
            .iter()
            .find(|p| p.name == pool)
            .ok_or_else(|| Refusal("pool-not-found", pool.into()))?;
        let array = managed
            .array
            .as_ref()
            .ok_or_else(|| Refusal("request-invalid", format!("{pool} is not an array")))?;
        if array.parity_mode != "none" {
            return Err(Refusal(
                "already-set-up",
                format!("{pool} already has parity"),
            ));
        }
        ready_for_parity(managed)?;
        if durable.pools.iter().any(|p| {
            p.array
                .as_ref()
                .is_some_and(|a| a.parity_mode == "snapraid")
        }) {
            return Err(Refusal(
                "request-invalid",
                "another array already has SnapRAID parity".into(),
            ));
        }
        if encrypted(array) && params["prepId"].as_str().is_none_or(str::is_empty) {
            return Err(passphrase_needed());
        }
        let inventory = inventory::gather(&durable)?;
        let chosen = params["disk"].as_str().filter(|d| !d.is_empty());
        let present = parity_choice(array, &inventory, chosen)?;
        super::burnin::guard([(present.disk.id.as_str(), present.by_id.as_str())])?;
        durable.refuse_vm_disk(present)?;
        let warning = if array
            .parity_disk
            .as_ref()
            .is_some_and(|d| d.id == present.disk.id)
        {
            None
        } else {
            crate::vms::refuse_vm_erase(&self.state, &present.disk.id)?;
            durable.vm_warning()?
        };
        room_for_parity(
            array,
            present.disk.size_bytes,
            array_block_size(&array.disks)?,
        )?;
        Ok(json!({
            "pool": pool,
            "mode": mode,
            "disks": [super::import::import_disk(present)],
            "contents": super::erase::review(&[super::pools::PlannedDisk::of(present)])?,
            "stepIds": ["parity-erase", "parity-format", "parity-config", "parity-sync"],
            "vmPoolWarning":warning,
            "erases": "parity",
            "oldParity": array.parity_disk.as_ref().is_some_and(|d| d.id == present.disk.id),
            "encrypted": encrypted(array),
            "prepId": params["prepId"],
            "prepActor": params["prepActor"],
            "prepSession": params["prepSession"],
        }))
    }

    fn run(&self, plan: Value, progress: ProgressFn) -> RunFuture {
        let state = self.state.clone();
        Box::pin(async move {
            tokio::task::spawn_blocking(move || set_parity(&state, &plan, &progress))
                .await
                .map_err(|e| Refusal("internal", e.to_string()))?
        })
    }
}

/// Setting up parity erases the old parity disk, which may be the only way to
/// get a missing disk's files back.
fn ready_for_parity(pool: &ManagedPool) -> Result<(), Refusal> {
    whole(pool).then_some(()).ok_or_else(|| {
        Refusal(
            "missing-member",
            format!(
                "not all disks of {} are open. Connect or unlock them first. Keep the old parity disk as it is: it may be needed to get a missing disk's files back",
                pool.name
            ),
        )
    })?;
    if let Some(array) = &pool.array {
        for disk in &array.disks {
            // A name alone never proves that an earlier sync belonged to us.
            let entries = std::fs::read_dir(&disk.mount)
                .map_err(|e| Refusal("command-failed", e.to_string()))?;
            for entry in entries {
                let name = entry
                    .map_err(|e| Refusal("command-failed", e.to_string()))?
                    .file_name();
                if name.as_encoded_bytes().starts_with(b".snapraid.content") {
                    return Err(Refusal(
                        "disk-in-use",
                        format!(
                            "{} on disk {} is in the way of parity. Keep a copy and move it before trying again.",
                            name.to_string_lossy(),
                            disk.id
                        ),
                    ));
                }
            }
        }
    }
    Ok(())
}

/// Check the live mount, including what is below a LUKS mapping.
pub(super) fn verify_mount(d: &ArrayDisk) -> Result<(), Refusal> {
    let partition = super::erase::verify_partition(&format!("{}-part1", d.by_id), &d.by_id, 1)?;
    let source = device(d);
    if d.encrypted {
        super::erase::verify_mapper(&source, &partition)?;
    }
    if try_run(
        "findmnt",
        &["-rn", "-o", "SOURCE", "--mountpoint", &d.mount],
    )
    .and_then(|s| std::fs::canonicalize(s.trim()).ok())
    .is_some_and(|s| std::fs::canonicalize(&source).is_ok_and(|expected| s == expected))
    {
        return Ok(());
    }
    Err(Refusal(
        "disk-changed",
        format!("{} is not mounted from disk {}.", d.mount, d.id),
    ))
}

// A service crash leaves the kernel mount alive. Only stop the exact
// generated unit for the disk reserved by that interrupted operation.
fn clear_preview_mount(a: &ArrayConfig, mount: &str) -> Result<(), Refusal> {
    let busy = || {
        Refusal(
            "disk-in-use",
            format!("Another disk is mounted at {mount}. Unmount it before setting up parity."),
        )
    };
    let present = || {
        std::fs::read_to_string("/proc/self/mountinfo")
            .map(|s| {
                s.lines()
                    .any(|l| l.split_whitespace().nth(4) == Some(mount))
            })
            .map_err(|_| busy())
    };
    if !present()? {
        return Ok(());
    }
    let mut d = a
        .parity_disk
        .clone()
        .filter(|d| d.mount.is_empty())
        .ok_or_else(busy)?;
    d.mount = mount.into();
    d.encrypted = encrypted(a);
    d.mapper = new_mapper(&d.id);
    let unit = unit_name(mount)?;
    let text = std::fs::read_to_string(format!("{UNITS}/{unit}")).map_err(|_| busy())?;
    if text != disk_unit(&device(&d), mount, "xfs", !d.encrypted) {
        return Err(busy());
    }
    verify_mount(&d)?;
    run("command-failed", "systemctl", &["stop", &unit])?;
    if present()? {
        return Err(busy());
    }
    if d.encrypted {
        super::unraid::close(&d.mapper)?;
    }
    Ok(())
}

fn set_parity(state: &StateFiles, plan: &Value, progress: &ProgressFn) -> Result<Value, Refusal> {
    let pool = param_str(plan, "pool")?.to_owned();
    let durable = state.durable_checked()?;
    let managed = durable
        .pools
        .iter()
        .find(|p| p.name == pool)
        .ok_or_else(|| Refusal("pool-not-found", pool.clone()))?;
    let array = managed
        .array
        .clone()
        .ok_or_else(|| Refusal("plan-invalid", pool.clone()))?;
    if array.parity_mode != "none" {
        return Err(Refusal("plan-stale", "parity is already set up".into()));
    }
    ready_for_parity(managed)?;
    let planned: [ImportDisk; 1] = serde_json::from_value(plan["disks"].clone())
        .map_err(|e| Refusal("plan-invalid", e.to_string()))?;
    let inventory = inventory::gather(&durable)?;
    check_import_identities(&planned, &inventory)?;
    let present = parity_choice(&array, &inventory, Some(&planned[0].id))?;
    super::burnin::guard([(planned[0].id.as_str(), planned[0].by_id.as_str())])?;
    durable.refuse_vm_disk(present)?;
    if array
        .parity_disk
        .as_ref()
        .is_none_or(|d| d.id != present.disk.id)
    {
        durable.check_vm_warning(&plan["vmPoolWarning"])?;
        crate::vms::refuse_vm_erase(state, &present.disk.id)?;
    }
    let passphrase = held_passphrase(&array, plan)?;
    let block_size = array_block_size(&array.disks)?;
    let mount = format!("{ARRAY_ROOT}/{pool}/parity");
    clear_preview_mount(&array, &mount)?;
    progress("erasing");
    std::fs::create_dir_all(&mount).map_err(|e| Refusal("command-failed", e.to_string()))?;
    let target: super::pools::PlannedDisk = (&planned[0]).into();
    let reviewed = super::erase::reviewed(plan, &target)?;
    inventory::refuse_smart([target.id.as_str()])?;
    // Stopped halfway, it is still the array's disk and can be set up again.
    state.update_durable(|s| {
        if let Some(a) = s
            .pools
            .iter_mut()
            .find(|p| p.name == pool)
            .and_then(|p| p.array.as_mut())
        {
            a.parity_disk = Some(unused_parity(&planned[0]));
        }
        Ok(())
    })?;
    let disk = prepare_disk(
        &array,
        &target,
        &reviewed,
        &mount,
        PARITY_LABEL,
        &partition_uuid()?,
        passphrase.as_deref(),
    )?;
    drop(passphrase);
    progress("formatting");
    let unit = unit_name(&mount)?;
    let at_boot = !encrypted(&array);
    write_file(
        &format!("{UNITS}/{unit}"),
        &disk_unit(&device(&disk), &mount, "xfs", at_boot),
    )?;
    run("command-failed", "systemctl", &["daemon-reload"])?;
    run("mount-failed", "systemctl", &["start", &unit])?;
    progress("configuring");
    std::fs::create_dir_all(SNAPRAID_STATE)
        .map_err(|e| Refusal("command-failed", e.to_string()))?;
    // Only the private state directory belongs to this server.
    for end in ["", ".tmp", ".lock"] {
        let path = format!("{SNAPRAID_STATE}/snapraid.content{end}");
        if let Err(e) = std::fs::remove_file(&path)
            && e.kind() != std::io::ErrorKind::NotFound
        {
            return Err(Refusal("command-failed", format!("{path}: {e}")));
        }
    }
    write_file(
        SNAPRAID_CONF,
        &snapraid_conf(&pool, &mount, &array.disks, block_size),
    )?;
    verify_mount(&disk)?;
    state.update_durable(|s| {
        if let Some(p) = s.pools.iter_mut().find(|p| p.name == pool)
            && let Some(a) = p.array.as_mut()
        {
            a.parity_mode = "snapraid".into();
            a.parity_disk = Some(disk.clone());
            p.layout = PoolLayout::Snapraid;
            if !p.disks.contains(&disk.id) {
                p.disks.push(disk.id.clone());
            }
        } else {
            return Err(Refusal("plan-stale", "The array changed.".into()));
        }
        Ok(())
    })?;
    if at_boot {
        run("mount-failed", "systemctl", &["enable", &unit])?;
    }
    progress("syncing");
    super::health::sync(state, &pool)?;
    Ok(json!({ "pool": pool, "parity": "snapraid" }))
}

/// Disk ids of the arrays this server manages, data and parity, for the
/// disk inventory.
pub fn member_disks(pools: &[ManagedPool]) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for pool in pools {
        if let Some(array) = &pool.array {
            for disk in array.disks.iter().chain(array.parity_disk.iter()) {
                out.insert(disk.id.clone(), pool.name.clone());
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn disk(n: usize, size: u64) -> ArrayDisk {
        ArrayDisk {
            id: format!("serial-D{n}"),
            by_id: format!("/dev/disk/by-id/ata-D{n}"),
            filesystem: "xfs".into(),
            size_bytes: size,
            mount: format!("{ARRAY_ROOT}/tower/disk{n}"),
            encrypted: false,
            key: String::new(),
            mapper: String::new(),
        }
    }

    #[test]
    fn only_the_named_missing_disks_are_left_out() {
        let disk = |name: &str, parity| MissingDisk {
            name: name.into(),
            reason: "missing".into(),
            detail: String::new(),
            parity,
        };
        let missing = [disk("OLD_1", false), disk("OLD_2", false), disk("P", true)];
        assert_eq!(still_needed(&missing, &[]).len(), 2);
        let left = still_needed(&missing, &["OLD_1".into()]);
        assert_eq!(left[0].name, "OLD_2");
        assert_eq!(left.len(), 1);
    }

    #[test]
    fn the_old_parity_disk_is_kept_while_a_data_disk_is_missing() {
        let pool = json!({
            "name": "tower", "kind": "array", "layout": "single", "disks": ["serial-D1"],
            "array": {
                "source": "unraid", "disks": [disk(1, 1)], "parityMode": "none",
                "parityDisk": disk(2, 1),
            },
        });
        let pool = serde_json::from_value(pool).unwrap();
        assert_eq!(ready_for_parity(&pool).unwrap_err().0, "missing-member");
    }

    #[test]
    fn an_array_opens_from_the_disks_that_are_left_only_when_they_all_work() {
        let mut array = ArrayConfig {
            disks: vec![disk(1, 1), disk(2, 1), disk(3, 1)],
            source: "unraid".into(),
            parity_mode: "none".into(),
            parity_disk: None,
        };
        let not = |n: usize| move |d: &ArrayDisk| d.id != format!("serial-D{n}");
        let left = |a: &ArrayConfig, works: usize| {
            left_open(a, not(2), not(works)).map(|l| l.iter().map(|d| d.id.clone()).collect())
        };
        let others = vec!["serial-D1".to_owned(), "serial-D3".to_owned()];
        assert_eq!(left(&array, 2), Some(others));
        assert_eq!(left(&array, 3), None);
        assert!(left_open(&array, |_| true, not(2)).is_none());
        array.parity_mode = "snapraid".into();
        assert!(left(&array, 2).is_some());
    }

    #[test]
    fn a_large_array_gets_larger_blocks_or_no_parity() {
        let (tb, gib) = (1_000_000_000_000, 1 << 30);
        assert_eq!(block_size(16 * tb, 4 * gib), Some(256));
        assert_eq!(block_size(80 * tb, 4 * gib), Some(2048));
        assert_eq!(block_size(80 * tb, 32 * gib), Some(256));
        assert_eq!(block_size(400 * tb, 4 * gib), None);
    }

    #[test]
    fn many_small_files_need_more_parity_than_their_size() {
        let tb = 1_000_000_000_000;
        assert_eq!(parity_bytes(15 * tb, 0, 256), 15 * tb);
        assert!(parity_bytes(15 * tb, 30_000_000, 256) > 18 * tb);
    }

    #[test]
    fn the_parity_disk_counts_as_a_member_before_it_is_used() {
        let pools = vec![ManagedPool {
            name: "tower".into(),
            kind: PoolKind::Array,
            layout: PoolLayout::Independent,
            disks: vec!["serial-D1".into()],
            uuid: String::new(),
            datasets: vec![],
            array: Some(ArrayConfig {
                source: "unraid".into(),
                disks: vec![disk(1, 10)],
                parity_mode: "none".into(),
                parity_disk: Some(ArrayDisk {
                    mount: String::new(),
                    filesystem: String::new(),
                    ..disk(9, 20)
                }),
            }),
            encrypted: false,
            tpm_auto_unlock: false,
            pool_guid: String::new(),
            luks_members: Vec::new(),
        }];
        let members = member_disks(&pools);
        assert_eq!(members.get("serial-D1").map(String::as_str), Some("tower"));
        assert_eq!(members.get("serial-D9").map(String::as_str), Some("tower"));
        let array = pools[0].array.as_ref().unwrap();
        assert_eq!(largest(&array.disks), 10);
        let inventory = [serde_json::from_value(json!({
            "disk": {"name": "none", "id": "serial-D9", "serial": "D9", "model": "",
                "sizeBytes": 20, "rotational": true, "transport": "", "health": "unknown",
                "healthNotes": [], "temperatureCelsius": 0, "asleep": false, "slot": null},
            "role": {"kind": "pool", "pool": "tower"},
            "byId": "/dev/disk/by-id/ata-D9"
        }))
        .unwrap()];
        let mut state = Durable {
            pending_vm_pools: Some(["offline".into()].into()),
            ..Default::default()
        };
        for chosen in [None, Some("serial-D9")] {
            let member = parity_choice(array, &inventory, chosen).unwrap();
            state.refuse_vm_disk(member).unwrap();
            state.vm_disks.push(super::super::state::VmDisks {
                disks: ["serial-D9".into()].into(),
                ..Default::default()
            });
            assert!(state.refuse_vm_disk(member).is_err());
            state.vm_disks.clear();
        }
    }
}
