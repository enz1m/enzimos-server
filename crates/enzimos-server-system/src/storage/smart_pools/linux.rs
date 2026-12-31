//! Linux postconditions for approved jobs. All paths and LVM selectors
//! are derived from locally verified records, never command text in a plan.
use super::jobs::{Job, Observation, Provider, Step};
use super::{Member, RecordDisk, Result, Store, invalid, require, unavailable};
use crate::storage::{btrfs_mounts, erase, run};
use enzimos_server_protocol::SmartOperation;
use std::collections::BTreeSet;
use std::time::{Duration, Instant};

pub(super) const DEVICES: &str = "enzimos-pools.devices";
pub(super) fn command(program: &str, args: &[&str]) -> Result<String> {
    #[cfg(test)]
    if let Some(output) = fixture::invoke(program, args) {
        return Ok(output);
    }
    if let ("umount", Some(path)) = (program, args.last()) {
        super::audit::Reading::end(path);
    }
    // The free space is looked at every second, which keeps a folder open for
    // a moment.
    let closes = program == "mount" && args.contains(&"remount,ro");
    // A shared folder stops saving first. Only an upload may still end then.
    let stops = program == "mount" && args.iter().any(|a| a.starts_with("remount,bind,ro"));
    let leaves = program == "umount" || closes || stops;
    let until = Instant::now() + Duration::from_millis(if stops { 500 } else { 2000 });
    loop {
        let closing = closes.then(super::damage::closing);
        let done = run("smart-provider-failed", program, args);
        drop(closing);
        match done {
            Err(e) if leaves && e.1.contains("busy") && Instant::now() < until => {
                if let Some(path) = args.last() {
                    crate::service::closing(path);
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            done => return done,
        }
    }
}
/// The name of a program that has something in these folders open. Samba and
/// the server itself close their files when asked.
pub(super) fn open_in(folders: &[String]) -> Option<String> {
    let own = std::fs::read_link("/proc/self/exe").ok();
    let inside = |link: std::path::PathBuf| {
        std::fs::read_link(link).is_ok_and(|to| folders.iter().any(|f| to.starts_with(f)))
    };
    std::fs::read_dir("/proc")
        .ok()?
        .flatten()
        .map(|p| p.path())
        .find_map(|p| {
            let exe = std::fs::read_link(p.join("exe")).ok()?;
            // An updated program that still runs reads "smbd (deleted)".
            let samba = exe.to_string_lossy();
            let samba = samba.trim_end_matches(" (deleted)").ends_with("/smbd");
            if Some(&exe) == own.as_ref() || samba {
                return None;
            }
            let files = std::fs::read_dir(p.join("fd")).into_iter().flatten();
            let open = ["cwd", "root"].iter().any(|l| inside(p.join(l)))
                || files.flatten().any(|f| inside(f.path()));
            let name = std::fs::read_to_string(p.join("comm")).unwrap_or_default();
            open.then(|| name.trim().to_owned())
        })
}
pub(super) fn lvm(program: &str, args: &[&str]) -> Result<String> {
    let mut scoped = vec!["--devicesfile", DEVICES];
    scoped.extend(args);
    command(program, &scoped)
}
/// Every disk has a volume group of its own. LVM fails for all of them when
/// one of the disks it may look at is gone.
pub(super) fn lvm_on(m: &Member, program: &str, args: &[&str]) -> Result<String> {
    let dev = pv(m);
    let mut scoped = vec!["--devices", dev.as_str()];
    scoped.extend(args);
    command(program, &scoped)
}
// Process-wide tracker of active/stuck probes; keys are released only by the worker-owned `ProbeGuard` on exit.
static STUCK_PROBES: std::sync::OnceLock<std::sync::Mutex<std::collections::HashSet<String>>> =
    std::sync::OnceLock::new();
const MAX_CONCURRENT_PROBES: usize = 16;

fn stuck_probes() -> &'static std::sync::Mutex<std::collections::HashSet<String>> {
    STUCK_PROBES.get_or_init(|| std::sync::Mutex::new(std::collections::HashSet::new()))
}

pub(super) struct ProbeGuard {
    key: String,
}

impl Drop for ProbeGuard {
    fn drop(&mut self) {
        if let Ok(mut g) = stuck_probes().lock() {
            g.remove(&self.key);
        }
    }
}

pub(super) fn try_reserve_probe(key: &str) -> Result<ProbeGuard> {
    let mut g = stuck_probes()
        .lock()
        .map_err(|_| unavailable("probe tracker lock poisoned"))?;
    if g.contains(key) {
        return Err(unavailable(format!(
            "calibration unavailable for {key}: a previous probe is still active or stuck in kernel I/O"
        )));
    }
    if g.len() >= MAX_CONCURRENT_PROBES {
        return Err(unavailable(
            "calibration unavailable: too many concurrent probes in flight",
        ));
    }
    g.insert(key.to_owned());
    Ok(ProbeGuard {
        key: key.to_owned(),
    })
}

pub(super) fn is_probe_stuck(key: &str) -> bool {
    stuck_probes()
        .lock()
        .map(|g| g.contains(key))
        .unwrap_or(false)
}

fn drain_bounded<R: std::io::Read + Send + 'static>(
    mut reader: R,
    limit: usize,
) -> std::io::Result<std::thread::JoinHandle<Vec<u8>>> {
    std::thread::Builder::new()
        .name("sp-probe-pipe".into())
        .spawn(move || {
            let mut out = Vec::new();
            let mut buf = [0u8; 4096];
            loop {
                match reader.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        let take = n.min(limit.saturating_sub(out.len()));
                        if take > 0 {
                            out.extend_from_slice(&buf[..take]);
                        }
                    }
                }
            }
            out
        })
}

// Runs on a sole-owner worker thread with a hard deadline, bounded 64 KiB stdout/stderr, and async kill/reap on timeout.
// Kills only through `Child`, never by a saved PID, which may be reused after reaping.
pub(super) fn command_timeout_detached(
    key: &str,
    program: &str,
    args: &[&str],
    timeout: std::time::Duration,
) -> Result<String> {
    #[cfg(test)]
    if let Some(output) = fixture::invoke(program, args) {
        return Ok(output);
    }
    let guard = try_reserve_probe(key)?;
    let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let cancel_w = cancel.clone();
    let prog_owned = program.to_owned();
    let args_owned: Vec<String> = args.iter().map(|s| (*s).to_owned()).collect();
    let (tx, rx) = std::sync::mpsc::sync_channel(1);

    let spawn_res = std::thread::Builder::new()
        .name(format!("sp-probe-{}", &key[..key.len().min(16)]))
        .spawn(move || {
            // `_guard` stays alive until the worker exits (including post-timeout reaping).
            let _guard = guard;
            let mut child = match std::process::Command::new(&prog_owned)
                .args(&args_owned)
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .spawn()
            {
                Ok(c) => c,
                Err(e) => {
                    let _ = tx.send(Err(unavailable(format!(
                        "failed to spawn {prog_owned}: {e}"
                    ))));
                    return;
                }
            };
            let stdout_h = match child
                .stdout
                .take()
                .map(|r| drain_bounded(r, 64 * 1024))
                .transpose()
            {
                Ok(h) => h,
                Err(e) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = tx.send(Err(unavailable(format!(
                        "failed to spawn stdout reader for {prog_owned}: {e}"
                    ))));
                    return;
                }
            };
            let stderr_h = match child
                .stderr
                .take()
                .map(|r| drain_bounded(r, 64 * 1024))
                .transpose()
            {
                Ok(h) => h,
                Err(e) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    if let Some(h) = stdout_h {
                        let _ = h.join();
                    }
                    let _ = tx.send(Err(unavailable(format!(
                        "failed to spawn stderr reader for {prog_owned}: {e}"
                    ))));
                    return;
                }
            };

            let status_res = loop {
                match child.try_wait() {
                    Ok(Some(st)) => break Ok(st),
                    Ok(None) => {
                        if cancel_w.load(std::sync::atomic::Ordering::Acquire) {
                            // Sole Child owner kills through Child handle (zero PID-reuse race)
                            // and reaps asynchronously in this background thread.
                            let _ = child.kill();
                            break child.wait();
                        }
                        std::thread::sleep(std::time::Duration::from_millis(15));
                    }
                    Err(e) => {
                        let _ = child.kill();
                        let _ = child.wait();
                        break Err(e);
                    }
                }
            };
            let stdout = stdout_h.and_then(|h| h.join().ok()).unwrap_or_default();
            let stderr = stderr_h.and_then(|h| h.join().ok()).unwrap_or_default();
            let res = match status_res {
                Ok(status) if status.success() => Ok(String::from_utf8_lossy(&stdout).into_owned()),
                Ok(status) => Err(super::Refusal(
                    "smart-provider-failed",
                    format!(
                        "{prog_owned} failed ({status}): {}",
                        String::from_utf8_lossy(&stderr).trim()
                    ),
                )),
                Err(e) => Err(unavailable(format!("failed waiting on {prog_owned}: {e}"))),
            };
            let _ = tx.send(res);
            // `_guard` drops here, releasing `key` exactly once after `child.wait()` completes.
        });

    if let Err(e) = spawn_res {
        // Thread never started, so `guard` was already dropped on error.
        return Err(unavailable(format!(
            "failed to spawn probe worker for {program}: {e}"
        )));
    }

    match rx.recv_timeout(timeout) {
        Ok(res) => res,
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
            cancel.store(true, std::sync::atomic::Ordering::Release);
            Err(unavailable(format!(
                "calibration unavailable: {program} timed out after {} ms and was detached",
                timeout.as_millis()
            )))
        }
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => Err(unavailable(format!(
            "{program} detached worker terminated unexpectedly"
        ))),
    }
}

pub(super) fn lvm_timeout(
    key: &str,
    program: &str,
    args: &[&str],
    timeout: std::time::Duration,
) -> Result<String> {
    let mut scoped = vec!["--devicesfile", DEVICES];
    scoped.extend(args);
    command_timeout_detached(key, program, &scoped, timeout)
}

/// Whether the top of this file system is mounted here for writing, and nothing
/// else is.
pub(super) fn mounted_rw(dir: &str, uuid: &str) -> Result<bool> {
    let writable = btrfs_mounts::Mount {
        subvolume: Some(5),
        read_only: false,
    };
    Ok(btrfs_mounts::at(dir).map_err(unavailable)? == [writable]
        && btrfs_mounts::is(dir, uuid, 5).map_err(unavailable)?)
}
/// LVM tool exit alone does not force the component drive's volatile
/// cache. Pin the verified PV and flush it before the job can record
/// success or issue a dependent filesystem or membership change.
pub(super) fn mutate_pv(m: &Member, program: &str, args: &[&str]) -> Result<()> {
    let device = open_pv(m)?;
    lvm_on(m, program, args)?;
    if program == "lvextend" {
        super::pause("extend");
        super::failpoint("extend")?;
    }
    device.sync_all().map_err(unavailable)
}
pub(super) fn open_pv(m: &Member) -> Result<std::fs::File> {
    use std::os::unix::fs::FileTypeExt;
    super::crypto::verify_mapper(m)?;
    let device = std::fs::File::open(pv(m)).map_err(unavailable)?;
    require(
        device
            .metadata()
            .map_err(unavailable)?
            .file_type()
            .is_block_device(),
        "PV is not a block device",
    )?;
    Ok(device)
}

pub(super) fn member<'a>(j: &'a Job, id: &str) -> Result<&'a Member> {
    j.layout
        .members
        .iter()
        .find(|m| m.records_guid == id)
        .ok_or_else(|| invalid("member not enrolled"))
}
pub(super) fn area_path(j: &Job, id: &str) -> Result<String> {
    if j.layout.areas.iter().any(|a| a.fs_uuid == id) {
        Ok(format!("/run/enzimos-server/pools/{}/a{id}", j.pool))
    } else if let Some(ps) = j.layout.parity_sets.iter().find(|ps| ps.fs_uuid == id) {
        Ok(super::parity::mount_path(&j.pool, &ps.home_id))
    } else if let Some(fm) = j.layout.fast_mirrors.iter().find(|fm| fm.fs_uuid == id) {
        Ok(super::ssd_tier::fast_mirror_mount_path(
            &j.pool,
            &fm.home_id,
        ))
    } else {
        Err(invalid("unknown area"))
    }
}
fn cache_on<'a>(j: &'a Job, area: &'a str) -> impl Iterator<Item = &'a str> {
    let caches = j.layout.cache_attachments.iter();
    caches
        .filter(move |c| c.origin_uuid == area)
        .map(|c| c.home_id.as_str())
}

/// Whether nothing is left open between an unmounted home and its volumes.
fn home_closed(j: &Job, area: &str) -> bool {
    let sets = j.layout.parity_sets.iter().filter(|p| p.fs_uuid == area);
    let mirrors = j.layout.fast_mirrors.iter().filter(|m| m.fs_uuid == area);
    cache_on(j, area).all(|id| super::ssd_tier::cache_closed(&j.pool, id))
        && { sets }.all(|p| super::parity::verify_parity_mappings_closed(&j.pool, p))
        && { mirrors }.all(|m| super::ssd_tier::fast_mirror_closed(&j.pool, &m.home_id))
}

fn close_home(j: &Job, area: &str) -> Result<()> {
    for id in cache_on(j, area) {
        super::ssd_tier::stop_cache_kernel_stack_strict(&j.pool, id)?;
    }
    for p in j.layout.parity_sets.iter().filter(|p| p.fs_uuid == area) {
        super::parity::withdraw_and_close_parity_set(&j.pool, p)?;
    }
    for m in j.layout.fast_mirrors.iter().filter(|m| m.fs_uuid == area) {
        super::ssd_tier::close_fast_mirror(&j.pool, &m.home_id)?;
    }
    Ok(())
}

fn folder_path(j: &Job, id: &str) -> Result<(String, String, u64)> {
    let f = j
        .layout
        .folders
        .iter()
        .find(|f| f.id == id)
        .ok_or_else(|| invalid("unknown folder"))?;
    Ok((
        format!("/srv/pools/{}/{}", j.layout.name, f.name),
        f.area.clone(),
        f.subvolume_id,
    ))
}
pub(super) fn mounted(path: &str, area: &str, sub: u64) -> Result<bool> {
    let mounts = || btrfs_mounts::at(path).map_err(unavailable);
    let found = mounts()?;
    let Some(mount) = found.first() else {
        return Ok(false);
    };
    require(found.len() == 1, "stacked mounts")?;
    if mount.subvolume == Some(sub) && btrfs_mounts::is(path, area, sub).map_err(unavailable)? {
        return Ok(true);
    }
    // It can have been unmounted in the meantime.
    require(mounts()?.is_empty(), "unexpected mount identity")?;
    Ok(false)
}
/// Whether the kernel still has this file system open.
pub(super) fn in_use(area: &str) -> Result<bool> {
    btrfs_mounts::in_use(area).map_err(unavailable)
}
fn group(j: &Job, m: &Member) -> String {
    super::provision::vg(&j.pool, m)
}
pub(super) fn pv(m: &Member) -> String {
    m.luks
        .as_ref()
        .map_or_else(|| super::crypto::raw(m), super::crypto::Container::path)
}
/// Whether an encrypted disk was not opened again. Erasing it needs no key.
fn locked(m: &Member) -> bool {
    m.luks
        .as_ref()
        .is_some_and(|c| !std::path::Path::new(&c.path()).exists())
}

fn group_present(j: &Job, m: &Member) -> Result<bool> {
    has_group(&j.pool, m)
}
pub(super) fn has_group(pool: &str, m: &Member) -> Result<bool> {
    let dev = pv(m);
    erase::verify_partition(&super::crypto::raw(m), &m.connected_disk()?.by_id, 2)?;
    super::crypto::verify_mapper(m)?;
    let out = lvm_on(
        m,
        "pvs",
        &[
            "--noheadings",
            "--separator",
            "|",
            "-o",
            "pv_uuid,vg_uuid,vg_name,pv_count",
            &dev,
        ],
    )?;
    let fields = out.trim().split('|').map(str::trim).collect::<Vec<_>>();
    require(
        fields.len() == 4 && fields[0] == m.pv_uuid,
        "physical volume changed",
    )?;
    if fields[1].is_empty() && fields[2].is_empty() {
        return Ok(false);
    }
    require(
        fields[1] == m.vg_uuid && fields[2] == super::provision::vg(pool, m) && fields[3] == "1",
        "unexpected volume group",
    )?;
    Ok(true)
}
pub(super) fn expected_member_lvs(layout: &super::Layout, member_guid: &str) -> BTreeSet<String> {
    let mut expected = layout
        .areas
        .iter()
        .filter(|a| a.legs.iter().any(|g| g == member_guid))
        .map(|a| format!("a{}", a.fs_uuid))
        .collect::<BTreeSet<_>>();
    for ps in &layout.parity_sets {
        if ps.members.iter().any(|pm| pm.member_guid == member_guid) {
            expected.insert(super::parity::parity_lv_name(&ps.home_id));
        }
        for tier in &ps.extra_tiers {
            if tier.members.iter().any(|pm| pm.member_guid == member_guid) {
                expected.insert(super::parity::span::tier_lv_name(
                    &ps.home_id,
                    tier.tier_index,
                ));
            }
        }
    }
    for fm in &layout.fast_mirrors {
        if fm.ssd_side.iter().any(|g| g == member_guid)
            || fm.hdd_side.iter().any(|g| g == member_guid)
        {
            expected.insert(super::ssd_tier::fast_mirror_lv_name(&fm.home_id));
        }
    }
    for ca in &layout.cache_attachments {
        if ca.cache_members.iter().any(|g| g == member_guid) {
            expected.insert(super::ssd_tier::cache_lv_name(&ca.home_id));
        }
    }
    expected
}

pub(super) const LV_FIELDS: &str = "lv_name,segtype,lv_tags,vg_uuid,lv_device_open,lv_size,lv_uuid";
fn former_part(home: &str, uuid: &str) -> String {
    format!("ezformer-{home}-{uuid}")
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum MirrorPart {
    Unmarked,
    Superseded,
}

pub(super) fn replacement_attempt(tag: &str, id: &str) -> bool {
    tag.strip_prefix("ezfmr-")
        .and_then(|s| s.strip_prefix(id))
        .and_then(|s| s.strip_prefix('-'))
        .is_some_and(crate::operation::valid_id)
}

/// Check the identity and ownership of an extra closed volume.
/// Only the original server can tolerate one without that proof.
pub(super) fn unused_mirror_part(
    home: &str,
    name: &str,
    tags: &str,
    closed: bool,
    segment: &str,
    uuid: &str,
) -> Option<MirrorPart> {
    let id = name.strip_prefix("fm")?;
    let proof = former_part(home, uuid);
    let marked = tags.split(',').any(|tag| tag == proof);
    (closed
        && !uuid.is_empty()
        && segment == "linear"
        && tags.split(',').count() == if marked { 3 } else { 2 }
        && tags.split(',').any(|tag| tag == "enz_lv")
        && id.len() == 12
        && home.starts_with(id)
        && tags.split(',').any(|tag| {
            tag.strip_prefix("ezfm-")
                .or_else(|| tag.strip_prefix("ezfmr-"))
                == Some(id)
                || replacement_attempt(tag, id)
        }))
    .then_some(if marked {
        MirrorPart::Superseded
    } else {
        MirrorPart::Unmarked
    })
}

/// Only the cutover knows which disks were part of the old stripe.
pub(super) fn old_stripe(
    pool: &str,
    layout: &super::Layout,
    home: &str,
    old: &BTreeSet<String>,
) -> Result<Vec<super::guard::ValidatedLvRemoval>> {
    use super::guard;
    let name = super::ssd_tier::fast_mirror_lv_name(home);
    require(
        !layout.fast_mirrors.iter().any(|fm| {
            fm.home_id != home && super::ssd_tier::fast_mirror_lv_name(&fm.home_id) == name
        }),
        "ambiguous mirror name",
    )?;
    let mut parts = Vec::new();
    for m in layout
        .members
        .iter()
        .filter(|m| old.contains(&m.records_guid))
    {
        let vg = super::provision::vg(pool, m);
        let target = format!("{vg}/{name}");
        let out = lvm_on(
            m,
            "lvs",
            &["--noheadings", "--separator", "|", "-o", LV_FIELDS, &target],
        )?;
        let f = out.trim().split('|').map(str::trim).collect::<Vec<_>>();
        require(
            f.len() == 7
                && f[3] == m.vg_uuid
                && unused_mirror_part(home, f[0], f[2], f[4].is_empty(), f[1], f[6]).is_some(),
            "cannot identify the closed part of the old mirror",
        )?;
        parts.push(guard::DiscoveredLv {
            vg_name: vg,
            lv_name: f[0].into(),
            lv_uuid: f[6].into(),
            lv_tags: f[2].split(',').map(String::from).collect(),
        });
    }
    guard::validate_lv_removal_batch(
        pool,
        &layout.members,
        old,
        &name,
        Some("enz_lv"),
        &Default::default(),
        &parts,
        Some(layout),
        None,
    )
}

/// While the old side is still on record, mark only its surviving volumes.
/// The mark has no effect until the committed layout stops naming them.
pub(super) fn mark_old_stripe(
    pool: &str,
    next: &super::Layout,
    home: &str,
    old: &BTreeSet<String>,
) -> Result<()> {
    for part in old_stripe(pool, next, home, old)? {
        let member = next
            .members
            .iter()
            .find(|m| m.records_guid == part.disk_guid)
            .ok_or_else(|| invalid("missing mirror disk"))?;
        let target = format!("{}/{}", part.vg_name, part.lv_name);
        let tag = former_part(home, &part.lv_uuid);
        let select = format!("lv_uuid={}", part.lv_uuid);
        mutate_pv(
            member,
            "lvchange",
            &["--select", &select, "--addtag", &tag, &target],
        )?;
    }
    Ok(())
}

fn check_lvs(
    store: Option<&Store>,
    j: &Job,
    m: &Member,
    kept: Option<&super::parity::ParityExpandJob>,
) -> Result<()> {
    let out = lvm_on(
        m,
        "lvs",
        &[
            "--all",
            "--noheadings",
            "--separator",
            "|",
            "-o",
            LV_FIELDS,
            "--units",
            "b",
            "--nosuffix",
            &group(j, m),
        ],
    )?;
    let expected = expected_member_lvs(&j.layout, &m.records_guid);
    let mut actual = BTreeSet::new();
    for row in out.lines() {
        let f = row.split('|').map(str::trim).collect::<Vec<_>>();
        require(
            f.len() == 7
                && f[1] == "linear"
                && f[2].split(',').any(|v| v == "enz_lv")
                && f[3] == m.vg_uuid,
            "unexpected logical volume",
        )?;
        if !expected.contains(f[0])
            && (super::expand::prepares(&j.pool, &m.records_guid, f[0])
                || kept.is_some_and(|job| super::expand::reserved(job, &j.pool, &j.layout, m, &f)))
        {
            continue;
        }
        if let Some(s) = store
            && !expected.contains(f[0])
            && let Some(id) = f[0].strip_prefix("fm")
            && id.len() == 12
            && id.bytes().all(|b| b.is_ascii_hexdigit())
            && f[2]
                .split(',')
                .any(|tag| tag.strip_prefix("ezfm-") == Some(id))
        {
            let receipt = format!("pools/{}/cancelled-{}-{}", j.pool, m.records_guid, f[0]);
            if s.journal.exists(&receipt)? {
                let home: String = s.journal.single(&receipt)?;
                if unused_mirror_part(&home, f[0], f[2], f[4].is_empty(), f[1], f[6]).is_some() {
                    continue;
                }
            }
        }
        // A previous release or an interrupted cleanup can leave closed
        // parts of a replaced stripe. They are still allocated.
        if !expected.contains(f[0])
            && j.layout.fast_mirrors.iter().any(|fm| {
                unused_mirror_part(&fm.home_id, f[0], f[2], f[4].is_empty(), f[1], f[6]).is_some()
            })
        {
            continue;
        }
        // An interrupted change can leave a volume behind. It goes with the pool.
        if j.operation == SmartOperation::SmartPoolDestroy && !expected.contains(f[0]) {
            require(
                f[4] != "open",
                "An earlier change left storage of this pool in use. Restart the server, then delete the pool again",
            )?;
            continue;
        }
        actual.insert(f[0].to_owned());
    }
    require(actual == expected, "volume inventory differs")
}

pub(super) fn inactive(folder: &str) -> Result<bool> {
    let state = command(
        "systemctl",
        &[
            "show",
            "--property=ActiveState",
            "--value",
            &format!("enzimos-server-folder@{folder}.service"),
        ],
    )?;
    match state.trim() {
        "inactive" | "failed" => Ok(true),
        "active" => Ok(false),
        _ => Err(invalid("readiness unit in transition")),
    }
}

fn removed(done: bool) -> Observation {
    if done {
        Observation::After
    } else {
        Observation::Before
    }
}

struct Linux {
    erased: BTreeSet<String>,
    moved: std::collections::BTreeMap<String, (Member, String)>,
    fingerprints: std::collections::BTreeMap<String, Vec<String>>,
    scrubbed: BTreeSet<String>,
}

impl Linux {
    // Clearing the slots removes the proof of a move. Keep it only for this
    // connection and leave the disk out if the job restarts without that proof.
    fn retiring<'a>(&'a self, m: &'a Member) -> Result<Option<&'a Member>> {
        if let Some((pinned, seq)) = self.moved.get(&m.records_guid) {
            if !pinned.original_parent()
                || crate::storage::silent::gone(&pinned.disk.by_id)
                || super::failing::seq(pinned).as_ref() != Some(seq)
            {
                return Ok(None);
            }
            super::activation::check_inventory(std::slice::from_ref(m))?;
            return Ok(Some(pinned));
        }
        Ok((m.original_parent() && !crate::storage::silent::gone(&m.disk.by_id)).then_some(m))
    }
}

impl Provider for Linux {
    fn forget(&mut self, job: &Job) {
        super::jobs::remove_empty_folders(crate::storage::POOL_ROOT, &job.layout.name);
        // Where its storage areas were mounted. Anything in use stays.
        let dir = format!("/run/enzimos-server/pools/{}", job.pool);
        for area in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            super::activation::remove_mount_point(&area.path());
        }
        let _ = std::fs::remove_dir(dir);
    }
    fn persist(&mut self, j: &Job, step: &Step) -> Result<()> {
        let sync = |area: &str| -> Result<()> {
            let path = area_path(j, area)?;
            require(mounted(&path, area, 5)?, "lost area before sync")?;
            command("btrfs", &["filesystem", "sync", &path])?;
            Ok(())
        };
        let folder_area = |id: &str| {
            j.layout
                .folders
                .iter()
                .find(|f| f.id == id)
                .map(|f| f.area.as_str())
                .ok_or_else(|| invalid("missing folder"))
        };
        match step {
            Step::RetireRecords { member: id } | Step::RemoveGroup { member: id }
                if self.retiring(member(j, id)?)?.is_none_or(locked) => {}
            Step::Extend { member: id, .. } | Step::RemoveGroup { member: id } => {
                open_pv(member(j, id)?)?.sync_all().map_err(unavailable)?
            }
            Step::Resize { area, .. }
            | Step::Snapshot { area, .. }
            | Step::CreateFolder { area, .. }
            | Step::RemoveFolder { area, .. } => sync(area)?,
            Step::Reassign { folder, .. } | Step::Retain { folder, .. } => {
                sync(folder_area(folder)?)?
            }
            Step::Transfer { folder, target, .. } => {
                sync(target)?;
                sync(folder_area(folder)?)?;
            }
            Step::RetireRecords { member: id } => {
                if let Some(m) = self.retiring(member(j, id)?)? {
                    RecordDisk::open(m.clone())?.sync()?;
                }
            }
            Step::Reconfigure { area, .. } => {
                sync(area)?;
                // Include the detached leg. syncfs no longer covers it.
                for m in &j.layout.members {
                    open_pv(m)?.sync_all().map_err(unavailable)?;
                }
            }
            Step::Scrub { .. }
            | Step::Fence { .. }
            | Step::UnmountFolder { .. }
            | Step::UnmountArea { .. }
            | Step::Erase { .. }
            | Step::DiscardFast { .. }
            | Step::KeepSource { .. }
            | Step::RetireMember { .. } => (),
            Step::NewArea { .. } | Step::NewDisk { .. } => return Err(invalid("wrong provider")),
        }
        Ok(())
    }

    fn observe(&mut self, j: &Job, step: &Step) -> Result<Observation> {
        Ok(match step {
            Step::Reconfigure { .. } | Step::KeepSource { .. } | Step::RetireMember { .. } => {
                super::topology::observe(j, step)?
            }

            Step::Reassign { .. } => super::audit::reassign(j, step, false)?,
            Step::DiscardFast { area, .. } => {
                super::discard::fenced(j, area)?;
                Observation::After
            }
            Step::Extend { .. } | Step::Resize { .. } => super::growth::run(j, step, false)?,
            Step::Scrub { area } => {
                require(mounted(&area_path(j, area)?, area, 5)?, "area unavailable")?;
                removed(self.scrubbed.contains(area))
            }
            Step::Fence { .. } | Step::UnmountFolder { .. } if super::topology::live(j) => {
                Observation::After
            }
            Step::Fence { folder } => {
                removed(inactive(folder)? && !super::readiness::published(folder)?)
            }
            Step::UnmountFolder { folder } => {
                let (path, id, sub) = folder_path(j, folder)?;
                require(inactive(folder)?, "consumer still active")?;
                removed(!mounted(&path, &id, sub)?)
            }
            Step::UnmountArea { area } => {
                removed(!mounted(&area_path(j, area)?, area, 5)? && home_closed(j, area))
            }
            Step::RetireRecords { member: id } => {
                let m = member(j, id)?;
                let disk = if let Some(current) = self.retiring(m)? {
                    RecordDisk::open(current.clone())?
                } else {
                    if self.moved.contains_key(id) || !super::absence::attached(m) {
                        return Ok(Observation::After);
                    }
                    let Ok(disk) = RecordDisk::open(m.clone()) else {
                        return Ok(Observation::After);
                    };
                    let Some((_, seq)) = disk.connection() else {
                        return Ok(Observation::After);
                    };
                    let mut pinned = m.clone();
                    pinned.disk = m.connected_disk()?.into_owned();
                    if super::failing::seq(&pinned).as_deref() != Some(seq.trim()) {
                        return Ok(Observation::After);
                    }
                    self.moved
                        .insert(id.clone(), (pinned, seq.trim().to_owned()));
                    disk
                };
                if !locked(m) {
                    require(group_present(j, m)?, "group unavailable")?;
                    check_lvs(None, j, m, None)?;
                }
                removed(disk.slots_clear()?)
            }
            Step::RemoveGroup { member: id } => {
                let Some(m) = self.retiring(member(j, id)?)? else {
                    return Ok(Observation::After);
                };
                if !RecordDisk::open(m.clone())?.slots_clear()? {
                    return Ok(Observation::After);
                }
                if locked(m) || !group_present(j, m)? {
                    Observation::After
                } else {
                    check_lvs(None, j, m, None)?;
                    Observation::Before
                }
            }
            Step::Erase { member: id } => {
                let m = member(j, id)?;
                removed(self.erased.contains(&m.records_guid))
            }
            _ => super::folders::observe(j, step)?,
        })
    }

    fn apply(&mut self, store: &mut Store, j: &Job, step: &Step) -> Result<()> {
        match step {
            Step::Reassign { .. } => {
                super::audit::reassign(j, step, true)?;
            }
            Step::Reconfigure { .. } => super::topology::apply(store, j, step)?,

            Step::Extend { .. } | Step::Resize { .. } => {
                super::growth::run(j, step, true)?;
            }
            Step::Scrub { area } => {
                super::failpoint("scrub")?;
                let paths = super::topology::scrub_paths(j, area)?;
                require(!paths.is_empty(), "no verified scrub target")?;
                let home = super::damage::Home {
                    pool: &j.pool,
                    area,
                    layout: &j.layout,
                    root: &area_path(j, area)?,
                };
                let member = |devid| super::topology::member_with(j, area, devid);
                if j.moving().contains(area) {
                    let read = super::damage::read_after_change(store, j, &home, &paths, member);
                    if j.goes_back().is_some() {
                        // There is no other disk to copy a damaged file from.
                        super::pool_check::keep_problem(&store.journal, &home, read)?;
                    } else {
                        read?;
                    }
                } else {
                    // The owner is told what this check accepts.
                    super::damage::read_clean(&store.journal, &home, &paths, true, member)?;
                }
                self.scrubbed.insert(area.clone());
            }
            Step::Fence { folder } => {
                super::readiness::stop(folder)?;
                command(
                    "systemctl",
                    &["stop", &format!("enzimos-server-folder@{folder}.service")],
                )?;
            }
            Step::UnmountFolder { folder } => {
                command("umount", &[&folder_path(j, folder)?.0])?;
            }
            Step::UnmountArea { area } => {
                super::guard::verified_unmount_opt(&area_path(j, area)?, Some(area), None)?;
                close_home(j, area)?;
            }
            Step::RetireRecords { member: id } => {
                let Some(m) = self.retiring(member(j, id)?)? else {
                    return Ok(());
                };
                let disk = RecordDisk::open(m.clone())?;
                let expected = self
                    .fingerprints
                    .get(id)
                    .ok_or_else(|| invalid("missing retirement evidence"))?;
                disk.clear_slots(expected)?
            }
            Step::RemoveGroup { member: id } => {
                let Some(m) = self.retiring(member(j, id)?)? else {
                    return Ok(());
                };
                let vg = group(j, m);
                lvm_on(m, "vgchange", &["-an", &vg])?;
                require(group_present(j, m)?, "missing volume group")?;
                check_lvs(None, j, m, None)?;
                mutate_pv(m, "vgremove", &["--yes", &vg])?;
            }
            Step::Erase { member: id } => {
                let m = member(j, id)?;
                let path = format!("pools/{}/wipe-{}-{}", j.pool, j.id, id);
                // The first pass erases the partition table, so only the
                // receipt can name the disk after an interrupted wipe.
                let saved: Option<erase::Wipe> = if store.journal.exists(&path)? {
                    Some(store.journal.single(&path)?)
                } else {
                    None
                };
                let disk = if let Some(receipt) = &saved {
                    (!crate::storage::silent::gone(&receipt.disk.by_id))
                        .then(|| receipt.disk.clone())
                } else if let Some(current) = self.retiring(m)?
                    && RecordDisk::open(current.clone())?.slots_clear()?
                {
                    require(
                        locked(current) || !group_present(j, current)?,
                        "release changed",
                    )?;
                    super::crypto::close(current)?;
                    Some(current.disk.clone())
                } else {
                    None
                };
                let Some(disk) = disk else {
                    store.leave_out(j, m)?;
                    self.erased.insert(id.clone());
                    return Ok(());
                };
                erase::resume_wipe(&disk, [&m.records_guid, &m.data_guid], saved, |receipt| {
                    store.journal.replace(&path, receipt)
                })?;
                super::failpoint("erase-complete")?;
                self.erased.insert(id.clone());
            }
            _ => super::folders::apply(j, step)?,
        }
        Ok(())
    }
}

pub(super) fn no_device_errors(root: &str) -> Result<()> {
    let dir = std::fs::File::open(root).map_err(super::unavailable)?;
    require(
        !super::writers::recent::new_errors(&dir)?,
        "a disk of this storage reported errors",
    )
}

/// Reads everything, and returns what btrfs says about it. Fails when the
/// check did not get to its end.
pub(super) fn scrub_status(path: &str, readonly: bool) -> Result<String> {
    let mut args = vec!["scrub", "start", "-B"];
    if readonly {
        args.push("-r");
    }
    let out = std::process::Command::new("btrfs")
        .args(args)
        .arg(path)
        .env("LC_ALL", "C")
        .output()
        .map_err(super::unavailable)?;
    // 3 stands for a finished scrub that found errors it can't correct. With
    // any other code the status can be that of an earlier scrub.
    require(
        matches!(out.status.code(), Some(0 | 3)),
        "The files could not be checked. Check that all disks are connected.",
    )?;
    command("btrfs", &["scrub", "status", path])
}

/// The devices of a mounted Btrfs file system.
pub(super) fn btrfs_devices(uuid: &str) -> Result<Vec<String>> {
    let found = std::fs::read_dir(format!("/sys/fs/btrfs/{uuid}/devices"));
    found
        .map_err(super::unavailable)?
        .map(|d| {
            let name = d.map_err(super::unavailable)?.file_name();
            Ok(format!("/dev/{}", name.to_string_lossy()))
        })
        .collect()
}

/// How much of a running check is done.
pub(super) fn scrub_percent(path: &str) -> Option<u8> {
    percent_of(&command("btrfs", &["scrub", "status", path]).ok()?)
}

fn percent_of(status: &str) -> Option<u8> {
    let mut lines = status.lines().filter_map(|line| line.split_once(':'));
    lines.find(|(k, v)| k.trim() == "Status" && v.trim() == "running")?;
    let (_, done) = lines.find(|(k, _)| k.trim() == "Bytes scrubbed")?;
    let (_, percent) = done.trim().strip_suffix("%)")?.rsplit_once('(')?;
    let percent = percent.parse::<f64>().ok()?;
    (0.0..=100.0).contains(&percent).then_some(percent as u8)
}

fn scrubbed<'a>(status: &'a str, key: &str) -> Option<&'a str> {
    status
        .lines()
        .filter_map(|line| line.split_once(':'))
        .find(|(k, _)| k.trim() == key)
        .map(|(_, v)| v.trim())
}

pub(super) fn every_block_has_a_copy(status: &str) -> bool {
    scrubbed(status, "Status") == Some("finished")
        && scrubbed(status, "Uncorrectable") == Some("0")
        && scrubbed(status, "Unverified") == Some("0")
}

/// How many damaged blocks no copy could repair. Counts every copy.
pub(super) fn uncorrectable(status: &str) -> u64 {
    let n = scrubbed(status, "Uncorrectable").and_then(|n| n.parse().ok());
    n.unwrap_or(u64::MAX)
}

pub(super) fn clean_scrub(text: &str) -> bool {
    let values = |key: &str| {
        text.lines()
            .filter_map(|line| line.split_once(':'))
            .filter(|(k, _)| k.trim() == key)
            .map(|(_, v)| v.trim().to_owned())
            .collect::<Vec<_>>()
    };
    let [errors] = &values("Error summary")[..] else {
        return false;
    };
    // btrfs writes its spare superblocks without a barrier, so a power cut can
    // leave them one commit behind. Its next commit rewrites them.
    let only_spares = errors
        .strip_prefix("super=")
        .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
    values("Status") == ["finished"] && (errors == "no errors found" || only_spares)
}

impl Store {
    /// Whether every disk of the pool can be erased, before anything is closed.
    pub(super) fn check_erasable(
        &self,
        base: &super::Revision,
        layout: &super::Layout,
    ) -> Result<()> {
        let job = Job {
            id: String::new(),
            pool: base.pool.clone(),
            base: Some(base.clone()),
            layout: layout.clone(),
            operation: SmartOperation::SmartPoolDestroy,
            plan_digest: String::new(),
            steps: vec![],
        };
        self.check_members(&job).map(drop)
    }

    fn check_members(&self, j: &Job) -> Result<Vec<RecordDisk>> {
        let kept = super::expand::pending(self, &j.pool)?;
        let history = self.history(&j.pool)?;
        let mut disks = Vec::new();
        for member in &j.layout.members {
            let disk = RecordDisk::open(member.clone())?;
            require(
                super::assembly::inspect(&history, &disk)?.state == super::MemberState::Current,
                "member no longer current",
            )?;
            require(group_present(j, member)?, "enrolled VG missing")?;
            check_lvs(Some(self), j, member, kept.as_ref())?;
            disks.push(disk);
        }
        Ok(disks)
    }

    /// Resume only an enrolled job. No caller-supplied steps are accepted.
    pub fn resume_linux(&mut self, pool: &str) -> Result<()> {
        self.journal.still()?;
        self.follow_decision(pool)?;
        let j = self
            .pending_job(pool)?
            .ok_or_else(|| invalid("no active job"))?;
        let result = self.drive_linux(pool, &j);
        if result.is_err() && j.recoverable() && self.history(pool)?.preparing() {
            self.assemble(pool, &[])?;
        }
        if result.is_err()
            && matches!(
                j.operation,
                SmartOperation::SmartPoolScrub | SmartOperation::SmartFolderPurgeDeleted
            )
            && self.pending_job(pool)?.as_ref() == Some(&j)
        {
            self.defer_maintenance(&j)?;
        }
        result
    }
    fn drive_linux(&mut self, pool: &str, job: &Job) -> Result<()> {
        let j = job.clone();
        if j.recoverable() && self.history(pool)?.decided_job(&j) {
            // The data change already committed. Replay any outstanding record
            // writes and sync the current survivors, even after adjudication.
            self.activate(pool, false)?;
            let h = self.history(pool)?;
            require(h.settled() && h.decided_job(&j), "unfinished data decision")?;
            for m in h.head.ok_or_else(|| invalid("missing head"))?.required {
                RecordDisk::open(m)?.sync()?;
            }
            return self.end_job(&j);
        }
        if j.operation == SmartOperation::SmartFastDiscard {
            return self.discard_fast(
                &j,
                &mut Linux {
                    fingerprints: Default::default(),
                    erased: Default::default(),
                    moved: Default::default(),
                    scrubbed: Default::default(),
                },
            );
        }
        if matches!(
            j.operation,
            SmartOperation::SmartPoolAreaCreate | SmartOperation::SmartPoolDiskAdd
        ) {
            self.run_allocation(&j, None)?;
            self.activate(pool, false)?;
            return Ok(());
        }
        if matches!(
            j.operation,
            SmartOperation::SmartPoolDiskRemove
                | SmartOperation::SmartPoolDiskReplace
                | SmartOperation::SmartPoolDiskRejoin
        ) {
            return self.run_topology(
                &j,
                &mut Linux {
                    fingerprints: Default::default(),
                    erased: Default::default(),
                    moved: Default::default(),
                    scrubbed: Default::default(),
                },
            );
        }
        if j.operation != SmartOperation::SmartPoolDestroy {
            require(
                j.layout.writers_active.is_none()
                    || !matches!(
                        j.operation,
                        SmartOperation::SmartPoolScrub | SmartOperation::SmartFolderPurgeDeleted
                    ),
                super::backend::writers_refusal(pool),
            )?;
            self.activate(pool, false)?;
            if matches!(
                j.operation,
                SmartOperation::SmartPoolScrub | SmartOperation::SmartFolderPurgeDeleted
            ) {
                super::activation::writable(pool, &j.layout)?;
            }
        }
        self.drive_mounted(j)
    }

    /// The caller has either pinned an idle, authorized writer cohort or
    /// verified the returning replicas and mounted them privately for replay.
    pub(super) fn drive_writer_growth(&mut self, job: Job) -> Result<()> {
        let area = super::writers::growth_target_area(&job)
            .ok_or_else(|| invalid("missing growth target area"))?;
        require(
            job.operation == SmartOperation::SmartPoolGrow
                && (!job.layout.active_writer_home_ids().is_empty()
                    || super::pool_shared(&job.pool))
                && !job.layout.home_degraded(&area)
                && self.pending_job(&job.pool)?.as_ref() == Some(&job),
            "not a live writer growth job",
        )?;
        self.check_loss(&job.pool)?;
        let root = super::activation::path(&job.pool, &area);
        require(
            mounted(&root, &area, 5)? && super::activation::option(&root, "rw")?,
            "growth mount is not writable",
        )?;
        self.drive_mounted(job)
    }

    pub(super) fn drive_mounted(&mut self, j: Job) -> Result<()> {
        let pool = j.pool.as_str();
        let history = self.history(pool)?;
        let mut fingerprints = std::collections::BTreeMap::new();
        let evidence = |m: &Member| format!("pools/{pool}/{}-{}", j.id, m.records_guid);
        if !history.destroyed {
            // Validate every member before the irreversible tombstone,
            // including the inactive slot on each disk.
            let disks = self.check_members(&j)?;
            if j.operation == SmartOperation::SmartPoolDestroy {
                for (member, disk) in j.layout.members.iter().zip(&disks) {
                    self.journal
                        .replace(&evidence(member), &disk.fingerprints()?)?;
                }
            }
        }
        if j.operation == SmartOperation::SmartPoolDestroy {
            for m in &j.layout.members {
                fingerprints.insert(m.records_guid.clone(), self.journal.single(&evidence(m))?);
            }
        }
        if history.tip() == j.base.as_ref()
            && let Some(a) = j.interrupted_area()
        {
            if a.preset == enzimos_server_protocol::SmartPreset::Fast {
                return self.retire_lost_fast_job(&j);
            }
            let v = super::activation::probe_growth(pool, &j.layout, a, Some(&j))?;
            require(
                v.status.readable && (!a.striped() || v.status.writable),
                "no readable recovery map",
            )?;
            let result = super::activation::isolated(pool, &[&a.fs_uuid], || {
                let path = area_path(&j, &a.fs_uuid)?;
                v.mount("rw,degraded,nodev,nosuid,noexec,subvolid=5", &path)?;
                let result = self.finish_linux(&j, fingerprints);
                command("umount", &[&path])?;
                result
            });
            self.activate(pool, false)?;
            return result;
        }
        self.finish_linux(&j, fingerprints)
    }

    fn finish_linux(
        &mut self,
        job: &Job,
        fingerprints: std::collections::BTreeMap<String, Vec<String>>,
    ) -> Result<()> {
        let j = job.clone();
        let pool = &j.pool;
        let history = self.history(pool)?;
        let mut provider = Linux {
            fingerprints,
            erased: Default::default(),
            moved: Default::default(),
            scrubbed: std::mem::take(&mut self.scrubbed),
        };
        match j.operation {
            SmartOperation::SmartPoolGrow => {
                if history.tip() == j.base.as_ref() {
                    self.execute(&j, &mut provider)?;
                }
                let mut next = j.layout.clone();
                for step in &j.steps {
                    if let Step::Extend {
                        member, area, to, ..
                    } = step
                    {
                        let home = next
                            .areas
                            .iter_mut()
                            .find(|a| &a.fs_uuid == area)
                            .ok_or_else(|| invalid("growth lost area"))?;
                        home.devices
                            .get_mut(member)
                            .ok_or_else(|| invalid("growth lost binding"))?
                            .bytes = *to;
                        if home.striped() {
                            // Reserve the same size for the replacement. The absent
                            // device keeps its old Btrfs size until it is rebuilt.
                            for lost in &next.retired {
                                if let Some(d) = home.devices.get_mut(&lost.records_guid) {
                                    d.bytes = *to;
                                }
                            }
                        }
                    }
                }
                let disks = next
                    .members
                    .iter()
                    .cloned()
                    .map(RecordDisk::open)
                    .collect::<Result<Vec<_>>>()?;
                self.finish_folder(&j, &next, &disks)
            }
            SmartOperation::SmartPoolReassignOwners => {
                if history.tip() == j.base.as_ref() {
                    self.check_owner_principal(&j)?;
                    self.execute(&j, &mut provider)?;
                }
                let disks = j
                    .layout
                    .members
                    .iter()
                    .cloned()
                    .map(RecordDisk::open)
                    .collect::<Result<Vec<_>>>()?;
                self.finish_folder(&j, &j.layout, &disks)
            }
            SmartOperation::SmartPoolScrub => self.run_scrub(&j, &mut provider),
            SmartOperation::SmartPoolDestroy => self.run_destroy(&j, &mut provider),
            SmartOperation::SmartFolderPresetSet
            | SmartOperation::SmartFolderAcceptConversion
            | SmartOperation::SmartFolderRestoreRetained
            | SmartOperation::SmartFolderSnapshot
            | SmartOperation::SmartFolderCreate
            | SmartOperation::SmartFolderDelete
            | SmartOperation::SmartFolderRestoreDeleted
            | SmartOperation::SmartFolderPurgeDeleted => self.run_folder(&j, &mut provider),
            _ => Err(invalid("unsupported job")),
        }
    }
}

#[test]
fn scrub_status_must_be_unambiguous() {
    let ok = "Status: finished\nError summary: no errors found\n";
    assert!(clean_scrub(ok));
    assert!(!clean_scrub(&format!("{ok}Status: running")));
    assert!(!clean_scrub("Status: finished\nError summary: csum=1"));
    assert!(clean_scrub("Status: finished\nError summary: super=2"));
    assert!(!clean_scrub(
        "Status: finished\nError summary: super=2 csum=1"
    ));
}

#[cfg(test)]
pub(super) mod fixture {
    use std::{cell::RefCell, collections::VecDeque};
    struct Script {
        responses: VecDeque<String>,
        calls: Vec<Vec<String>>,
    }
    thread_local! {
        static SCRIPT: RefCell<Option<Script>> = const { RefCell::new(None) };
    }
    pub(in super::super) fn with_pvs(row: String, f: impl FnOnce()) {
        SCRIPT.set(Some(Script {
            responses: [row].into(),
            calls: vec![],
        }));
        f();
        let script = SCRIPT.take().unwrap();
        assert_eq!(script.calls.len(), 1);
        assert_eq!(script.calls[0][0], "pvs");
    }
    pub(in super::super) fn without_commands(f: impl FnOnce()) {
        SCRIPT.set(Some(Script {
            responses: VecDeque::new(),
            calls: vec![],
        }));
        f();
        assert!(SCRIPT.take().unwrap().calls.is_empty());
    }
    pub(super) fn invoke(program: &str, args: &[&str]) -> Option<String> {
        SCRIPT.with_borrow_mut(|s| {
            let script = s.as_mut()?;
            script.calls.push(
                std::iter::once(program)
                    .chain(args.iter().copied())
                    .map(str::to_owned)
                    .collect(),
            );
            Some(
                script
                    .responses
                    .pop_front()
                    .expect("unexpected provider invocation"),
            )
        })
    }
    #[test]
    fn report_checks_one_scoped_physical_volume_and_its_group() {
        let m = super::super::tests::member(1);
        let group = "ezpoold00000000000000000000000000000001";
        let row = format!(
            "{}|{}|{}|1|512|37|enz_vg|0|local",
            m.pv_uuid, group, m.vg_uuid
        );
        let cases = [
            row.clone(),
            row.replace(&m.vg_uuid, "foreign"),
            row.replace("|1|", "|2|"),
            row.replace("|0|", "|1|"),
            row.replace("|local", "|"),
            format!("{row}\n{row}"),
        ];
        let count = cases.len();
        SCRIPT.set(Some(Script {
            responses: cases.into(),
            calls: vec![],
        }));
        let report = || super::super::provision::report("pool", &m);
        assert_eq!(report().unwrap(), (m.vg_uuid.clone(), 37));
        for _ in 1..count {
            assert!(report().is_err());
        }
        let script = SCRIPT.take().unwrap();
        assert_eq!(script.calls.len(), count);
        for call in script.calls {
            assert_eq!(
                call,
                [
                    "pvs",
                    "--devices",
                    "/dev/disk/by-partuuid/10000000-0000-0000-0000-000000000001",
                    "--noheadings",
                    "--config",
                    "report/binary_values_as_numeric=1",
                    "--separator",
                    "|",
                    "-o",
                    "pv_uuid,vg_name,vg_uuid,pv_count,vg_extent_count,vg_free_count,vg_tags,vg_autoactivation,vg_systemid",
                    "/dev/disk/by-partuuid/10000000-0000-0000-0000-000000000001"
                ]
            );
        }
    }

    #[test]
    fn only_a_closed_part_tagged_for_the_same_mirror_can_be_left_out() {
        let part = |name, tags: &str, open: &str| {
            super::unused_mirror_part(
                "0123456789abcdef",
                name,
                tags,
                open.is_empty(),
                "linear",
                "uuid",
            )
            .is_some()
        };
        let name = "fm0123456789ab";
        let tags = "enz_lv,ezfm-0123456789ab";
        assert!(part(name, tags, ""));
        let marked = format!("{tags},ezformer-0123456789abcdef-uuid");
        let proof = |tags: &str, uuid: &str| {
            super::unused_mirror_part("0123456789abcdef", name, tags, true, "linear", uuid)
        };
        assert_eq!(proof(tags, "uuid"), Some(super::MirrorPart::Unmarked));
        assert_eq!(proof(&marked, "uuid"), Some(super::MirrorPart::Superseded));
        assert_eq!(proof(&marked, "different"), None);
        let old = "ezfmr-0123456789ab";
        let attempt = format!("{old}-{}", "a".repeat(32));
        assert!(part(name, &format!("{old},enz_lv"), ""));
        assert!(part(name, &format!("{attempt},enz_lv"), ""));
        assert!(!super::replacement_attempt(old, &name[2..]));
        assert!(super::replacement_attempt(&attempt, &name[2..]));
        assert!(!super::replacement_attempt(&attempt, "0123456789ac"));
        assert!(!part(name, tags, "open"));
        assert!(!part(name, "ezfm-0123456789ab", ""));
        assert!(!part(name, "enz_lv,ezfm-0123456789ab,other", ""));
        assert!(!part(name, "enz_lv,ezfm-0123456789ac", ""));
        assert!(!part("fm0123456789ac", tags, ""));
    }

    #[test]
    fn expected_member_lvs_includes_spanned_parity_extra_tiers() {
        use super::super::policy::{DiskScope, LayoutPolicy, MediaFilter, Recipe};
        use super::super::records::{
            ParityMember, ParitySet, ParitySetState, ParityTier, TierKind,
        };
        let pm = |guid: &str| ParityMember {
            absent: Default::default(),
            member_guid: guid.into(),
            lv_uuid: format!("lv-{guid}"),
            dm_uuid: format!("dm-{guid}"),
            provided_data_sectors: 1024,
            sector_size: 4096,
            tag_size: 4,
            journal_size: 0,
            verified: true,
        };
        let layout = super::super::Layout {
            local: Default::default(),
            name: "smart".into(),
            members: vec![],
            areas: vec![],
            folders: vec![],
            writers_active: None,
            active_writer_homes: Default::default(),
            retired: vec![],
            parity_sets: vec![ParitySet {
                home_id: "home01".into(),
                fs_uuid: "10000000-0000-0000-0000-000000000009".into(),
                md_uuid: "00000000:00000000:00000000:00000001".into(),
                data_offset_sectors: 4096,
                chunk_bytes: 131072,
                member_bytes: 512 << 20,
                state: ParitySetState::Ready,
                ready: None,
                marks: None,
                policy: LayoutPolicy {
                    recipe: Recipe::Parity { p: 1 },
                    media: MediaFilter::Any,
                    scope: DiskScope::Auto,
                    cache: None,
                },
                members: vec![pm("m1"), pm("m2"), pm("m3"), pm("m4")],
                extra_tiers: vec![ParityTier {
                    tier_index: 1,
                    kind: TierKind::Raid1Mirror,
                    md_uuid: "00000000:00000000:00000000:00000002".into(),
                    devid: 2,
                    data_offset_sectors: 4096,
                    chunk_bytes: 0,
                    member_bytes: 2048 << 20,
                    state: ParitySetState::Ready,
                    members: vec![pm("m3"), pm("m4")],
                }],
            }],
            fast_mirrors: vec![],
            cache_attachments: vec![],
        };
        let m1_lvs = super::expected_member_lvs(&layout, "m1");
        assert!(m1_lvs.contains(&super::super::parity::parity_lv_name("home01")));
        assert!(!m1_lvs.contains(&super::super::parity::span::tier_lv_name("home01", 1)));

        let m3_lvs = super::expected_member_lvs(&layout, "m3");
        assert!(m3_lvs.contains(&super::super::parity::parity_lv_name("home01")));
        assert!(m3_lvs.contains(&super::super::parity::span::tier_lv_name("home01", 1)));
    }
}
