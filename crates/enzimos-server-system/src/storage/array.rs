//! Adopted arrays: an Unraid array taken over read-write. Its data disks keep
//! their own XFS or btrfs file systems, mounted under `/srv/arrays/NAME`, and
//! mergerfs merges them into the pool at `/srv/pools/NAME`. Their top-level
//! folders, Unraid's shares, become ordinary shares.
//!
//! Parity is a separate, explicit choice. Adoption never opens the old parity
//! disk, so until a parity mode is chosen the array is unprotected and the
//! old parity disk stays exactly as it was. Choosing SnapRAID erases that disk
//! and keeps SnapRAID parity on it.
//!
//! The mounts are systemd units, so the array comes back at every start
//! without this service. An array with encrypted disks stays locked after a
//! start until the user unlocks it with the Unraid passphrase, which is
//! never stored: its units are started by the unlock, not at boot. Disks this
//! server encrypts itself (SnapRAID's parity disk, replacement disks) get a
//! random key that is kept on every passphrase disk, so it is only readable
//! while the array is unlocked.

use std::collections::BTreeMap;
use std::os::unix::process::ExitStatusExt;
use std::path::Path;
use std::process::{Command, Stdio};

use enzimos_server_protocol::{ArrayParity, ImportKind, PoolKind, PoolLayout, ShareAccess};
use serde_json::{Value, json};

use super::import::{ImportDisk, candidates, check_import_identities};
use super::state::{ArrayConfig, ArrayDisk, ManagedPool, ShareConfig, StateFiles};
use super::{POOL_ROOT, inventory, param_str, run, shares, try_run, valid_name};
use crate::operation::Refusal;
use crate::provider::{ProgressFn, Provider, RunFuture};

pub const ARRAY_ROOT: &str = "/srv/arrays";
const UNITS: &str = "/etc/systemd/system";
const SNAPRAID_CONF: &str = "/etc/snapraid.conf";
const NO_MEMORY: &str = "This server ran out of memory while working on the parity. Try again when less is running, or add memory.";
/// What SnapRAID keeps in memory for each block of data, in bytes.
const BLOCK_MEMORY: u64 = 20;
pub(super) const SNAPRAID_STATE: &str = "/var/lib/enzimos-server-system/snapraid";
/// Where keys for disks this server encrypted are kept on each passphrase
/// disk.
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
        .filter(|e| e.path().is_dir())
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
            let key = format!("{}/unlock", pool.name);
            if !super::health::pool_busy(&pool.name) && super::health::claim(&key) {
                close_unfinished(&durable, &pool);
                super::health::release(&key);
            }
            continue;
        }
        if let Err(e) = restore_units(state, &pool) {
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
            let key = format!("{}/unlock", pool.name);
            if super::health::pool_busy(&pool.name) || !super::health::claim(&key) {
                continue;
            }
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
        let key = format!("{}/unlock", pool.name);
        if super::health::pool_busy(&pool.name) || !super::health::claim(&key) {
            continue;
        }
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

/// Writes the units of a recorded array again when a power cut right after the
/// takeover lost them, and opens it if it needs no passphrase.
fn restore_units(state: &StateFiles, pool: &ManagedPool) -> Result<(), Refusal> {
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
    if units.iter().all(|unit| there(unit)) {
        return Ok(());
    }
    let key = format!("{}/unlock", pool.name);
    if super::health::pool_busy(&pool.name) || !super::health::claim(&key) {
        return Ok(());
    }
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
    let parity = (array.parity_mode == "snapraid").then_some(&array.parity_disk);
    array.disks.iter().chain(parity.into_iter().flatten())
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

fn encrypted(array: &ArrayConfig) -> bool {
    array.disks.iter().any(|d| d.encrypted)
}

/// The array's parity as the dashboard shows it.
pub fn parity_status(array: &ArrayConfig) -> ArrayParity {
    let last_sync = (array.parity_mode == "snapraid")
        .then(|| {
            std::fs::metadata(format!("{SNAPRAID_STATE}/snapraid.content"))
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_secs() as i64)
        })
        .flatten();
    ArrayParity {
        mode: array.parity_mode.clone(),
        disk: array.parity_disk.as_ref().map(|d| d.id.clone()),
        last_sync,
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
         content {SNAPRAID_STATE}/snapraid.content\n"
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
pub(super) fn rebuilding_data(durable: &super::state::Durable, pool: &ManagedPool) -> bool {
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
fn close_unfinished(durable: &super::state::Durable, pool: &ManagedPool) {
    let Some(array) = &pool.array else { return };
    for (new, attempt) in durable.rebuilding_array(&pool.name) {
        let Some(slot) = array.disks.iter().find(|d| d.id == attempt.old) else {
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
/// in an encrypted array LUKS with a new random key that is kept on every
/// unlocked passphrase disk. The mapping is left open. The caller has made
/// sure that no Smart Pool has the disk.
pub(super) fn prepare_disk(
    array: &ArrayConfig,
    disk: &super::pools::PlannedDisk,
    reviewed: &super::erase::Contents,
    mount: &str,
    label: &str,
    partition: &str,
) -> Result<ArrayDisk, Refusal> {
    check_key_home(array, &disk.id)?;
    let prepared = super::erase::erase_held(disk, reviewed)?;
    let mut changes = super::erase::Changes::default();
    changes.done(format!("{} {} was erased", disk.model, disk.serial));
    super::erase::handoff(&[prepared], || {
        format_disk(array, disk, mount, label, partition)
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
    if encrypted(array) {
        disk.mapper = new_mapper(id);
        let mut key = vec![0u8; 64];
        std::fs::File::open("/dev/urandom")
            .and_then(|mut f| std::io::Read::read_exact(&mut f, &mut key))
            .map_err(|e| Refusal("command-failed", e.to_string()))?;
        store_key(array, &disk.mapper, &key)?;
        super::unraid::format(&partition, &key)?;
        if part()? != kname {
            return Err(Refusal(
                "disk-changed",
                format!("{partition} changed while it was encrypted"),
            ));
        }
        super::unraid::close(&disk.mapper)?;
        super::unraid::open(&partition, &disk.mapper, &key, false)?;
        disk.encrypted = true;
        disk.key = "keyfile".into();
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
    run(
        "command-failed",
        "mkfs.xfs",
        &["-f", "-q", "-L", label, &target],
    )?;
    check()?;
    Ok(disk)
}

/// An encrypted array keeps a new disk's key on its unlocked passphrase
/// disks. Refuses when none is left without `except`.
pub fn check_key_home(array: &ArrayConfig, except: &str) -> Result<(), Refusal> {
    let kept = |d: &&ArrayDisk| d.key == "passphrase" && d.id != except && mounted(&d.mount);
    if encrypted(array) && !array.disks.iter().any(|d| kept(&d)) {
        return Err(no_key_home());
    }
    Ok(())
}

fn no_key_home() -> Refusal {
    Refusal(
        "locked",
        "no unlocked passphrase disk to keep the new disk's key on".into(),
    )
}

/// Keeps a key on every mounted passphrase disk, readable only by root.
fn store_key(array: &ArrayConfig, mapper: &str, key: &[u8]) -> Result<(), Refusal> {
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
    let mut kept = 0;
    for disk in array
        .disks
        .iter()
        .filter(|d| d.key == "passphrase" && mounted(&d.mount))
    {
        let dir = format!("{}/{KEY_DIR}", disk.mount);
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&dir)
            .map_err(|e| Refusal("command-failed", format!("{dir}: {e}")))?;
        let path = format!("{dir}/{mapper}.key");
        let temporary = format!("{path}.tmp");
        let written = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o400)
            .open(&temporary)
            .and_then(|mut f| {
                std::io::Write::write_all(&mut f, key)?;
                f.sync_all()
            })
            .and_then(|()| std::fs::rename(&temporary, &path));
        written.map_err(|e| Refusal("command-failed", format!("{path}: {e}")))?;
        kept += 1;
    }
    if kept == 0 {
        return Err(no_key_home());
    }
    Ok(())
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
/// disks with the user's passphrase, then the disks keyed by this server
/// with the keys kept on them. A missing disk is skipped.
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
    let keyed: Vec<&ArrayDisk> = array
        .disks
        .iter()
        .chain(
            array
                .parity_disk
                .iter()
                .filter(|_| array.parity_mode == "snapraid"),
        )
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

/// `import-adopt`: `{candidate: "unraid", name, access: [{user, level}]}`.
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
        if candidate.missing.iter().any(|m| !m.parity) {
            let list: Vec<String> = candidate
                .missing
                .iter()
                .filter(|m| !m.parity)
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
        if candidate.encrypted && candidate.unlocked != "read-write" {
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
            "name": name,
            "path": format!("{POOL_ROOT}/{name}"),
            "disks": disks,
            "untouchedDisks": parity,
            "flashShares": shares,
            "access": access,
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
    check_import_identities(&disks, &inventory)?;
    check_import_identities(&parity, &inventory)?;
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
    let verb: &[&str] = if at_boot {
        &["enable", "--now"]
    } else {
        &["start"]
    };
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
    for dataset in folders(&name) {
        let folder = dataset.split_once('/').map_or(dataset.as_str(), |(_, f)| f);
        let Some(share) = super::import::share_name(folder, &taken) else {
            continue;
        };
        taken.push(share.clone());
        let path = format!("{POOL_ROOT}/{dataset}");
        run("command-failed", "chgrp", &[shares::GROUP, &path])?;
        run("command-failed", "chmod", &["2770", &path])?;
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
    let parity_disk = parity.first().map(|d| ArrayDisk {
        id: d.id.clone(),
        by_id: d.by_id.clone(),
        filesystem: String::new(),
        size_bytes: d.size_bytes,
        mount: String::new(),
        encrypted: false,
        key: String::new(),
        mapper: String::new(),
    });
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
    shares::apply(state)?;
    Ok(json!({ "pool": name, "shares": names, "parity": "none" }))
}

/// `array-parity`: `{pool, mode: "snapraid"}`. Erases the array's old parity
/// disk and keeps SnapRAID parity on it.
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
        let disk = array.parity_disk.clone().ok_or_else(|| {
            Refusal(
                "request-invalid",
                "this array has no parity disk to use".into(),
            )
        })?;
        if disk.size_bytes < largest(&array.disks) {
            return Err(Refusal(
                "request-invalid",
                "the parity disk is smaller than the largest data disk".into(),
            ));
        }
        array_block_size(&array.disks)?;
        let inventory = inventory::gather(&durable)?;
        let present = inventory
            .iter()
            .find(|d| d.disk.id == disk.id && d.by_id == disk.by_id)
            .ok_or_else(|| Refusal("disk-not-found", "the parity disk is not connected".into()))?;
        if present.identity_shared {
            return Err(super::erase::shared_identity(present));
        }
        Ok(json!({
            "pool": pool,
            "mode": mode,
            "disks": [super::import::import_disk(present)],
            "contents": super::erase::review(&[super::pools::PlannedDisk::of(present)])?,
            "stepIds": ["parity-erase", "parity-format", "parity-config", "parity-sync"],
            "erases": "parity",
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
    })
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
    let mut disk = array
        .parity_disk
        .clone()
        .ok_or_else(|| Refusal("plan-invalid", "no parity disk".into()))?;
    let planned: [super::import::ImportDisk; 1] = serde_json::from_value(plan["disks"].clone())
        .map_err(|e| Refusal("plan-invalid", e.to_string()))?;
    if planned[0].id != disk.id || planned[0].by_id != disk.by_id {
        return Err(Refusal("plan-stale", "the parity disk changed".into()));
    }
    let inventory = inventory::gather(&durable)?;
    if !inventory
        .iter()
        .any(|d| d.disk.id == disk.id && d.by_id == disk.by_id)
    {
        return Err(Refusal("disk-not-found", disk.id.clone()));
    }
    super::burnin::guard([(disk.id.as_str(), disk.by_id.as_str())])?;
    let block_size = array_block_size(&array.disks)?;
    progress("erasing");
    let mount = format!("{ARRAY_ROOT}/{pool}/parity");
    std::fs::create_dir_all(&mount).map_err(|e| Refusal("command-failed", e.to_string()))?;
    let target: super::pools::PlannedDisk = (&planned[0]).into();
    let reviewed = super::erase::reviewed(plan, &target)?;
    inventory::refuse_smart([target.id.as_str()])?;
    disk = prepare_disk(
        &array,
        &target,
        &reviewed,
        &mount,
        "snapraid",
        &partition_uuid()?,
    )?;
    progress("formatting");
    let unit = unit_name(&mount)?;
    let at_boot = !encrypted(&array);
    write_file(
        &format!("{UNITS}/{unit}"),
        &disk_unit(&device(&disk), &mount, "xfs", at_boot),
    )?;
    run("command-failed", "systemctl", &["daemon-reload"])?;
    let verb = if at_boot { "enable" } else { "start" };
    if at_boot {
        run("mount-failed", "systemctl", &[verb, "--now", &unit])?;
    } else {
        run("mount-failed", "systemctl", &[verb, &unit])?;
    }
    progress("configuring");
    std::fs::create_dir_all(SNAPRAID_STATE)
        .map_err(|e| Refusal("command-failed", e.to_string()))?;
    write_file(
        SNAPRAID_CONF,
        &snapraid_conf(&pool, &mount, &array.disks, block_size),
    )?;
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
        }
        Ok(())
    })?;
    progress("syncing");
    parity("parity-sync-failed", &["sync"])?;
    // The first sync counts as the schedule's first run.
    let now = super::now();
    state.update_durable(|s| {
        let record = s.checks.entry(format!("{pool}/sync")).or_default();
        record.first_seen = now;
        record.last_started = Some(now);
        record.last_finished = Some(super::now());
        record.last_result = Some("ok".into());
        s.checks
            .entry(format!("{pool}/scrub"))
            .or_default()
            .first_seen = now;
        Ok(())
    })?;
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
        assert_eq!(largest(&pools[0].array.as_ref().unwrap().disks), 10);
    }
}
