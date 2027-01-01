//! Builds a whole VM again from a copy. Its disks are written one after the
//! other, and those that are finished stay when the rest has to wait.
use super::bring::{self, fill};
use super::*;
use crate::vms::{guard, jobs, ops, run_command, trust};
use enzimos_server_protocol::{
    VmConfig, VmDisk, VmDiskSource, VmFirmware, VmImageFormat, VmNetworkMode,
};
use enzimos_server_vms::backup;
use enzimos_server_vms::layout::{self, VmPaths};
use enzimos_server_vms::names::{new_mac, new_uuid, valid_pool_name, valid_vm_name};
use std::os::unix::fs::FileExt;

const NO_SETTINGS: &str =
    "The settings of this VM are damaged in this backup. Choose an earlier night.";
const NO_FILE: &str =
    "A disk of this VM is missing or damaged in this backup. Choose an earlier night.";
const NOT_BUILT: &str = "The VM could not be set up on this server.";
const NO_KVM: &str = "This server can't run VMs.";
const SPARE: u64 = 1 << 30;
const NVRAM_LIMIT: u64 = 64 << 20;

fn built<T>(result: std::result::Result<T, crate::operation::Refusal>) -> Result<T> {
    result.map_err(|e| {
        tracing::error!(%e, "bringing a VM back");
        NOT_BUILT
    })
}

fn run_all(commands: &[Vec<String>]) -> Result<()> {
    let run = |c: &Vec<String>| built(run_command("vm-restore-failed", c)).map(drop);
    commands.iter().try_for_each(run)
}

/// Whether trying again soon can go on with what is there already.
fn passes(e: &str) -> bool {
    matches!(
        e,
        NO_DISK | NO_POOL | NOT_HERE | UNREACHABLE | LOCKED | IN_USE | "Cancelled"
    )
}

/// Writes one file of the copy into `out`, leaving out what is only zeros.
fn stream(
    job: &Job,
    r: &Request,
    dir: &Path,
    (name, size): (&str, u64),
    out: &File,
    pool: &OwnedFd,
) -> Result<()> {
    let mut cmd = repository(&r.plan, dir)?;
    cmd.args(["--no-lock", "dump", &r.snapshot]);
    cmd.arg(format!("{}/{name}", r.path));
    let before = job.bytes.load(Relaxed);
    let (mut at, mut checked) = (0u64, 0u64);
    let mut write = |data: &[u8]| {
        job.check()?;
        let end = at + data.len() as u64;
        if end > size {
            return Err(NO_FILE);
        }
        if checked <= at {
            let space = fs::fstatvfs(pool).map_err(|_| NOT_HERE)?;
            bring::room(job, &space, SPARE)?;
            checked = at + (64 << 20);
        }
        if data.iter().any(|b| *b != 0) {
            out.write_all_at(data, at).map_err(|_| NOT_BUILT)?;
        }
        at = end;
        job.bytes.store(before + at, Relaxed);
        Ok(())
    };
    match execute(job, cmd, "restore", Some(Output::Pipe(&mut write))) {
        Err(FAILED | UNREADABLE | NO_REPOSITORY) => {
            return still_there(job, &r.plan, dir, "restore").and(Err(NO_FILE));
        }
        done => done?,
    };
    if at != size {
        return Err(NO_FILE);
    }
    out.sync_all().map_err(|_| NOT_BUILT)
}

/// What the VM may use once somebody starts it.
fn uses(config: &VmConfig) -> Vec<Value> {
    let folders = config.shared_folders.iter();
    let folders = folders.map(|f| json!({"kind":"folder","name":f.share,"write":!f.read_only}));
    let networks = config.networks.iter().map(|n| match &n.mode {
        VmNetworkMode::Nat => json!({"kind":"internet"}),
        VmNetworkMode::Lan { interface: name } | VmNetworkMode::Bridge { bridge: name } => {
            json!({"kind":"home","name":name})
        }
    });
    folders.chain(networks).collect()
}

/// Counts the empty blocks of each file in a folder as restic lists it, which
/// can be too long to keep.
struct Blocks {
    empty: String,
    text: Vec<u8>,
    quoted: bool,
    file: String,
    named: bool,
    found: HashMap<String, u64>,
}

/// The block that restic makes of zeros.
const EMPTY: usize = 512 << 10;

impl Blocks {
    fn new() -> Self {
        use sha2::{Digest, Sha256};
        Self {
            empty: data_encoding::HEXLOWER.encode(&Sha256::digest(vec![0; EMPTY])),
            text: Vec::new(),
            quoted: false,
            file: String::new(),
            named: false,
            found: HashMap::new(),
        }
    }
    fn read(&mut self, data: &[u8]) {
        for byte in data {
            if *byte != b'"' {
                if self.quoted && self.text.len() < 256 {
                    self.text.push(*byte);
                }
                continue;
            }
            self.quoted = !self.quoted;
            if self.quoted {
                self.text.clear();
            } else if self.named {
                self.file = String::from_utf8_lossy(&self.text).into_owned();
                self.named = false;
            } else if self.text == self.empty.as_bytes() {
                *self.found.entry(self.file.clone()).or_default() += EMPTY as u64;
            } else {
                self.named = self.text == b"name";
            }
        }
    }
}

/// How much of each file of the VM is only zeros, which take no room.
fn empty(job: &Job, r: &Request, dir: &Path) -> Result<HashMap<String, u64>> {
    let mut blocks = Blocks::new();
    let mut cmd = repository(&r.plan, dir)?;
    cmd.args(["--no-lock", "cat", "tree"]);
    cmd.arg(format!("{}:{}", r.snapshot, r.path));
    let mut read = |data: &[u8]| {
        blocks.read(data);
        Ok(())
    };
    match execute(job, cmd, "restore", Some(Output::Pipe(&mut read))) {
        Err(FAILED | NO_REPOSITORY) => {
            still_there(job, &r.plan, dir, "restore").and(Err(NO_SETTINGS))
        }
        done => done.map(|_| blocks.found),
    }
}

fn files(job: &Job, r: &Request, dir: &Path) -> Result<HashMap<String, u64>> {
    let mut found = HashMap::new();
    let mut list = repository(&r.plan, dir)?;
    list.args(["--no-lock", "--json", "ls", &r.snapshot, &r.path]);
    let mut visit = |node: &Value| {
        let path = Path::new(node["path"].as_str().unwrap_or_default());
        if node["type"] == "file"
            && path.parent() == Some(Path::new(&r.path))
            && let Some(name) = path.file_name().and_then(OsStr::to_str)
        {
            found.insert(name.to_owned(), node["size"].as_u64().unwrap_or(0));
        }
    };
    match execute(job, list, "restore", Some(Output::Nodes(&mut visit))) {
        Err(FAILED | NO_REPOSITORY) => {
            still_there(job, &r.plan, dir, "restore").and(Err(NO_SETTINGS))
        }
        done => done.map(|_| found),
    }
}

fn settings(job: &Job, r: &Request, dir: &Path, name: &str) -> Result<VmConfig> {
    let mut cmd = repository(&r.plan, dir)?;
    cmd.args(["--no-lock", "dump", &r.snapshot]);
    cmd.arg(format!("{}/{}", r.path, layout::CONFIG_FILE));
    let data = match execute(job, cmd, "browse", None) {
        Err(FAILED | NO_REPOSITORY) => {
            return still_there(job, &r.plan, dir, "restore").and(Err(NO_SETTINGS));
        }
        done => done?,
    };
    let config: VmConfig = serde_json::from_slice(&data).map_err(|_| NO_SETTINGS)?;
    match backup::check_config_shape(&config) {
        Ok(()) if config.name == name => Ok(config),
        _ => Err(NO_SETTINGS),
    }
}

/// Where a VM is built until it is whole. Nobody can give a VM such a name.
pub(super) fn stage_name(run: &str, id: &str) -> String {
    let name = bring::stage_name(run, id);
    format!("Stage-{}", name.trim_start_matches(bring::STAGE))
}

pub(super) fn forget(kind: PoolKind, pool: &str, run: &str, id: &str) -> bool {
    let stage = stage_name(run, id);
    guard::discard(kind, pool, &stage);
    !Path::new(&VmPaths::new(kind, pool, &stage).dir()).exists()
}

pub(super) fn bring(job: &Job, r: &Request, dir: &Path, vms: &Vms) -> Result<Value> {
    let (home, name) = r.destination.split_once("/vms/").ok_or(INVALID)?;
    let was = r.item.strip_prefix("vm:").ok_or(INVALID)?;
    if !valid_pool_name(home)
        || !valid_vm_name(name)
        || !valid_vm_name(was)
        || !directory(&r.path)
        || !bring::snapshot_id(&r.snapshot)
    {
        return Err(INVALID);
    }
    vms.storage.require_unlocked(home).map_err(|_| NOT_HERE)?;
    let kind = vms.pool_kind(home).map_err(|_| NOT_HERE)?;
    if !vms.pool_mounted(home) {
        return Err(NOT_HERE);
    }
    vms.require_kvm().map_err(|_| NO_KVM)?;
    job.homes.lock().unwrap().push(home.into());
    let staging = stage_name(&r.run, &r.item);
    let stage = VmPaths::new(kind, home, &staging);
    let target = VmPaths::new(kind, home, name);
    let _reserved = vms.guards.reserve(name).map_err(|_| EXISTS)?;
    let machines = vms.configs();
    let states = vms.try_states().ok_or(NOT_BUILT)?;
    let on_disk = || {
        let durable = vms.storage.workloads_checked().map_err(|_| NOT_HERE)?;
        bring::on_disk(&bring::pool(&durable, home)?)
    };
    if let Some(done) = bring::marked(Path::new(&target.dir()), &staging) {
        on_disk()?;
        if !states.contains_key(name) {
            let (config, paths) = built(vms.find(name))?;
            built(vms.define(&config, &paths))?;
        }
        return Ok(done);
    }
    if machines.iter().any(|(c, _)| c.name == name)
        || states.contains_key(name)
        || std::fs::symlink_metadata(target.dir()).is_ok()
    {
        return Err(EXISTS);
    }
    let saved = settings(job, r, dir, was)?;
    // Only the same VM, now that the first is gone, keeps what it is known by.
    let keep = name == was && !machines.iter().any(|(c, _)| c.uuid == saved.uuid);
    let networks = machines.iter().flat_map(|(c, _)| &c.networks);
    let mut taken: Vec<_> = networks.map(|n| n.mac.clone()).collect();
    let mut config = backup::restore_config(&saved, name, home, kind, keep, new_uuid, || {
        let mac = new_mac(&taken);
        taken.push(mac.clone());
        mac
    });
    let autostart = std::mem::take(&mut config.autostart.enabled);
    let physical = |d: &VmDisk| matches!(d.source, VmDiskSource::Physical { .. });
    let without = saved.disks.iter().any(physical)
        || !(saved.pci.is_empty() && saved.usb.is_empty() && saved.mdev.is_empty());
    let uses = uses(&config);
    let done = build(job, r, dir, vms, &mut config, &stage, keep).and_then(|(total,short)| {
        let done = json!({"stage":staging,"files":config.disks.len(),"bytes":total,"badCount":0,
            "bad":[],"dataset":target.dataset(),"autostart":autostart,"without":without,"shortDisk":short,"uses":uses});
        bring::mark(Path::new(&stage.dir()), &done)?;
        job.check()?;
        built(guard::publish(kind, home, &staging, name))?;
        Ok(done)
    });
    let done = done.inspect_err(|e| {
        if !passes(e) {
            guard::discard(kind, home, &staging);
        }
    })?;
    on_disk()?;
    if let Err(e) = built(vms.define(&config, &target)) {
        // Published a moment ago under a reserved name, so it is ours.
        let _ = run_all(&target.destroy());
        return Err(e);
    }
    Ok(done)
}

/// The most that images take up at a time, each with whether it is converted:
/// that one is there twice until it is done.
fn needed(images: impl Iterator<Item = (u64, bool)>) -> u64 {
    let (mut kept, mut most) = (0u64, 0u64);
    for (size, converted) in images {
        kept = kept.saturating_add(size);
        most = most.max(kept.saturating_add(if converted { size } else { 0 }));
    }
    most
}

/// Fills `stage` with all that belongs to the VM. Returns the bytes in it.
fn build(
    job: &Job,
    r: &Request,
    dir: &Path,
    vms: &Vms,
    config: &mut VmConfig,
    stage: &VmPaths,
    keep: bool,
) -> Result<(u64, bool)> {
    let have = files(job, r, dir)?;
    let mut disks = Vec::new();
    for disk in &config.disks {
        let VmDiskSource::Volume { format, .. } = disk.source else {
            continue;
        };
        let names = ["raw", "qcow2"].map(|end| format!("{}.{end}", disk.id));
        let file = names.into_iter().find(|n| have.contains_key(n));
        let file = file.ok_or(NO_FILE)?;
        let mut disk = disk.clone();
        if file.ends_with(".raw") {
            backup::fit(&mut disk, have[&file]);
        }
        disks.push((disk, format, have[&file], file));
    }
    let total = disks.iter().map(|(_, _, size, _)| size).sum();
    job.total.store(total, Relaxed);

    let folder = PathBuf::from(stage.dir());
    built(vms.ensure_root(&stage.pool))?;
    let there = match stage.kind {
        PoolKind::Zfs => {
            let mounted = storage::mounted_at(&stage.dir());
            mounted || storage::run("command-failed", "zfs", &["mount", &stage.dataset()]).is_ok()
        }
        _ => folder.is_dir(),
    };
    if !there {
        run_all(&stage.create_commands(&[], true))?;
    }
    let pool = safe_fs::open_dir(&folder).map_err(|_| NOT_BUILT)?;
    let empty = empty(job, r, dir)?;
    let mut images = Vec::new();
    for (disk, format, size, file) in &disks {
        if folder.join(format!("{}.whole", disk.id)).exists() {
            continue;
        }
        // What an interrupted go left of it.
        let _ = run_all(&stage.volume_remove(disk));
        let image = file.ends_with(".qcow2");
        let empty = empty.get(file).filter(|_| !image);
        let size = size.saturating_sub(empty.copied().unwrap_or(0));
        images.push((size, image && *format != VmImageFormat::Qcow2));
    }
    let need = needed(images.into_iter()).saturating_add(SPARE);
    bring::grow(&stage.pool, need)?;
    let space = fs::fstatvfs(&pool).map_err(|_| NOT_BUILT)?;
    bring::room(job, &space, need)?;
    let mut done = 0;
    let mut short = false;
    for (disk, format, size, file) in disks {
        let whole = folder.join(format!("{}.whole", disk.id));
        if !whole.exists() {
            job.bytes.store(done, Relaxed);
            let smaller = write_disk(job, r, dir, stage, &disk, format, (&file, size), &pool)?;
            std::fs::write(&whole, if smaller { "short" } else { "" }).map_err(|_| NOT_BUILT)?;
            fs::syncfs(&pool).map_err(|_| NOT_BUILT)?;
        }
        short |= std::fs::read(&whole).map_err(|_| NOT_BUILT)? == b"short";
        done += size;
        job.bytes.store(done, Relaxed);
    }
    let nvram = have.get(layout::NVRAM_FILE).filter(|_| keep);
    match nvram {
        _ if config.firmware == VmFirmware::Bios => {}
        Some(size) if *size <= NVRAM_LIMIT => {
            let out = File::create(stage.nvram()).map_err(|_| NOT_BUILT)?;
            out.set_len(*size).map_err(|_| NOT_BUILT)?;
            stream(job, r, dir, (layout::NVRAM_FILE, *size), &out, &pool)?;
        }
        _ => {
            let _ = std::fs::remove_file(stage.nvram());
            built(ops::fresh_firmware(config, stage))?;
        }
    }
    if keep && config.tpm {
        let tpm = PathBuf::from(stage.tpm());
        let new = std::fs::create_dir(&tpm).is_ok();
        let of = Request {
            plan: r.plan.clone(),
            snapshot: r.snapshot.clone(),
            path: format!("{}/{}", r.path, layout::TPM_DIR),
            ..Request::default()
        };
        if fill(job, &of, dir, &tpm, new)?["badCount"] != 0 {
            return Err(NO_FILE);
        }
        trust::walk(&tpm, &mut Vec::new()).map_err(|_| NO_FILE)?;
        built(jobs::own_tpm(stage))?;
    }
    for disk in &config.disks {
        let _ = std::fs::remove_file(folder.join(format!("{}.whole", disk.id)));
    }
    built(ops::match_sizes(config, stage))?;
    built(vms.write_config(stage, config))?;
    built(ops::seal(stage))?;
    fs::syncfs(&pool).map_err(|_| NOT_BUILT)?;
    Ok((total, short))
}

#[allow(clippy::too_many_arguments)]
fn write_disk(
    job: &Job,
    r: &Request,
    dir: &Path,
    stage: &VmPaths,
    disk: &VmDisk,
    format: VmImageFormat,
    (file, size): (&str, u64),
    pool: &OwnedFd,
) -> Result<bool> {
    let target = PathBuf::from(stage.volume_path(&disk.id, format));
    let image = file.ends_with(".qcow2");
    let direct = image && format == VmImageFormat::Qcow2;
    let create = |disk: &VmDisk| -> Result<()> {
        run_all(&stage.volume_create(disk))?;
        if stage.kind == PoolKind::Zfs {
            built(jobs::wait_for(&target.to_string_lossy()))?;
        }
        Ok(())
    };
    let VmDiskSource::Volume { size_bytes, .. } = disk.source else {
        return Err(NO_FILE);
    };
    if !image {
        let mut volume = disk.clone();
        backup::allocate(&mut volume, size);
        create(&volume)?;
        let out = File::options().write(true).open(&target);
        stream(
            job,
            r,
            dir,
            (file, size),
            &out.map_err(|_| NOT_BUILT)?,
            pool,
        )?;
        return Ok(size < size_bytes);
    }
    let copy = match direct {
        true => target.clone(),
        false => Path::new(&stage.dir()).join(format!("{}.copy", disk.id)),
    };
    let out = File::create(&copy).map_err(|_| NOT_BUILT)?;
    out.set_len(size).map_err(|_| NOT_BUILT)?;
    stream(job, r, dir, (file, size), &out, pool)?;
    let (copy, target) = (copy.to_string_lossy(), target.to_string_lossy());
    let info = ["info", "--output=json", "-f", "qcow2", &copy];
    let info = built(storage::run("backup-damaged", "qemu-img", &info))?;
    let info: Value = serde_json::from_str(&info).map_err(|_| NO_FILE)?;
    backup::check_image_info(&info).map_err(|_| NO_FILE)?;
    let actual = info["virtual-size"].as_u64().ok_or(NO_FILE)?;
    if direct && actual < size_bytes {
        built(storage::run(
            "vm-restore-failed",
            "qemu-img",
            &["resize", "-f", "qcow2", &target, &size_bytes.to_string()],
        ))?;
    }
    if !direct {
        let mut disk = disk.clone();
        backup::allocate(&mut disk, actual);
        create(&disk)?;
        let args = ["convert", "-n", "-f", "qcow2", "-O", "raw", &copy, &target];
        built(storage::run("vm-restore-failed", "qemu-img", &args))?;
        std::fs::remove_file(&*copy).map_err(|_| NOT_BUILT)?;
    }
    Ok(actual < size_bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_converted_image_needs_its_room_twice_for_a_while() {
        assert_eq!(needed([(10, true), (4, true)].into_iter()), 20);
        assert_eq!(needed([(4, true), (10, true)].into_iter()), 24);
        assert_eq!(needed([(10, false), (4, false)].into_iter()), 14);
        let mut blocks = Blocks::new();
        let zeros = blocks.empty.clone();
        let list = format!(
            r#"{{"nodes":[{{"name":"a.raw","content":["{zeros}","ab"]}},{{"name":"b.raw","content":["{zeros}","{zeros}"]}}]}}"#
        );
        list.as_bytes().chunks(7).for_each(|part| blocks.read(part));
        let sizes = ["a.raw", "b.raw"].map(|file| blocks.found[file] / EMPTY as u64);
        assert_eq!(sizes, [1, 2]);
    }
}
