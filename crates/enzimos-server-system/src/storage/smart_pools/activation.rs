//! Reconcile records before activating the verified one-PV groups.
//! Area mounts are private. Publication needs separate per-folder checks.
use super::linux::{command, lvm_on, mounted};
use super::provision::{report, vg};
use super::{
    Area, Assembly, Layout, Member, RecordDisk, Result, Store, invalid, require, unavailable,
};
use crate::storage::silent::gone;
use enzimos_server_protocol::SmartArea;
use std::collections::{BTreeMap, BTreeSet};
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::time::Duration;

fn inventory(text: &str, members: &[Member]) -> Result<()> {
    let mut ids = BTreeMap::<String, BTreeSet<String>>::new();
    for row in text.lines() {
        let mut f = row.split_ascii_whitespace();
        let path = f.next().ok_or_else(|| invalid("missing block path"))?;
        for id in f {
            ids.entry(id.to_ascii_lowercase())
                .or_default()
                .insert(path.to_owned());
        }
    }
    for m in members {
        for id in [&m.records_guid, &m.data_guid, &m.pv_uuid]
            .into_iter()
            .chain(m.luks.iter().map(|c| &c.uuid))
        {
            require(
                ids.get(&id.to_ascii_lowercase())
                    .is_none_or(|paths| paths.len() == 1),
                "duplicate partition or physical volume",
            )?;
        }
    }
    Ok(())
}

const LEAVING: Duration = Duration::from_secs(2);

pub(super) fn check_inventory(members: &[Member]) -> Result<()> {
    if members.is_empty() {
        return Ok(());
    }
    inventory(
        &command("lsblk", &["-rpn", "-o", "PATH,PARTUUID,UUID"])?,
        members,
    )
}

pub fn path(pool: &str, area: &str) -> String {
    format!("/run/enzimos-server/pools/{pool}/a{area}")
}
/// The area whose root is mounted here. Parity folders have other names.
pub(super) fn area_at(path: &str) -> Option<&str> {
    path.rsplit('/').next()?.strip_prefix('a')
}
pub(super) fn private_dir(name: &str) -> Result<()> {
    open_private(name).map(drop)
}

fn open_private(name: &str) -> Result<std::fs::File> {
    let root = crate::safe_fs::open_dir(Path::new("/run")).map_err(unavailable)?;
    let relative = Path::new(name).strip_prefix("/run").map_err(invalid)?;
    let dir = crate::safe_fs::ensure_dirs(&root, relative, 0o700).map_err(unavailable)?;
    let dir = std::fs::File::from(dir);
    let meta = dir.metadata().map_err(unavailable)?;
    require(
        meta.uid() == 0 && meta.mode() & 0o077 == 0,
        "pool mountpoint is not private",
    )?;
    Ok(dir)
}

fn device(path: &Path) -> std::io::Result<u64> {
    Ok(std::fs::metadata(path)?.dev())
}

/// Whether the open folder `dir` takes files. Never touches the root of
/// something mounted at `path`.
fn accept_files(dir: &std::fs::File, path: &Path, accept: bool) -> std::io::Result<()> {
    use rustix::fs::{IFlags, ioctl_getflags, ioctl_setflags};
    if Some(dir.metadata()?.dev()) != path.parent().and_then(|p| device(p).ok()) {
        return Ok(());
    }
    let mut flags = ioctl_getflags(dir)?;
    flags.set(IFlags::IMMUTABLE, !accept);
    Ok(ioctl_setflags(dir, flags)?)
}

/// The folder a home is mounted on. Without the home it takes no files, because
/// they would only be kept in memory.
pub(super) fn mount_point(name: &str) -> Result<()> {
    static REFUSED: std::sync::Once = std::sync::Once::new();
    let path = Path::new(name);
    let parent = path.parent().ok_or_else(|| invalid("bad mount point"))?;
    if device(path).ok() == device(parent).ok()
        && let Err(e) = std::fs::remove_dir(path)
        && e.kind() == std::io::ErrorKind::DirectoryNotEmpty
    {
        keep_stray(path)?;
    }
    if let Err(e) = accept_files(&open_private(name)?, path, false) {
        REFUSED.call_once(|| tracing::warn!(name, %e, "closed folders can't be made read-only"));
    }
    Ok(())
}

/// Removes the empty folder of a home that is gone.
pub(super) fn remove_mount_point(path: &Path) {
    let Ok(dir) = std::fs::File::open(path) else {
        return;
    };
    let _ = accept_files(&dir, path, true);
    if std::fs::remove_dir(path).is_err() {
        let _ = accept_files(&dir, path, false);
    }
}

const STRAY: &str = "/run/enzimos-server/stray";

/// Files written while the home was closed may be the only copy.
fn keep_stray(from: &Path) -> Result<()> {
    let base = from
        .strip_prefix("/run/enzimos-server/pools")
        .map_err(invalid)?;
    let into = Path::new(STRAY).join(base);
    let into = format!("{}-{}", into.display(), super::nonce()?);
    let kept = Path::new(&into).parent().unwrap_or(Path::new(STRAY));
    private_dir(&kept.to_string_lossy())?;
    std::fs::rename(from, &into).map_err(unavailable)?;
    tracing::warn!(from = %from.display(), into, "kept files that were saved while the storage was closed");
    Ok(())
}

/// Where such files of this pool are now.
pub(super) fn stray(pool: &str) -> Vec<String> {
    std::fs::read_dir(format!("{STRAY}/{pool}"))
        .into_iter()
        .flatten()
        .filter_map(|entry| Some(entry.ok()?.path().to_string_lossy().into_owned()))
        .collect()
}

pub(super) fn lv_path(pool: &str, m: &Member, area: &str) -> String {
    format!("/dev/{}/a{area}", vg(pool, m))
}

pub(super) struct Super {
    /// Zero marks the target of a btrfs replace that is still copying.
    pub(super) devid: u64,
    pub(super) uuid: String,
    pub(super) generation: u64,
}

pub(super) fn super_identity(out: &str, area: &str) -> Result<(u64, String)> {
    let found = read_super(out, area)?;
    require(found.devid > 0, "wrong btrfs device")?;
    Ok((found.devid, found.uuid))
}

/// Accepts the target of an unfinished replace too. Only the relocation that
/// recorded that target may use it.
pub(super) fn read_super(out: &str, area: &str) -> Result<Super> {
    require(
        super::super::superblock_verified(out),
        "unverified btrfs superblock",
    )?;
    let field = |key: &str| -> Result<&str> {
        let mut matches = out.lines().filter_map(|line| {
            let mut f = line.split_whitespace();
            if f.next() == Some(key) {
                f.next()
            } else {
                None
            }
        });
        let value = matches
            .next()
            .ok_or_else(|| invalid(format!("missing {key}")))?;
        require(matches.next().is_none(), "ambiguous superblock")?;
        Ok(value)
    };
    let uuid = field("dev_item.uuid")?;
    require(
        field("fsid")? == area && super::records::guid(uuid),
        "wrong btrfs device",
    )?;
    Ok(Super {
        devid: field("dev_item.devid")?.parse().map_err(invalid)?,
        uuid: uuid.to_owned(),
        generation: field("generation")?.parse().map_err(invalid)?,
    })
}

pub(super) struct VerifiedArea {
    // Only for the space assessment in this same locked probe.
    pub free_extents: BTreeMap<String, u64>,
    pub(super) paths: Vec<String>,
    pub tree: String,
    pub source: String,
    pub bindings: BTreeMap<String, super::records::Device>,
    pub status: SmartArea,
    pub devices: BTreeMap<u64, String>,
}

impl VerifiedArea {
    pub(super) fn require_complete(&self, a: &Area) -> Result<()> {
        if a.striped() {
            return require(
                self.status.readable && self.devices.len() == a.legs.len(),
                "unverified striped area",
            );
        }
        super::health::parse(&self.tree).map_err(|e| match e.0 {
            "smart-record-invalid" => {
                invalid(format!("the server misread the chunk list: {}", e.1))
            }
            _ => e,
        })?;
        require(
            self.status.readable && self.devices.len() == a.legs.len(),
            "unreadable area",
        )
    }

    // When LVM activates on a cold boot udev may not have registered
    // sibling devices yet. Pass only the verified live legs to btrfs.
    pub(super) fn mount(&self, options: &str, dir: &str) -> Result<()> {
        require(
            self.status.readable && !self.paths.is_empty(),
            "unreadable area",
        )?;
        // A clearing or a change of layout that a power cut interrupted must not
        // go on by itself.
        let mut opts = format!("{options},skip_balance");
        for path in &self.paths {
            require(!path.contains(','), "invalid leg path")?;
            opts.push_str(",device=");
            opts.push_str(path);
        }
        command("mount", &["-t", "btrfs", "-o", &opts, &self.source, dir])?;
        Ok(())
    }
}

pub(super) use super::parity::session::unresolved as parity_unresolved_scrub;

/// The root of this area if it is mounted, by filesystem identity.
fn mounted_area(pool: &str, a: &Area) -> Option<std::fs::File> {
    let root = std::fs::File::open(path(pool, &a.fs_uuid)).ok()?;
    let info = super::writers::recent::fs_info(&root).ok()?;
    (super::journal::uuid_bytes(&a.fs_uuid).ok()? == info.fsid).then_some(root)
}

/// Query only a mounted filesystem with the recorded identity. An offline
/// tree is verified separately by probe before mounting for recovery.
pub(super) fn striped_readable(pool: &str, a: &Area, present: &BTreeSet<String>) -> bool {
    let Some(root) = mounted_area(pool, a) else {
        return false;
    };
    let Ok(tree) = super::writers::extents::chunks(&root) else {
        return false;
    };
    let devices = a
        .devices
        .iter()
        .map(|(m, d)| (d.devid, m.clone()))
        .collect();
    super::health::assess(a, &tree, &devices, present, false).readable
}

pub(super) fn verify_lv(m: &Member, lv: &str) -> Result<()> {
    let text = lvm_on(
        m,
        "lvs",
        &[
            "--noheadings",
            "--separator",
            "|",
            "-o",
            "vg_uuid,lv_tags,segtype",
            lv,
        ],
    )?;
    require(
        !text.trim().is_empty()
            && text.lines().all(|l| {
                let f: Vec<&str> = l.split('|').map(str::trim).collect();
                f.len() == 3
                    && f[0] == m.vg_uuid.as_str()
                    && f[1].split(',').any(|t| t == "enz_lv")
                    && f[2] == "linear"
            }),
        "unexpected LV binding",
    )
}

/// Each leg has its own one-disk volume group. Read them together so a
/// seek on one disk doesn't delay the next. Keep the recorded order for
/// choosing the mount source and bound the number of concurrent commands.
pub(super) fn read_legs<T: Send>(
    area: &Area,
    read: impl Fn(&String) -> Result<T> + Sync,
) -> Result<Vec<T>> {
    let mut values = Vec::with_capacity(area.legs.len());
    for batch in area.legs.chunks(4) {
        std::thread::scope(|scope| {
            let mut workers = Vec::new();
            for id in &batch[1..] {
                workers.push(
                    std::thread::Builder::new()
                        .spawn_scoped(scope, || read(id))
                        .map_err(unavailable)?,
                );
            }
            values.push(read(&batch[0])?);
            for worker in workers {
                values.push(
                    worker
                        .join()
                        .map_err(|_| unavailable("area leg not read"))??,
                );
            }
            Ok(())
        })?;
    }
    Ok(values)
}

pub(super) fn probe(pool: &str, layout: &Layout, a: &Area) -> Result<VerifiedArea> {
    probe_growth(pool, layout, a, None)
}

impl Store {
    /// The same for someone who can keep the storage of all pools waiting.
    pub(super) fn probe(&self, pool: &str, layout: &Layout, a: &Area) -> Result<VerifiedArea> {
        let (id, layout, area) = (pool.to_owned(), layout.clone(), a.clone());
        self.journal
            .ask(&format!("area {pool} {}", a.fs_uuid), move || {
                probe(&id, &layout, &area)
            })
    }
}

pub(super) fn probe_growth(
    pool: &str,
    layout: &Layout,
    a: &Area,
    job: Option<&super::jobs::Job>,
) -> Result<VerifiedArea> {
    let growing = job.filter(|j| {
        a.striped() && super::writers::growth_target_area(j).as_deref() == Some(&a.fs_uuid)
    });
    let mut free_extents = BTreeMap::new();
    let mut sizes = BTreeMap::new();
    let mut bindings = BTreeMap::new();
    let mut devices = BTreeMap::new();
    let mut seen = BTreeSet::new();
    let mut paths = Vec::new();
    let legs = read_legs(a, |id| {
        if layout.lost(id) {
            return Ok(None);
        }
        let m = layout
            .members
            .iter()
            .find(|m| &m.records_guid == id)
            .ok_or_else(|| invalid("degraded area needs a verified missing-device map"))?;
        let (_, free) = report(pool, m)?;
        let lv = lv_path(pool, m, &a.fs_uuid);
        verify_lv(m, &lv)?;
        let sb = command("btrfs", &["inspect-internal", "dump-super", &lv])?;
        let (devid, uuid) = super_identity(&sb, &a.fs_uuid)?;
        let bytes = command("blockdev", &["--getsize64", &lv])?
            .trim()
            .parse()
            .map_err(invalid)?;
        Ok(Some((lv, sb, devid, uuid, bytes, free)))
    })?;
    for (id, leg) in a.legs.iter().zip(legs) {
        let Some((lv, sb, devid, uuid, bytes, free)) = leg else {
            let lost = layout
                .members
                .iter()
                .chain(&layout.retired)
                .find(|m| &m.records_guid == id)
                .ok_or_else(|| invalid("missing retired leg"))?;
            require(
                !Path::new(&lv_path(pool, lost, &a.fs_uuid))
                    .try_exists()
                    .map_err(unavailable)?,
                "retired area leg is active",
            )?;
            let d = a
                .devices
                .get(id)
                .ok_or_else(|| invalid("missing retired leg binding"))?;
            require(
                devices.insert(d.devid, id.clone()).is_none() && seen.insert(d.uuid.clone()),
                "duplicate missing device",
            )?;
            if growing.is_some() && layout.retired.contains(lost) {
                // Check the absent stripes against their last recorded bounds.
                sizes.insert(d.devid, d.bytes);
            }
            bindings.insert(id.clone(), d.clone());
            continue;
        };
        free_extents.insert(id.clone(), free);
        let d = super::records::Device {
            devid,
            uuid: uuid.clone(),
            bytes,
        };
        if let Some(expected) = a.devices.get(id) {
            require(
                expected.devid == devid && expected.uuid == uuid && bytes >= expected.bytes,
                "unexpected filesystem leg",
            )?;
        }
        if let Some(j) = growing {
            let fs = super::growth::field(&sb, "dev_item.total_bytes")?;
            super::growth::verify_interrupted_size(j, pool, a, id, devid, bytes, fs)?;
            sizes.insert(devid, fs);
        }
        bindings.insert(id.clone(), d);
        require(
            seen.insert(uuid) && devices.insert(devid, id.clone()).is_none(),
            "duplicate filesystem device",
        )?;
        paths.push(lv);
    }
    let source = paths.first().ok_or_else(|| invalid("empty area"))?.clone();
    let tree = match mounted_area(pool, a) {
        Some(root) => super::writers::extents::chunks(&root)?,
        None => chunk_tree(paths.iter().map(String::as_str))?,
    };
    let present = layout
        .members
        .iter()
        .filter(|m| !layout.lost(&m.records_guid))
        .map(|m| m.records_guid.clone())
        .collect();
    require(
        growing.is_none() || sizes.len() == a.legs.len(),
        "missing resize leg",
    )?;
    let status =
        super::health::assess_sizes(a, &tree, &devices, &present, false, growing.map(|_| &sizes));
    Ok(VerifiedArea {
        free_extents,
        bindings,
        paths,
        tree,
        source,
        status,
        devices,
    })
}

/// The chunk tree of a file system, read from these parts of it. Left to look
/// for the parts itself, btrfs reads every disk of the server, and one that
/// doesn't answer would keep it waiting.
pub(super) fn chunk_tree<'a>(parts: impl Iterator<Item = &'a str>) -> Result<String> {
    let mut args = vec!["inspect-internal", "dump-tree", "--noscan", "-t", "chunk"];
    args.extend(parts);
    command("btrfs", &args)
}

/// With two of three disks left, btrfs would write new files only once unless
/// a chunk with two copies already exists.
fn keep_two_copies(root: &str) -> Result<()> {
    let chunks = command("btrfs", &["filesystem", "df", root])?;
    let has = |kind, profile| {
        chunks
            .lines()
            .any(|l| l.starts_with(&format!("{kind}, {profile}:")))
    };
    for (kind, convert) in [
        ("Data", "-dconvert=raid1,limit=1"),
        ("Metadata", "-mconvert=raid1,limit=1"),
    ] {
        if has(kind, "RAID1C3") && !has(kind, "RAID1") {
            command("btrfs", &["balance", "start", "-f", convert, root])?;
        }
    }
    Ok(())
}

impl Store {
    /// A failed probe leaves this pool offline. Never discover a pool by
    /// trying to activate untrusted devices or by guessing a VG name.
    pub fn reconcile(&mut self, pool: &str) -> Result<Assembly> {
        super::parity::session::answers(&self.journal, pool)?;
        let h = self.history(pool)?;
        if h.destroyed {
            return Ok(Assembly::Destroyed);
        }
        h.check_excluded()?;
        if h.preparing() {
            self.assemble(pool, &[])?;
        }
        if let Some((revision, layout)) = self.without_missing(pool)? {
            return Ok(Assembly::Ready { revision, layout });
        }
        self.check_loss(pool)?;
        let mut devices = Vec::new();
        if let Some(head) = h.head {
            check_inventory(&head.required)?;
            check_inventory(&head.retired)?;
            for m in head.required.iter().chain(head.kept()) {
                if !gone(format!("/dev/disk/by-partuuid/{}", m.records_guid)) {
                    devices.push(RecordDisk::in_time(m.clone(), self.patience(), true, true)?);
                }
            }
        }
        // Those asleep start together.
        std::thread::scope(|s| {
            let reads: Vec<_> = devices.iter().map(|d| s.spawn(|| d.slot(0))).collect();
            reads.into_iter().try_for_each(|r| {
                r.join().map_err(|_| unavailable("records not read"))??;
                Ok(())
            })
        })?;
        let mut assembly = self.assemble(pool, &devices)?;
        if let Assembly::Ready { layout, .. } = &mut assembly {
            layout.complete(self.local(pool, BTreeSet::new())?);
        }
        Ok(assembly)
    }

    /// Reads the current pool records from the attached disks without taking
    /// the storage lock or changing any journal entry. It keeps nobody from
    /// writing them, so a failure proves nothing.
    pub(super) fn records_readable(&self, pool: &str) -> Result<()> {
        let h = self.history(pool)?;
        require(
            !h.destroyed && h.settled() && self.pending_job(pool)?.is_none(),
            "unsettled history",
        )?;
        let head = h.head.as_ref().ok_or_else(|| invalid("missing head"))?;
        let mut missing = super::absence::incident(&self.journal, pool)?;
        missing.retain(|g| head.required.iter().any(|m| m.records_guid == *g));
        for m in &head.required {
            if !super::absence::attached(m) {
                missing.insert(m.records_guid.clone());
            }
        }
        let members = if !missing.is_empty() && self.survivable(pool, &h)? {
            let stayed = head
                .required
                .iter()
                .any(|m| !missing.contains(&m.records_guid));
            let there = head.required.iter().filter(|m| {
                if stayed {
                    !missing.contains(&m.records_guid)
                } else {
                    super::absence::attached(m)
                }
            });
            self.current(&h, there, false)?
        } else {
            self.current(&h, head.required.iter(), false)?
        };
        self.resolution(pool, &members)?;
        Ok(())
    }

    /// A disk being pulled can fail its reads before the kernel removes it. Only
    /// then can the homes on the other disks be told apart.
    pub(super) fn verified_layout(&self, pool: &str) -> Result<Box<Layout>> {
        #[cfg(test)]
        assert_ne!(self.stop, Some("verify-layout"));
        self.layout_for_home(pool, None)
    }

    pub(super) fn layout_for_home(&self, pool: &str, home: Option<&str>) -> Result<Box<Layout>> {
        let start = std::time::Instant::now();
        loop {
            let e = match self.read_layout(pool, home) {
                Err(e) if !self.journal.rescue => e,
                result => return result,
            };
            if self.member_gone(pool)? {
                return self.read_layout(pool, home);
            }
            if e.0 != "storage-state-unavailable" || start.elapsed() > LEAVING {
                return Err(e);
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// The saves of all pools can wait for this, so a disk that doesn't answer
    /// ends it with an error that proves nothing.
    fn patience(&self) -> Option<Duration> {
        (!self.journal.rescue).then(|| self.journal.patience())
    }

    /// Asks all disks at once, so that those asleep start together.
    pub(super) fn current<'a>(
        &self,
        h: &super::store::History,
        members: impl Iterator<Item = &'a super::Member>,
        exclusive: bool,
    ) -> Result<Vec<RecordDisk>> {
        let patience = self.patience();
        // Whoever has the lock may claim them for a change.
        let exclusive = exclusive && !self.journal.looks();
        let read = |m: &super::Member| {
            let disk = RecordDisk::in_time(m.clone(), patience, false, exclusive)?;
            require(
                super::assembly::inspect(h, &disk)?.state == super::MemberState::Current,
                "a disk of the pool isn't current",
            )?;
            Ok(disk)
        };
        std::thread::scope(|s| {
            let reads: Vec<_> = members.map(|m| s.spawn(move || read(m))).collect();
            reads
                .into_iter()
                .map(|r| r.join().map_err(|_| unavailable("records not read"))?)
                .collect()
        })
    }

    fn read_layout(&self, pool: &str, home: Option<&str>) -> Result<Box<Layout>> {
        super::parity::session::answers(&self.journal, pool)?;
        let h = self.history(pool)?;
        h.check_excluded()?;
        require(
            !h.destroyed
                && h.settled()
                && self.pending_job(pool)?.is_none_or(|job| {
                    super::replacing(pool) && home.is_some_and(|a| job.permits_sibling(h.tip(), a))
                }),
            "unsettled history",
        )?;
        if !self.journal.rescue {
            if let Some((_, layout)) = self.without_missing(pool)? {
                return Ok(layout);
            }
            self.check_loss(pool)?;
        }
        let head = h.head.as_ref().ok_or_else(|| invalid("missing head"))?;
        check_inventory(&head.required)?;
        check_inventory(&head.retired)?;
        let members = self.current(&h, head.required.iter(), true)?;
        for m in head.kept() {
            if !gone(format!("/dev/disk/by-partuuid/{}", m.records_guid)) {
                let alone = !self.journal.looks();
                let disk = RecordDisk::in_time(m.clone(), self.patience(), false, alone)?;
                require(
                    super::assembly::inspect(&h, &disk)?.state == super::MemberState::Stale,
                    "retired member conflict",
                )?;
            }
        }
        let mut layout = Box::new(self.resolution(pool, &members)?.1);
        if !self.journal.rescue {
            layout.complete(self.local(pool, BTreeSet::new())?);
        }
        Ok(layout)
    }

    /// Rescue is pre-replay and read-only. It never mounts a folder or
    /// starts a consumer. A normal boot never promotes a rescue mount.
    pub fn activate(&mut self, pool: &str, rescue: bool) -> Result<Vec<SmartArea>> {
        self.activate_view(pool, rescue, false)
    }

    // Only a completed recovery can retire the read-only mounts it left
    // behind. Never promote a read-only mount during ordinary discovery.
    pub(super) fn after_repair(&mut self, pool: &str) -> Result<()> {
        self.unmount_readonly(pool)?;
        self.activate(pool, false)?;
        Ok(())
    }

    /// Close what an earlier isolation left mounted, so the disks are checked
    /// again before anything can be written.
    pub(super) fn unmount_readonly(&mut self, pool: &str) -> Result<()> {
        let layout = self.verified_layout(pool)?;
        for a in &layout.areas {
            let dir = path(pool, &a.fs_uuid);
            if !layout.home_closed(&a.fs_uuid)
                && mounted(&dir, &a.fs_uuid, 5)?
                && option(&dir, "ro")?
            {
                super::readiness::stop_pool(pool)?;
                command("umount", &[&dir])?;
            }
        }
        Ok(())
    }

    pub(super) fn activate_view(
        &mut self,
        pool: &str,
        rescue: bool,
        recovered: bool,
    ) -> Result<Vec<SmartArea>> {
        require(!recovered || rescue, "overlay requires rescue mode")?;
        require(self.journal.rescue == rescue, "wrong journal access mode")?;
        self.journal.still()?;
        if !rescue {
            // Block other threads while allowing the pool lease holder to retire writers.
            require(!super::pool_busy_for_others(pool), super::POOL_BUSY)?;
            self.check_pool_admitted(pool)?;
        }
        let mut growth = None;
        let mut layout = if rescue {
            self.verified_layout(pool)?
        } else {
            match self.reconcile(pool)? {
                Assembly::Ready { revision, layout } => {
                    let now = crate::storage::now();
                    let has_pending_job = self.has_active_job(pool).unwrap_or(true);
                    let snap = super::store::CachedLayoutSnapshot {
                        revision: revision.clone(),
                        layout: (*layout).clone(),
                        captured_at: now,
                        has_pending_job,
                    };
                    let _ = self
                        .journal
                        .replace(&format!("pools/{pool}/layout-cache"), &snap);
                    super::store::cache_layout_snapshot(
                        pool,
                        &revision,
                        &layout,
                        now,
                        has_pending_job,
                    );
                    layout
                }
                Assembly::Fenced(id) => {
                    let job = self
                        .pending_job(pool)?
                        .ok_or_else(|| invalid("missing job fence"))?;
                    require(
                        job.id == id
                            && job.operation
                                != enzimos_server_protocol::SmartOperation::SmartPoolDestroy,
                        "pool being destroyed",
                    )?;
                    // A reset may follow the record decision but precede
                    // end_job. Only the decided members may be activated.
                    let h = self.history(pool)?;
                    let head = h
                        .head
                        .as_ref()
                        .ok_or_else(|| invalid("missing decided job layout"))?;
                    let disks = head
                        .required
                        .iter()
                        .cloned()
                        .map(RecordDisk::preview)
                        .collect::<Result<Vec<_>>>()?;
                    let (revision, layout) = self.resolution(pool, &disks)?;
                    if job.base.as_ref() == Some(&revision) {
                        use enzimos_server_protocol::SmartOperation::*;
                        if matches!(
                            job.operation,
                            SmartPoolDiskReplace | SmartPoolDiskRemove | SmartPoolDiskRejoin
                        ) {
                            require(
                                job.layout == layout,
                                "relocation job does not match the decision",
                            )?;
                            let moving = job.moving();
                            for id in &moving {
                                super::readiness::stop_area_folders(pool, id)?;
                                protect(&path(pool, id), id)?;
                            }
                            super::crypto::open_members(&self.journal, pool, &layout.members)?;
                            if job.degraded_repair() {
                                super::topology::mount_maps(&job, true)?;
                            }
                            // The old layout cannot authorize a normal mount of
                            // a moving area. Only the relocation worker may
                            // choose its device map.
                            return self.activate_unmoved(pool, &layout, &moving);
                        }
                        if job.operation == SmartPoolGrow {
                            growth = Some(job);
                        }
                    }
                    Box::new(layout)
                }
                _ => return Err(invalid("pool is offline or fenced")),
            }
        };
        if !rescue {
            super::ssd_tier::use_up_loaded_mirrors(pool, &layout, &self.journal)?;
        }
        if !rescue {
            for ca in &layout.cache_attachments {
                super::ssd_tier::resume_held(pool, ca)?;
            }
            self.release_lost(pool, &layout)?;
        }
        let present: Vec<Member> = layout
            .members
            .iter()
            .filter(|m| !layout.local.missing.contains(&m.records_guid))
            .cloned()
            .collect();
        super::crypto::activate(&self.journal, pool, &present)?;
        if rescue {
            for m in &layout.members {
                for dev in [&m.connected_disk()?.by_id, &super::linux::pv(m)] {
                    require(
                        command("blockdev", &["--getro", dev])?.trim() == "1",
                        "rescue requires write-blocked originals",
                    )?;
                }
            }
        }
        if let Some(job) = super::cache_replace::pending(self, pool)? {
            require(
                !rescue && !recovered,
                "cache replacement requires normal recovery",
            )?;
            super::cache_replace::before_scan(self, pool, &layout, &job)?;
        }
        // Even without a detach record, a suspended target can block the LVM scan.
        // Remove it after CleanHandoff or fail closed.
        if !rescue {
            let cdjob_path = format!("pools/{pool}/cache-detach-job");
            let mut cdjob_opt = if self.journal.exists(&cdjob_path)? {
                self.journal
                    .single::<Option<super::ssd_tier::CacheDetachJob>>(&cdjob_path)?
            } else {
                None
            };
            let tip_now = self.history(pool).ok().and_then(|h| h.tip().cloned());
            let tip_gen = tip_now.as_ref().map(|t| t.generation).unwrap_or(0);
            let attachments_snap = layout.cache_attachments.clone();
            for ca in &attachments_snap {
                let dm_name = super::ssd_tier::cache_dm_name(pool, &ca.home_id);
                if !super::ssd_tier::dm_target_is_suspended(&dm_name)? {
                    continue;
                }
                super::ssd_tier::verify_dm_zero_holders(&dm_name)?;
                if matches!(
                    ca.ownership,
                    super::ssd_tier::CacheOwnership::CleanHandoff { .. }
                        | super::ssd_tier::CacheOwnership::Bypassed { .. }
                ) {
                    // Handoff already durable: remove directly without resuming.
                    command("dmsetup", &["remove", &dm_name])?;
                    continue;
                }
                // Attached/Draining suspended target: require FULL validated barrier (matching job if present,
                // live table binding, post-suspend clean barrier, real zero holders, AND origin health)!
                if let Some(ref cdjob) = cdjob_opt
                    && cdjob.home_id == ca.home_id
                {
                    require(
                        cdjob.attachment_generation == ca.attachment_generation
                            && cdjob.base_generation <= tip_gen,
                        "surviving suspended cache target job generation/base mismatch; fencing pool",
                    )?;
                }
                let (origin_dev, _u, _mnt) =
                    super::ssd_tier::resolve_cache_origin(pool, &ca.home_id, &layout)?;
                super::ssd_tier::verify_live_cache_table(pool, ca, &origin_dev)?;
                let st_out = command("dmsetup", &["status", &dm_name])?;
                let st = super::ssd_tier::parse_dm_cache_status(&st_out)?;
                st.verify_clean_handoff_barrier(ca.mode)?;
                super::ssd_tier::verify_origin_healthy(&origin_dev, ca.origin_sectors)?;

                // Commit CleanHandoff durably on record disks before removing the suspended target.
                let mut h_layout = layout.clone();
                if let Some(slot) = h_layout
                    .cache_attachments
                    .iter_mut()
                    .find(|c| c.home_id == ca.home_id)
                {
                    slot.ownership = super::ssd_tier::CacheOwnership::CleanHandoff {
                        attachment_generation: ca.attachment_generation,
                        origin_uuid: ca.origin_uuid.clone(),
                    };
                }
                let disks: Vec<RecordDisk> = h_layout
                    .members
                    .iter()
                    .cloned()
                    .map(RecordDisk::open)
                    .collect::<Result<Vec<_>>>()?;
                let hd = super::records::digest(
                    format!(
                        "pre-lvm-cache-handoff:{}:{}:{}",
                        pool, ca.home_id, ca.attachment_generation
                    )
                    .as_bytes(),
                );
                self.commit_layout(
                    pool,
                    tip_now.as_ref(),
                    enzimos_server_protocol::SmartOperation::SmartPoolGrow,
                    &hd,
                    &h_layout,
                    &disks,
                )?;
                layout = h_layout;
                if let Some(ref mut cdjob) = cdjob_opt
                    && cdjob.home_id == ca.home_id
                {
                    cdjob.phase = super::ssd_tier::CacheDetachPhase::HandedOff;
                    cdjob.decided = true;
                    self.journal.replace(&cdjob_path, &Some(&*cdjob))?;
                }
                // Remove directly without resuming.
                command("dmsetup", &["remove", &dm_name])?;
            }
        }
        for m in &present {
            // The devices file can lag verified records after an OS rollback.
            // Re-enrol only the checked partition, never scan arbitrary PVs.
            if report(pool, m).is_err() {
                let _hold = RecordDisk::preview(m.clone())?;
                command(
                    "lvmdevices",
                    &[
                        "--devicesfile",
                        super::linux::DEVICES,
                        "--adddev",
                        &super::linux::pv(m),
                    ],
                )?;
                report(pool, m)?;
            }
        }
        for m in &present {
            let group = vg(pool, m);
            let mut args = vec!["-ay", "--activationmode", "complete"];
            // A read-only filesystem mount is too late. dm-linear otherwise
            // tries to acquire write access to the write-blocked PV.
            let config;
            if rescue {
                config = format!(r#"activation {{ read_only_volume_list = ["{group}"] }}"#);
                args.extend(["--config", &config]);
            }
            args.push(&group);
            lvm_on(m, "vgchange", &args)?;
            report(pool, m)?;
        }
        if let Some(job) = super::cache_replace::pending(self, pool)? {
            super::cache_replace::finish(self, pool, &mut layout, job)?;
        }
        let reshape = super::parity::reshape::pending_job(&self.journal, pool)?;
        if let Some(job) = &reshape {
            require(
                !rescue && !recovered,
                "finish or cancel the parity change first",
            )?;
            if let Err(e) = job.tidy(pool, &layout) {
                tracing::warn!(pool, %e, "unfinished parity disk stays in use");
            }
        }
        let open_move = if !rescue && !recovered {
            // Roll forward committed parity sets; never delete them.
            let pjob_path = format!("pools/{pool}/parity-create-job");
            if self.journal.exists(&pjob_path)?
                && let Some(pjob) = self
                    .journal
                    .single::<Option<super::parity::ParityCreateJob>>(&pjob_path)?
            {
                let committed = layout
                    .parity_sets
                    .iter()
                    .any(|ps| ps.home_id == pjob.home_id);
                if committed {
                    tracing::info!(
                        pool,
                        home = %pjob.home_id,
                        "rolling forward committed parity set after crash before job clear"
                    );
                    let mut ledger = self.admission_ledger()?;
                    let key = format!("{pool}:{}:steady", pjob.home_id);
                    if let Some(entry) = ledger.mappings.get_mut(&key) {
                        entry.role = super::ledger::MappingRole::Open;
                        self.save_admission_ledger(&ledger)?;
                    }
                    self.journal
                        .replace(&pjob_path, &None::<super::parity::ParityCreateJob>)?;
                } else {
                    // `create::resume` goes on with it.
                    resume_later();
                }
                super::store::set_cached_pool_pending_job(
                    pool,
                    self.has_active_job(pool).unwrap_or(true),
                );
            }
            // Assemble an interrupted expand tier's md array before mounting Btrfs if power cut after `btrfs device add`.
            let ejob_path = format!("pools/{pool}/parity-expand-job");
            if self.journal.exists(&ejob_path)?
                && let Some(mut ejob) = self
                    .journal
                    .single::<Option<super::parity::ParityExpandJob>>(&ejob_path)?
            {
                let committed = layout.parity_sets.iter().any(|ps| {
                    ps.home_id == ejob.home_id
                        && ps.extra_tiers.iter().any(|t| {
                            t.tier_index == ejob.tier_index
                                && ejob.md_uuid.as_deref().is_none_or(|u| u == t.md_uuid)
                        })
                });
                if committed {
                    tracing::info!(
                        pool,
                        home = %ejob.home_id,
                        tier = ejob.tier_index,
                        "rolling forward committed ParityExpandJob after crash before job clear"
                    );
                    let mut ledger = self.admission_ledger()?;
                    let ekey = format!("{pool}:{}:expand-t{}", ejob.home_id, ejob.tier_index);
                    if ledger.release_slices(&ekey) {
                        let _ = self.save_admission_ledger(&ledger);
                    }
                    self.journal
                        .replace(&ejob_path, &None::<super::parity::ParityExpandJob>)?;
                } else if matches!(
                    ejob.phase,
                    super::parity::ParityExpandPhase::Provisioning
                        | super::parity::ParityExpandPhase::ArrayCreating
                ) {
                    // The optional request must never gate existing mounts.
                    resume_later();
                } else if matches!(
                    ejob.phase,
                    super::parity::ParityExpandPhase::AddingDevice
                        | super::parity::ParityExpandPhase::ConvertingMetadata
                        | super::parity::ParityExpandPhase::Committing
                ) {
                    tracing::info!(
                        pool,
                        home = %ejob.home_id,
                        tier = ejob.tier_index,
                        phase = ?ejob.phase,
                        "reconciling interrupted ParityExpandJob pre-mount"
                    );
                    if let Some(ps) = layout
                        .parity_sets
                        .iter()
                        .find(|p| p.home_id == ejob.home_id)
                        .cloned()
                    {
                        let roll: Result<Box<Layout>> = (|| {
                            // Open existing dm-integrity/md only; never fall back to `mdadm --create` on a live tier.
                            let (md_uuid, data_offset_sectors) =
                                super::parity::span::assemble_expand_tier_existing(
                                    &self.journal,
                                    pool,
                                    &ejob,
                                    &layout.members,
                                )?;
                            ejob.md_uuid = Some(md_uuid.clone());
                            ejob.data_offset_sectors = Some(data_offset_sectors);
                            let _ = super::parity::assemble_readonly(
                                &self.journal,
                                pool,
                                &ps,
                                &layout.members,
                            );
                            let dir = super::parity::mount_path(pool, &ps.home_id);
                            // Without `skip_balance` the kernel goes on with the interrupted
                            // conversion by itself, and ours could not start.
                            if super::linux::mounted(&dir, &ps.fs_uuid, 5)? {
                                let _ = super::linux::command(
                                    "mount",
                                    &["-o", "remount,rw,skip_balance", &dir],
                                );
                            } else {
                                mount_point(&dir)?;
                                let md0 = super::parity::md_device_path(pool, &ps.home_id);
                                let _ = super::linux::command("btrfs", &["device", "scan", &md0]);
                                super::linux::command(
                                    "mount",
                                    &[
                                        "-t",
                                        "btrfs",
                                        "-o",
                                        "nodev,nosuid,noexec,skip_balance",
                                        &md0,
                                        &dir,
                                    ],
                                )?;
                            }
                            super::compact::forget_interrupted(&dir, &ps.fs_uuid)?;
                            let new_md = super::parity::span::tier_md_path(
                                pool,
                                &ps.home_id,
                                ejob.tier_index,
                            );
                            let devid = super::parity::span::attach_tier_to_btrfs(
                                &dir,
                                &new_md,
                                &mut ejob,
                                |j| self.journal.replace(&ejob_path, &Some(j)),
                            )?;
                            let new_tier = super::records::ParityTier {
                                tier_index: ejob.tier_index,
                                kind: ejob.kind,
                                md_uuid,
                                devid,
                                data_offset_sectors,
                                chunk_bytes: match ejob.kind {
                                    super::records::TierKind::Raid5Ppl => {
                                        super::parity::RAID5_CHUNK_BYTES
                                    }
                                    super::records::TierKind::Raid1Mirror => 0,
                                },
                                member_bytes: ejob.member_bytes,
                                state: super::records::ParitySetState::Ready,
                                members: ejob.proved_members.clone(),
                            };
                            let mut next = layout.clone();
                            if let Some(target) = next
                                .parity_sets
                                .iter_mut()
                                .find(|p| p.home_id == ejob.home_id)
                            {
                                target.extra_tiers.push(new_tier);
                            }
                            let disks: Vec<super::media::RecordDisk> = next
                                .members
                                .iter()
                                .cloned()
                                .map(super::media::RecordDisk::open)
                                .collect::<Result<Vec<_>>>()?;
                            let tip = self.history(pool).ok().and_then(|h| h.tip().cloned());
                            let digest = super::records::digest(
                                format!(
                                    "reconcile-parity-expand:{}:{}:t{}",
                                    pool, ejob.home_id, ejob.tier_index
                                )
                                .as_bytes(),
                            );
                            self.commit_layout(
                                pool,
                                tip.as_ref(),
                                enzimos_server_protocol::SmartOperation::SmartPoolGrow,
                                &digest,
                                &next,
                                &disks,
                            )?;
                            if let Some(updated) =
                                next.parity_sets.iter().find(|p| p.home_id == ejob.home_id)
                            {
                                let _ = super::parity::session::sync_tiers(
                                    &self.journal,
                                    pool,
                                    updated,
                                );
                            }
                            let mut ledger = self.admission_ledger()?;
                            let ekey =
                                format!("{pool}:{}:expand-t{}", ejob.home_id, ejob.tier_index);
                            ledger.release_slices(&ekey);
                            let steady_key = format!("{pool}:{}:steady", ejob.home_id);
                            if let Some(updated) =
                                next.parity_sets.iter().find(|p| p.home_id == ejob.home_id)
                                && let Some(entry) = ledger.mappings.get_mut(&steady_key)
                            {
                                entry.count = updated.total_slice_count();
                            }
                            let _ = self.save_admission_ledger(&ledger);
                            self.journal
                                .replace(&ejob_path, &None::<super::parity::ParityExpandJob>)?;
                            Ok(next)
                        })();
                        match roll {
                            Ok(next) => {
                                layout = next;
                            }
                            Err(e) => {
                                tracing::warn!(
                                    pool,
                                    home = %ejob.home_id,
                                    tier = ejob.tier_index,
                                    error = %e,
                                    "pre-mount ParityExpandJob reconciliation deferred"
                                );
                            }
                        }
                    }
                }
            }
            // A crash can separate Btrfs removal from the layout commit, or the commit from job cleanup.
            let evjob_path = format!("pools/{pool}/parity-evacuate-job");
            if self.journal.exists(&evjob_path)?
                && let Some(evjob) = self
                    .journal
                    .single::<Option<super::parity::ParityEvacuateJob>>(&evjob_path)?
            {
                let still_present = layout.parity_sets.iter().any(|ps| {
                    ps.home_id == evjob.home_id
                        && ps
                            .extra_tiers
                            .iter()
                            .any(|t| t.tier_index == evjob.tier_index)
                });
                if !still_present {
                    let all_guids: Vec<String> = layout
                        .members
                        .iter()
                        .map(|m| m.records_guid.clone())
                        .collect();
                    let _ = super::parity::span::cleanup_extra_tier_devices(
                        pool,
                        &evjob.home_id,
                        evjob.tier_index,
                        &all_guids,
                        &layout.members,
                    );
                    self.journal
                        .replace(&evjob_path, &None::<super::parity::ParityEvacuateJob>)?;
                } else if matches!(
                    evjob.phase,
                    super::parity::ParityEvacuatePhase::RemovingDevice
                        | super::parity::ParityEvacuatePhase::Committing
                ) && let Some(ps) = layout
                    .parity_sets
                    .iter()
                    .find(|p| p.home_id == evjob.home_id)
                    .cloned()
                {
                    let _ =
                        super::parity::assemble_readonly(&self.journal, pool, &ps, &layout.members);
                    let dir = super::parity::mount_path(pool, &ps.home_id);
                    let tmd =
                        super::parity::span::tier_md_path(pool, &ps.home_id, evjob.tier_index);
                    if super::linux::mounted(&dir, &ps.fs_uuid, 5).unwrap_or(false) {
                        match super::parity::span::find_btrfs_devid(&dir, &tmd) {
                            Ok(None) => {
                                tracing::info!(
                                    pool,
                                    home = %evjob.home_id,
                                    tier = evjob.tier_index,
                                    "rolling forward evacuated tier removed from Btrfs before Layout commit"
                                );
                                let mut next = layout.clone();
                                let mut removed_guids = Vec::new();
                                if let Some(target) = next
                                    .parity_sets
                                    .iter_mut()
                                    .find(|p| p.home_id == evjob.home_id)
                                {
                                    if let Some(t) = target
                                        .extra_tiers
                                        .iter()
                                        .find(|t| t.tier_index == evjob.tier_index)
                                    {
                                        removed_guids = t
                                            .members
                                            .iter()
                                            .map(|m| m.member_guid.clone())
                                            .collect();
                                    }
                                    target
                                        .extra_tiers
                                        .retain(|t| t.tier_index != evjob.tier_index);
                                }
                                if let Ok(disks) = next
                                    .members
                                    .iter()
                                    .cloned()
                                    .map(super::media::RecordDisk::open)
                                    .collect::<Result<Vec<_>>>()
                                {
                                    let tip =
                                        self.history(pool).ok().and_then(|h| h.tip().cloned());
                                    let digest = super::records::digest(
                                        format!(
                                            "reconcile-parity-evacuate:{}:{}:t{}",
                                            pool, evjob.home_id, evjob.tier_index
                                        )
                                        .as_bytes(),
                                    );
                                    if self
                                        .commit_layout(
                                            pool,
                                            tip.as_ref(),
                                            enzimos_server_protocol::SmartOperation::SmartPoolDiskRemove,
                                            &digest,
                                            &next,
                                            &disks,
                                        )
                                        .is_ok()
                                    {
                                        if let Some(updated) = next
                                            .parity_sets
                                            .iter()
                                            .find(|p| p.home_id == evjob.home_id)
                                        {
                                            let _ = super::parity::session::sync_tiers(
                                                &self.journal,
                                                pool,
                                                updated,
                                            );
                                            if let Ok(mut ledger) = self.admission_ledger() {
                                                let steady_key =
                                                    format!("{pool}:{}:steady", evjob.home_id);
                                                if let Some(entry) =
                                                    ledger.mappings.get_mut(&steady_key)
                                                {
                                                    entry.count = updated.total_slice_count();
                                                }
                                                let _ = self.save_admission_ledger(&ledger);
                                            }
                                        }
                                        let _ = super::parity::span::cleanup_extra_tier_devices(
                                            pool,
                                            &evjob.home_id,
                                            evjob.tier_index,
                                            &removed_guids,
                                            &next.members,
                                        );
                                        let _ = self.journal.replace(
                                            &evjob_path,
                                            &None::<super::parity::ParityEvacuateJob>,
                                        );
                                        layout = next;
                                    }
                                }
                            }
                            Ok(Some(_)) => {
                                // Tier is still present in Btrfs; keep evacuate job pending.
                            }
                            Err(e) => {
                                // Fail closed: never treat a `btrfs device usage` error as "already removed".
                                tracing::warn!(
                                    pool,
                                    home = %evjob.home_id,
                                    tier = evjob.tier_index,
                                    error = %e,
                                    "btrfs device usage probe failed during evacuate reconcile; keeping job pending"
                                );
                                return Err(e);
                            }
                        }
                    }
                }
            }
            let ujob_path = format!("pools/{pool}/unsafe-create-job");
            if self.journal.exists(&ujob_path)?
                && let Some(ujob) = self
                    .journal
                    .single::<Option<super::live_change::UnsafeCreateJob>>(&ujob_path)?
            {
                let committed = layout.areas.iter().any(|a| a.fs_uuid == ujob.fs_uuid)
                    && layout.folders.iter().any(|f| f.id == ujob.folder_id);
                if committed {
                    tracing::info!(
                        pool,
                        area = %ujob.fs_uuid,
                        folder = %ujob.folder_id,
                        "rolling forward committed Unsafe folder after crash before job clear"
                    );
                    if let Some(m) = layout
                        .members
                        .iter()
                        .find(|m| m.records_guid == ujob.member_guid)
                    {
                        let target = format!("{}/{}", vg(pool, m), ujob.lv_name);
                        let _ = super::linux::mutate_pv(
                            m,
                            "lvchange",
                            &["--deltag", &ujob.job_tag, &target],
                        );
                    }
                    let mut ledger = self.admission_ledger()?;
                    ledger.admit_dedicated_home_with_live_rescue(
                        super::ledger::DedicatedHomeEntry {
                            pool: pool.to_owned(),
                            home_id: ujob.fs_uuid.clone(),
                            folder_id: ujob.folder_id.clone(),
                        },
                    )?;
                    self.save_admission_ledger(&ledger)?;
                    self.journal
                        .replace(&ujob_path, &None::<super::live_change::UnsafeCreateJob>)?;
                } else {
                    tracing::warn!(
                        pool,
                        area = %ujob.fs_uuid,
                        folder = %ujob.folder_id,
                        "cleaning up uncommitted interrupted Unsafe folder create job via guard.rs"
                    );
                    super::live_change::teardown_aborted_unsafe_create(pool, &ujob, &layout)?;
                    let mut ledger = self.admission_ledger()?;
                    if ledger.release_dedicated_home(&ujob.fs_uuid) {
                        self.save_admission_ledger(&ledger)?;
                    }
                    self.journal
                        .replace(&ujob_path, &None::<super::live_change::UnsafeCreateJob>)?;
                }
                super::store::set_cached_pool_pending_job(
                    pool,
                    self.has_active_job(pool).unwrap_or(true),
                );
            }
            self.settle_device_change(pool, &mut layout)?
        } else {
            super::disk_move::open_job(self, pool)?
        };
        let mut statuses = Vec::new();
        for a in &layout.areas {
            // A move opens its folder itself, once all of its disks are there.
            let moving = open_move.as_ref().filter(|j| j.area_uuid == a.fs_uuid);
            let degraded = moving.is_none() && a.legs.iter().any(|id| layout.lost(id));
            let unusable = if !degraded {
                None
            } else if a.striped()
                && !layout.local.outdated.contains(&a.fs_uuid)
                && layout.caches(&a.fs_uuid).next().is_none()
            {
                probe(pool, &layout, a)
                    .and_then(|v| v.require_complete(a))
                    .err()
            } else if !layout.home_readable(&a.fs_uuid, |id| layout.lost(id)) {
                Some(invalid("too many disks missing"))
            } else {
                probe(pool, &layout, a).err()
            };
            if let Some(e) = unusable {
                tracing::warn!(pool, area = %a.fs_uuid, %e, "storage not readable without its disk");
                protect(&path(pool, &a.fs_uuid), &a.fs_uuid)?;
                statuses.push(SmartArea {
                    id: a.fs_uuid.clone(),
                    preset: a.preset,
                    readable: false,
                    writable: false,
                    redundancy: 0,
                    salvage: enzimos_server_protocol::Salvage::Unknown,
                });
                continue;
            }
            let dir = path(pool, &a.fs_uuid);
            if let Some(job) = moving {
                let opened = super::disk_move::open(pool, &layout, job, rescue, recovered);
                // The pool and its other folders open all the same.
                if let Err(e) = &opened {
                    tracing::warn!(pool, area = %a.fs_uuid, %e, "folder closed in the middle of a disk change");
                    if mounted(&dir, &a.fs_uuid, 5)? {
                        super::guard::verified_unmount(&dir, &a.fs_uuid)?;
                    }
                }
                statuses.push(SmartArea {
                    id: a.fs_uuid.clone(),
                    preset: a.preset,
                    readable: opened.is_ok(),
                    writable: false,
                    redundancy: 0,
                    salvage: enzimos_server_protocol::Salvage::Unknown,
                });
                continue;
            }
            // Never mount a cache-wrapped area bare here (even in rescue); `assemble_cache_home` owns it.
            let area_home = a.fs_uuid.replace('-', "");
            if layout
                .cache_attachments
                .iter()
                .any(|c| c.home_id == area_home || c.home_id == a.fs_uuid)
            {
                continue;
            }
            let verified = probe_growth(pool, &layout, a, growth.as_ref())?;
            // An open epoch without a running writer was not closed cleanly.
            let live = super::writers::cohort::Cohort::lookup_home(pool, &a.fs_uuid)
                .is_some_and(|c| c.admitting());
            let readonly = rescue
                || (layout.writer_epoch_for(&a.fs_uuid).is_some() && !live)
                || layout.home_closed(&a.fs_uuid)
                || !verified.status.writable;
            if rescue {
                for lv in &verified.paths {
                    require(
                        command("blockdev", &["--getro", lv])?.trim() == "1",
                        "writable rescue volume",
                    )?;
                }
                require(
                    !super::linux::in_use(&a.fs_uuid)?,
                    "rescue requires an offline filesystem",
                )?;
            }
            verified.require_complete(a)?;
            let unmounted = !mounted(&dir, &a.fs_uuid, 5)?;
            // Mounted elsewhere, the kernel only gives the same one again.
            let fresh = unmounted && !super::linux::in_use(&a.fs_uuid)?;
            if unmounted {
                mount_point(&dir)?;
                require(
                    std::fs::read_dir(&dir)
                        .map_err(unavailable)?
                        .next()
                        .is_none(),
                    "area path occupied",
                )?;
                // Without the lost disk nobody else replays the log that holds
                // the newest saves. The kernel does it before it stays read-only.
                // A disk that may come back has to find the others unchanged.
                let replay = degraded
                    && !rescue
                    && !layout.local.damaged.contains(&a.fs_uuid)
                    && !a.legs.iter().any(|leg| layout.local.missing.contains(leg));
                let opts = if degraded && !readonly {
                    "rw,degraded,nodev,nosuid,noexec,subvolid=5"
                } else if degraded
                    && !rescue
                    && layout.local.damaged.contains(&a.fs_uuid)
                    && !a.legs.iter().any(|leg| layout.local.missing.contains(leg))
                    && !unreplayed(&verified.paths)
                {
                    "ro,degraded,nodev,nosuid,noexec,subvolid=5"
                } else if degraded {
                    "ro,degraded,rescue=nologreplay,nodev,nosuid,noexec,subvolid=5"
                } else if !rescue
                    && verified.status.writable
                    && (layout.local.damaged.contains(&a.fs_uuid)
                        || !layout.home_degraded(&a.fs_uuid)
                            && layout.writer_epoch_for(&a.fs_uuid).is_some())
                    && !unreplayed(&verified.paths)
                {
                    // A rescue mount can reject even a read-only scrub.
                    // Ordinary ro is safe here only with no log to replay.
                    "ro,nodev,nosuid,noexec,subvolid=5"
                } else if readonly {
                    "ro,rescue=nologreplay,nodev,nosuid,noexec,subvolid=5"
                } else {
                    "rw,nodev,nosuid,noexec,subvolid=5"
                };
                if recovered {
                    require(!degraded, "recovered view requires every leg")?;
                    super::overlay::mount(&verified.paths, &dir, &a.fs_uuid, "")?;
                } else {
                    let logged = unreplayed(&verified.paths);
                    let mut replayed = !opts.contains("nologreplay");
                    if replay {
                        let opts = opts.replace("rescue=nologreplay,", "");
                        replayed = verified
                            .mount(&opts, &dir)
                            .inspect_err(|e| {
                                tracing::warn!(pool, area = %a.fs_uuid, %e, "mounting without the newest saves");
                            })
                            .is_ok();
                    }
                    if !replay || !replayed {
                        verified.mount(opts, &dir)?;
                    }
                    // Maintenance tries again. The files are fine either way.
                    if !readonly
                        && let Err(e) = super::compact::forget_interrupted(&dir, &a.fs_uuid)
                    {
                        tracing::warn!(pool, area = %a.fs_uuid, %e, "interrupted clearing not stopped yet");
                    }
                    // A log only goes away once a mount has replayed it.
                    if !rescue && (replay || replayed || !logged) {
                        super::parity::rebuild::note_unsaved(
                            &self.journal,
                            pool,
                            &a.fs_uuid,
                            logged && !replayed,
                        )?;
                    }
                }
            } else {
                require(!rescue, "rescue requires an unmounted area")?;
                let allowed_refs = verified
                    .paths
                    .iter()
                    .map(String::as_str)
                    .collect::<Vec<_>>();
                require(
                    super::readiness::verify_mount_backing_device_in_set(&dir, &allowed_refs)?,
                    "reused area backing device mismatch",
                )?;
                if readonly {
                    protect(&dir, &a.fs_uuid)?;
                }
            }
            require(mounted(&dir, &a.fs_uuid, 5)?, "area mount failed")?;
            if fresh && readonly && layout.local.damaged.contains(&a.fs_uuid) {
                super::damage::note_reopened(pool, &a.fs_uuid, super::readiness::mount_id(&dir)?);
            }
            let opts = command("findmnt", &["-rn", "-o", "OPTIONS", "--mountpoint", &dir])?;
            require(
                opts.trim()
                    .split(',')
                    .any(|v| v == if readonly { "ro" } else { "rw" }),
                "unexpected area write policy",
            )?;
            if a.striped()
                && !readonly
                && !degraded
                && !recovered
                && growth.is_none()
                && !layout.home_degraded(&a.fs_uuid)
                && let Err(e) = super::growth::finish_replacement(pool, &layout, a, &verified)
            {
                tracing::warn!(pool, area = %a.fs_uuid, %e, "replacement resize deferred");
            }
            if degraded && !readonly && a.legs.len() > 2 && !a.striped() {
                keep_two_copies(&dir).unwrap_or_else(
                    |e| tracing::warn!(pool, area = %a.fs_uuid, %e, "no space for two copies"),
                );
            }
            let mut status = verified.status;
            status.writable &= !readonly;
            statuses.push(status);
        }
        if rescue {
            // Keep every RescueGuard armed until all sets succeed so a later failure unwinds earlier sets in reverse.
            let mut ledger = self.admission_ledger()?;
            let mut rescue_guards = Vec::new();
            for set in &layout.parity_sets {
                if layout.home_given_up(&set.fs_uuid)
                    || set.state == super::records::ParitySetState::Initialising
                {
                    continue;
                }
                let (_dir, guard) = super::parity::rescue_parity_set(
                    pool,
                    set,
                    &layout.members,
                    recovered,
                    &mut ledger,
                )?;
                rescue_guards.push(guard);
            }
            for g in &mut rescue_guards {
                g.disarm();
            }
        } else if !recovered {
            let mut parity_ro_homes: std::collections::BTreeMap<String, bool> =
                std::collections::BTreeMap::new();
            let rebuild = super::parity::rebuild::current(&self.journal, pool, &layout)?;
            for set in &layout.parity_sets {
                if set.state == super::records::ParitySetState::Initialising
                    || rebuild.as_ref().is_some_and(|j| j.holds(&set.home_id))
                {
                    continue;
                }
                let mut closed = reshape.as_ref().filter(|j| j.holds(set));
                if let Some(job) = &reshape {
                    use super::parity::reshape::live::{Adopted, adopt};
                    match adopt(self, pool, set, job) {
                        Ok(Adopted::Beside) => {
                            closed = None;
                            resume_later();
                        }
                        Ok(Adopted::Waits | Adopted::Moved) => continue,
                        Ok(Adopted::Closed) => {}
                        Err(e) => {
                            tracing::warn!(pool, home = %set.home_id, %e, "the copy to a new disk goes on while its folders are closed");
                        }
                    }
                }
                if let Some(job) = closed {
                    match job.read_peers(self, pool, &layout) {
                        Ok(true) => {
                            parity_ro_homes.insert(set.home_id.clone(), true);
                        }
                        Ok(false) => (),
                        Err(e) => {
                            tracing::warn!(pool,%e,"could not open surviving replacement peers")
                        }
                    }
                    continue;
                }
                // Blocker D: consult central parity admission fence before opening ANY parity set!
                // Never ignore a failed freeze/withdrawal!
                if let Err(e) = self.check_parity_admitted(pool, &set.home_id) {
                    super::parity::session::fence(&self.journal, pool, set)?;
                    tracing::warn!(pool, home = %set.home_id, %e, "parity set blocked by admission fence");
                    continue;
                }
                if let Err(e) = super::absence::part_again(&self.journal, pool, &layout, set) {
                    tracing::warn!(pool, home = %set.home_id, %e, "disks not left out yet");
                    continue;
                }
                let cached = layout
                    .cache_attachments
                    .iter()
                    .any(|c| c.home_id == set.home_id);
                let key = stopped_key(pool, set);
                if !super::parity::session::stuck(pool, set) {
                    super::writers::settled(key, false);
                } else if self.stuck(pool, &layout, set)? {
                    super::writers::settled(key, true);
                    if let Err(e) = super::absence::close(pool, &layout, &set.fs_uuid) {
                        tracing::warn!(pool, home = %set.home_id, %e, "a set without a stopped disk stays closed");
                    }
                }
                // No repair brings this one back. Opening what is left of it could
                // already write to it.
                if layout.home_given_up(&set.fs_uuid) {
                    continue;
                }
                if !layout.home_held(&set.fs_uuid)
                    && super::parity::session::left_running(&self.journal, pool, set, &present)
                    && let Err(e) = super::readiness::detach_area_folders(&layout, &set.fs_uuid)
                        .and_then(|()| {
                            super::parity::session::stop_left_running(
                                &self.journal,
                                pool,
                                &layout,
                                set,
                            )
                        })
                {
                    tracing::warn!(pool, home = %set.home_id, %e, "the arrays of the last run not stopped");
                }
                if let Some(ro) = super::parity::session::activate(
                    &self.journal,
                    pool,
                    set,
                    &present,
                    cached,
                    layout.home_held(&set.fs_uuid),
                )? {
                    parity_ro_homes.insert(set.home_id.clone(), ro);
                    super::absence::ask_to_bring_together(pool, &set.fs_uuid, false);
                }
                if super::parity::session::take_stopped_together(pool, &set.home_id)
                    && layout.local.missing.is_empty()
                    && !self.has_other_job(pool)?
                {
                    let together =
                        super::absence::bring_together(&self.journal, pool, &layout, set);
                    let asks = matches!(&together, Err(e) if e.1 == super::parity::together::APART);
                    super::absence::ask_to_bring_together(pool, &set.fs_uuid, asks);
                    match together {
                        Ok(()) => return self.activate_view(pool, rescue, recovered),
                        Err(e) => {
                            tracing::warn!(pool, home = %set.home_id, %e, "disks not brought together");
                        }
                    }
                }
            }
            // Retire the old authority before the committed job so a restart can still finish cleanup.
            let fmrjob_path = format!("pools/{pool}/fast-mirror-replace-job");
            if self.journal.exists(&fmrjob_path)?
                && let Some(mut fmrjob) = self
                    .journal
                    .single::<Option<super::ssd_tier::FastMirrorReplaceJob>>(&fmrjob_path)?
                && fmrjob.committed(&layout)
                // While a disk is missing, the layout only shows what will be
                // recorded without it.
                && (!fmrjob.leads() || layout.local.missing.is_empty())
            {
                let auth_path = super::ssd_tier::fast_mirror_authority_path(pool, &fmrjob.home_id);
                tracing::info!(
                    pool,
                    home = %fmrjob.home_id,
                    side = %fmrjob.side,
                    "retiring authority & rolling forward committed FastMirrorReplaceJob before assembly"
                );
                if fmrjob.leads() {
                    let mut mirrors = layout.fast_mirrors.iter();
                    if let Some(fm) = mirrors.find(|f| f.home_id == fmrjob.home_id) {
                        super::ssd_tier::take_lead(pool, fm, &mut fmrjob, &self.journal)?;
                    }
                } else {
                    self.journal
                        .replace(&auth_path, &None::<super::ssd_tier::FastMirrorAuthority>)?;
                    super::ssd_tier::clear_fast_mirror_authority_latch(pool, &fmrjob.home_id);
                }
                self.journal
                    .replace(&fmrjob_path, &None::<super::ssd_tier::FastMirrorReplaceJob>)?;
            }
            let active_ledger = self.admission_ledger().ok();
            let mut replacing = self.fast_mirror_replacement(pool)?;
            let generation = (self.history(pool).ok())
                .and_then(|h| h.tip().map(|t| t.generation))
                .unwrap_or(0);
            for fm in &layout.fast_mirrors {
                let fm_key = format!("{pool}:{}:fast-mirror", fm.home_id);
                let charged = active_ledger
                    .as_ref()
                    .is_some_and(|l| l.fast_mirrors.contains_key(&fm_key));
                if !charged {
                    tracing::error!(
                        pool,
                        home = %fm.home_id,
                        "refusing to assemble FastMirror home missing admission ledger charge"
                    );
                    continue;
                }
                match super::ssd_tier::read_sides_first(pool, fm, &present, &self.journal) {
                    Ok(false) => {}
                    Ok(true) => continue,
                    Err(e) => {
                        tracing::warn!(pool, home = %fm.home_id, %e, "marked areas not read yet");
                    }
                }
                if let Some(job) = replacing.as_mut().filter(|j| j.home_id == fm.home_id) {
                    match super::ssd_tier::open_with_new_side(
                        pool,
                        fm,
                        job,
                        &layout,
                        &self.journal,
                        generation,
                    ) {
                        Ok(false) => {}
                        Ok(true) => continue,
                        Err(e) => {
                            tracing::warn!(pool, home = %fm.home_id, %e, "a Fast mirror with a new side stays closed");
                            continue;
                        }
                    }
                }
                if layout.home_held(&fm.fs_uuid) && !super::damage::under_check(pool, &fm.fs_uuid) {
                    if self.copies_newest(pool, &layout, &fm.fs_uuid) {
                        continue;
                    }
                    if let Err(e) =
                        super::ssd_tier::hold_fast_mirror(pool, fm, &present, &self.journal)
                    {
                        tracing::warn!(pool, home = %fm.home_id, %e, "FastMirror not readable");
                    }
                    continue;
                }
                match super::ssd_tier::open_fast_mirror(pool, fm, &layout, &present, &self.journal)
                {
                    Ok(true) => {
                        tracing::warn!(
                            pool,
                            home = %fm.home_id,
                            "FastMirror assembled DEGRADED (0 failures tolerated); replace missing side"
                        );
                    }
                    Ok(false) => {}
                    Err(e) => {
                        tracing::warn!(pool, home = %fm.home_id, %e, "FastMirror kept offline on activation");
                    }
                }
            }
            // A repair has parts on a new disk that no record names yet, so
            // nothing can be closed for another loss until it is done.
            if !self.has_other_job(pool)?
                && super::absence::record_behind(&self.journal, pool, &layout)?
            {
                // Its homes open differently without the disk.
                return self.activate_view(pool, rescue, recovered);
            }
            if self.journal.exists(&fmrjob_path)?
                && let Some(mut fmrjob) = self
                    .journal
                    .single::<Option<super::ssd_tier::FastMirrorReplaceJob>>(&fmrjob_path)?
            {
                if super::ssd_tier::replacement_lost(pool, &fmrjob, &layout) {
                    if let Err(e) =
                        give_up_fast_mirror_replacement(self, pool, &mut fmrjob, &layout)
                    {
                        tracing::warn!(pool, home = %fmrjob.home_id, %e, "a Fast mirror keeps a lost new side");
                        RESUME_FAST_MIRRORS.store(true, std::sync::atomic::Ordering::Release);
                    }
                } else if fmrjob.phase != super::ssd_tier::FastMirrorReplacePhase::Allocating
                    || super::ssd_tier::replacement_joined_to_parent_md(pool, &fmrjob)
                {
                    // `resume_fast_mirrors` does the rest: the
                    // rebuild can take hours, and nothing has to wait for it.
                    if let Some(fm) = layout
                        .fast_mirrors
                        .iter()
                        .find(|f| f.home_id == fmrjob.home_id && !fmrjob.leads())
                        && matches!(
                            super::ssd_tier::rebuild_stuck(pool, fm, &fmrjob),
                            None | Some(super::ssd_tier::Stuck::Closed)
                        )
                    {
                        let joined = super::ssd_tier::join_fast_mirror_replacement(
                            pool,
                            fm,
                            &fmrjob,
                            &layout,
                            &self.journal,
                            generation,
                            false,
                        );
                        tracing::info!(pool, home = %fm.home_id, side = %fmrjob.side, ?joined, "the rebuild of a Fast mirror goes on");
                    }
                    RESUME_FAST_MIRRORS.store(true, std::sync::atomic::Ordering::Release);
                } else {
                    tracing::warn!(
                        pool,
                        home = %fmrjob.home_id,
                        side = %fmrjob.side,
                        "cleaning up uncommitted Allocating-phase FastMirrorReplaceJob after crash"
                    );
                    if super::ssd_tier::teardown_aborted_fast_mirror_replace(pool, &fmrjob, &layout)
                        .is_ok()
                    {
                        self.end_fast_mirror_replacement(pool, &fmrjob.home_id)?;
                    }
                }
            }
            let mut active_layout = layout.clone();
            let mut active_tip = self.history(pool).ok().and_then(|h| h.tip().cloned());
            let fmjob_path = format!("pools/{pool}/fast-mirror-create-job");
            if self.journal.exists(&fmjob_path)?
                && let Some(fmjob) = self
                    .journal
                    .single::<Option<super::ssd_tier::FastMirrorCreateJob>>(&fmjob_path)?
            {
                let committed = fmjob.published(&active_layout);
                if committed {
                    tracing::info!(
                        pool,
                        home = %fmjob.home_id,
                        "rolling forward committed FastMirrorCreateJob after crash before job clear"
                    );
                    self.journal
                        .replace(&fmjob_path, &None::<super::ssd_tier::FastMirrorCreateJob>)?;
                } else {
                    tracing::info!(
                        pool,
                        home = %fmjob.home_id,
                        phase = ?fmjob.phase,
                        "deferring uncommitted FastMirrorCreateJob resume to background task"
                    );
                }
            }
            let unverified = |cur: &Layout, area: &str| {
                let live = super::writers::cohort::Cohort::lookup_home(pool, area)
                    .is_some_and(|c| c.admitting());
                cur.writer_epoch_for(area).is_some() && !live
            };

            // Unified origin RO policy for cache/detach mounts; returns None to leave offline if parity admission/geometry fails.
            let resolve_origin_mount_ro =
                |this: &Self, home_id: &str, cur: &Layout| -> Option<bool> {
                    if let Some(ps) = cur.parity_sets.iter().find(|p| p.home_id == home_id) {
                        if ps.state != super::records::ParitySetState::Ready
                            && ps.state != super::records::ParitySetState::Frozen
                        {
                            return None;
                        }
                        let &parity_ro = parity_ro_homes.get(home_id)?;
                        if this.check_parity_admitted(pool, home_id).is_err() {
                            return None;
                        }
                        Some(
                            rescue
                                || unverified(cur, &ps.fs_uuid)
                                || cur.home_closed(&ps.fs_uuid)
                                || parity_ro,
                        )
                    } else {
                        let area = cur.areas.iter().find(|a| {
                            a.fs_uuid.replace('-', "") == home_id || a.fs_uuid == home_id
                        })?;
                        // Dirty writeback metadata may exist only on the cache.
                        let is_attached =
                            cur.cache_attachments.iter().any(|c| c.home_id == home_id);
                        let area_unwritable = if is_attached {
                            !area
                                .legs
                                .iter()
                                .all(|id| cur.members.iter().any(|m| &m.records_guid == id))
                        } else {
                            probe(pool, cur, area)
                                .map(|v| !v.status.writable)
                                .unwrap_or(true)
                        };
                        Some(
                            rescue
                                || unverified(cur, &area.fs_uuid)
                                || cur.home_closed(&area.fs_uuid)
                                || open_move
                                    .as_ref()
                                    .is_some_and(|j| j.area_uuid == area.fs_uuid)
                                || area_unwritable,
                        )
                    }
                };

            // Resolve jobs and orphan charges before assembly so an interrupted change cannot strand the pool.
            let cajob_path = format!("pools/{pool}/cache-attach-job");
            if self.journal.exists(&cajob_path)?
                && let Some(cajob) = self
                    .journal
                    .single::<Option<super::ssd_tier::CacheAttachJob>>(&cajob_path)?
            {
                let committed = active_layout
                    .cache_attachments
                    .iter()
                    .any(|c| c.home_id == cajob.home_id);
                if committed {
                    // Finish is durable; clear job and let assemble_cache_home below mount through cache.
                    self.journal
                        .replace(&cajob_path, &None::<super::ssd_tier::CacheAttachJob>)?;
                } else if let Ok((origin_dev, _u, mount_dir)) =
                    super::ssd_tier::resolve_cache_origin(pool, &cajob.home_id, &active_layout)
                    && super::ssd_tier::teardown_aborted_cache_attach(
                        pool,
                        &cajob,
                        &origin_dev,
                        &mount_dir,
                        &active_layout,
                    )
                    .is_ok()
                {
                    self.journal
                        .replace(&cajob_path, &None::<super::ssd_tier::CacheAttachJob>)?;
                    if let Ok(mut l) = self.admission_ledger() {
                        l.cache_attachments
                            .remove(&format!("{pool}:{}:cache", cajob.home_id));
                        let _ = self.save_admission_ledger(&l);
                    }
                }
            }

            let cdjob_path = format!("pools/{pool}/cache-detach-job");
            if self.journal.exists(&cdjob_path)?
                && let Some(mut cdjob) = self
                    .journal
                    .single::<Option<super::ssd_tier::CacheDetachJob>>(&cdjob_path)?
            {
                let existing_ca = active_layout
                    .cache_attachments
                    .iter()
                    .find(|c| c.home_id == cdjob.home_id)
                    .cloned();
                match existing_ca {
                    None => {
                        // Attachment already removed from layout (Reclaiming phase): finish guarded LV reclaim + ledger cleanup.
                        let mems: std::collections::BTreeSet<String> =
                            cdjob.cache_members.iter().cloned().collect();
                        if super::ssd_tier::reclaim_cache_lvs_guarded(
                            pool,
                            &cdjob.home_id,
                            &cdjob.lv_tag,
                            &mems,
                            &cdjob.cache_lv_uuids,
                            &active_layout,
                        )
                        .is_ok()
                        {
                            // Verify mount/withdrawal before clearing cdjob; fail closed if rw withdrawal fails.
                            if let Ok((origin_dev, _u, mount_dir)) =
                                super::ssd_tier::resolve_cache_origin(
                                    pool,
                                    &cdjob.home_id,
                                    &active_layout,
                                )
                            {
                                if let Some(ro) =
                                    resolve_origin_mount_ro(self, &cdjob.home_id, &active_layout)
                                {
                                    if let Ok(sectors) =
                                        command("blockdev", &["--getsz", &origin_dev])
                                            .and_then(|s| s.trim().parse::<u64>().map_err(invalid))
                                        && let Err(me) = super::parity::session::mount_origin(
                                            &self.journal,
                                            pool,
                                            &active_layout,
                                            &cdjob.home_id,
                                            ro,
                                            || {
                                                super::ssd_tier::mount_bare_origin(
                                                    pool,
                                                    &origin_dev,
                                                    sectors,
                                                    &mount_dir,
                                                    ro,
                                                )
                                            },
                                        )
                                    {
                                        if super::ssd_tier::is_mount_withdrawal_error(&me) {
                                            return Err(me);
                                        }
                                        tracing::warn!(pool, home = %cdjob.home_id, %me, "bare origin mount failed after detach recovery; verified withdrawn");
                                    }
                                } else {
                                    super::ssd_tier::withdraw_mount_if_present(pool, &mount_dir)?;
                                    tracing::warn!(
                                        pool,
                                        home = %cdjob.home_id,
                                        "leaving detached origin offline: parity admission or geometry gate refused mount"
                                    );
                                }
                            }
                            self.journal
                                .replace(&cdjob_path, &None::<super::ssd_tier::CacheDetachJob>)?;
                            if let Ok(mut l) = self.admission_ledger() {
                                l.cache_attachments
                                    .remove(&format!("{pool}:{}:cache", cdjob.home_id));
                                let _ = self.save_admission_ledger(&l);
                            }
                        }
                    }
                    Some(ca)
                        if matches!(
                            ca.ownership,
                            super::ssd_tier::CacheOwnership::CleanHandoff { .. }
                                | super::ssd_tier::CacheOwnership::Bypassed { .. }
                        ) || cdjob.phase == super::ssd_tier::CacheDetachPhase::HandedOff =>
                    {
                        // Durable CleanHandoff/Bypassed committed: roll forward stop -> release -> reclaim!
                        if let Ok((origin_dev, _u, mount_dir)) =
                            super::ssd_tier::resolve_cache_origin(pool, &ca.home_id, &active_layout)
                            && super::ssd_tier::stop_cache_after_handoff(pool, &ca, &origin_dev)
                                .is_ok()
                        {
                            let mut next = active_layout.clone();
                            next.cache_attachments.retain(|c| c.home_id != ca.home_id);
                            let disks_res: Result<Vec<RecordDisk>> =
                                next.members.iter().cloned().map(RecordDisk::open).collect();
                            if let Ok(disks) = disks_res {
                                let d = super::records::digest(
                                    format!(
                                        "resume-cache-detach:{}:{}:{}",
                                        pool, ca.home_id, ca.attachment_generation
                                    )
                                    .as_bytes(),
                                );
                                if let Ok(r) = self.commit_layout(
                                    pool,
                                    active_tip.as_ref(),
                                    enzimos_server_protocol::SmartOperation::SmartPoolGrow,
                                    &d,
                                    &next,
                                    &disks,
                                ) {
                                    active_layout = next;
                                    active_tip = Some(r);
                                    cdjob.phase = super::ssd_tier::CacheDetachPhase::Reclaiming;
                                    let _ = self.journal.replace(&cdjob_path, &Some(&cdjob));
                                    if super::ssd_tier::reclaim_cache_lvs_guarded(
                                        pool,
                                        &ca.home_id,
                                        &ca.lv_tag,
                                        &ca.cache_members,
                                        &ca.cache_lv_uuids,
                                        &active_layout,
                                    )
                                    .is_ok()
                                    {
                                        // Verify mount/withdrawal before clearing cdjob.
                                        if let Some(ro) = resolve_origin_mount_ro(
                                            self,
                                            &ca.home_id,
                                            &active_layout,
                                        ) {
                                            if let Err(me) = super::parity::session::mount_origin(
                                                &self.journal,
                                                pool,
                                                &active_layout,
                                                &ca.home_id,
                                                ro,
                                                || {
                                                    super::ssd_tier::mount_bare_origin(
                                                        pool,
                                                        &origin_dev,
                                                        ca.origin_sectors,
                                                        &mount_dir,
                                                        ro,
                                                    )
                                                },
                                            ) {
                                                if super::ssd_tier::is_mount_withdrawal_error(&me) {
                                                    return Err(me);
                                                }
                                                tracing::warn!(pool, home = %ca.home_id, %me, "bare origin mount failed after HandedOff recovery; verified withdrawn");
                                            }
                                        } else {
                                            super::ssd_tier::withdraw_mount_if_present(
                                                pool, &mount_dir,
                                            )?;
                                            tracing::warn!(
                                                pool,
                                                home = %ca.home_id,
                                                "leaving detached origin offline after HandedOff recovery: parity admission or geometry gate refused mount"
                                            );
                                        }
                                        self.journal.replace(
                                            &cdjob_path,
                                            &None::<super::ssd_tier::CacheDetachJob>,
                                        )?;
                                        if let Ok(mut l) = self.admission_ledger() {
                                            l.cache_attachments
                                                .remove(&format!("{pool}:{}:cache", ca.home_id));
                                            let _ = self.save_admission_ledger(&l);
                                        }
                                    }
                                }
                            }
                        }
                    }
                    Some(ca) => {
                        // Draining interrupted while still Attached: roll forward if suspended at clean barrier, else clear job.
                        let dm_name = super::ssd_tier::cache_dm_name(pool, &ca.home_id);
                        let clean_suspended = super::ssd_tier::dm_target_is_suspended(&dm_name)
                            .unwrap_or(false)
                            && command("dmsetup", &["status", &dm_name])
                                .and_then(|s| super::ssd_tier::parse_dm_cache_status(&s))
                                .and_then(|st| st.verify_clean_handoff_barrier(ca.mode))
                                .is_ok();
                        if clean_suspended
                            && let Ok((origin_dev, _u, mount_dir)) =
                                super::ssd_tier::resolve_cache_origin(
                                    pool,
                                    &ca.home_id,
                                    &active_layout,
                                )
                            && super::ssd_tier::verify_dm_zero_holders(&dm_name).is_ok()
                            && super::ssd_tier::verify_origin_healthy(
                                &origin_dev,
                                ca.origin_sectors,
                            )
                            .is_ok()
                        {
                            let mut h_layout = active_layout.clone();
                            let mut updated_ca = ca.clone();
                            updated_ca.ownership = super::ssd_tier::CacheOwnership::CleanHandoff {
                                attachment_generation: ca.attachment_generation,
                                origin_uuid: ca.origin_uuid.clone(),
                            };
                            if let Some(slot) = h_layout
                                .cache_attachments
                                .iter_mut()
                                .find(|c| c.home_id == ca.home_id)
                            {
                                *slot = updated_ca.clone();
                            }
                            let disks_res: Result<Vec<RecordDisk>> = h_layout
                                .members
                                .iter()
                                .cloned()
                                .map(RecordDisk::open)
                                .collect();
                            if let Ok(disks) = disks_res {
                                let hd = super::records::digest(
                                    format!(
                                        "resume-cache-handoff:{}:{}:{}",
                                        pool, ca.home_id, ca.attachment_generation
                                    )
                                    .as_bytes(),
                                );
                                if let Ok(hr) = self.commit_layout(
                                    pool,
                                    active_tip.as_ref(),
                                    enzimos_server_protocol::SmartOperation::SmartPoolGrow,
                                    &hd,
                                    &h_layout,
                                    &disks,
                                ) {
                                    active_layout = h_layout;
                                    active_tip = Some(hr);
                                    if super::ssd_tier::stop_cache_after_handoff(
                                        pool,
                                        &updated_ca,
                                        &origin_dev,
                                    )
                                    .is_ok()
                                    {
                                        let mut next = active_layout.clone();
                                        next.cache_attachments.retain(|c| c.home_id != ca.home_id);
                                        let dd = super::records::digest(
                                            format!(
                                                "resume-cache-release:{}:{}:{}",
                                                pool, ca.home_id, ca.attachment_generation
                                            )
                                            .as_bytes(),
                                        );
                                        if let Ok(rr) = self.commit_layout(
                                            pool,
                                            active_tip.as_ref(),
                                            enzimos_server_protocol::SmartOperation::SmartPoolGrow,
                                            &dd,
                                            &next,
                                            &disks,
                                        ) {
                                            active_layout = next;
                                            active_tip = Some(rr);
                                            if super::ssd_tier::reclaim_cache_lvs_guarded(
                                                pool,
                                                &ca.home_id,
                                                &ca.lv_tag,
                                                &ca.cache_members,
                                                &ca.cache_lv_uuids,
                                                &active_layout,
                                            )
                                            .is_ok()
                                            {
                                                // Verify mount/withdrawal before clearing cdjob.
                                                if let Some(ro) = resolve_origin_mount_ro(
                                                    self,
                                                    &ca.home_id,
                                                    &active_layout,
                                                ) {
                                                    if let Err(me) =
                                                        super::parity::session::mount_origin(
                                                            &self.journal,
                                                            pool,
                                                            &active_layout,
                                                            &ca.home_id,
                                                            ro,
                                                            || {
                                                                super::ssd_tier::mount_bare_origin(
                                                                    pool,
                                                                    &origin_dev,
                                                                    ca.origin_sectors,
                                                                    &mount_dir,
                                                                    ro,
                                                                )
                                                            },
                                                        )
                                                    {
                                                        if super::ssd_tier::is_mount_withdrawal_error(&me) {
                                                            return Err(me);
                                                        }
                                                        tracing::warn!(pool, home = %ca.home_id, %me, "bare origin mount failed after suspended-barrier recovery; verified withdrawn");
                                                    }
                                                } else {
                                                    super::ssd_tier::withdraw_mount_if_present(
                                                        pool, &mount_dir,
                                                    )?;
                                                    tracing::warn!(
                                                        pool,
                                                        home = %ca.home_id,
                                                        "leaving detached origin offline after suspended-barrier recovery: parity admission or geometry gate refused mount"
                                                    );
                                                }
                                                self.journal.replace(
                                                    &cdjob_path,
                                                    &None::<super::ssd_tier::CacheDetachJob>,
                                                )?;
                                                if let Ok(mut l) = self.admission_ledger() {
                                                    l.cache_attachments.remove(&format!(
                                                        "{pool}:{}:cache",
                                                        ca.home_id
                                                    ));
                                                    let _ = self.save_admission_ledger(&l);
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        } else {
                            if super::ssd_tier::dm_target_is_suspended(&dm_name).unwrap_or(false) {
                                let _ = command("dmsetup", &["remove", &dm_name]);
                            }
                            self.journal
                                .replace(&cdjob_path, &None::<super::ssd_tier::CacheDetachJob>)?;
                        }
                    }
                }
            }

            // Reconcile orphaned ledger cache_attachments entries (e.g. crash between ledger reservation and intent creation).
            if let Ok(mut l) = self.admission_ledger() {
                let has_ca_job = self.journal.exists(&cajob_path).unwrap_or(false)
                    && self
                        .journal
                        .single::<Option<super::ssd_tier::CacheAttachJob>>(&cajob_path)
                        .ok()
                        .flatten()
                        .is_some();
                let has_cd_job = self.journal.exists(&cdjob_path).unwrap_or(false)
                    && self
                        .journal
                        .single::<Option<super::ssd_tier::CacheDetachJob>>(&cdjob_path)
                        .ok()
                        .flatten()
                        .is_some();
                if !has_ca_job && !has_cd_job {
                    let prefix = format!("{pool}:");
                    let before = l.cache_attachments.len();
                    l.cache_attachments.retain(|k, v| {
                        if !k.starts_with(&prefix) {
                            return true;
                        }
                        active_layout
                            .cache_attachments
                            .iter()
                            .any(|c| c.home_id == v.home_id)
                    });
                    if l.cache_attachments.len() != before {
                        let _ = self.save_admission_ledger(&l);
                    }
                }
            }

            let cache_ledger = self.admission_ledger().ok();
            let cache_list = active_layout.cache_attachments.clone();
            for ca in &cache_list {
                let without = active_layout.cache_lost(&ca.home_id)
                    && matches!(
                        ca.ownership,
                        super::ssd_tier::CacheOwnership::Attached { .. }
                    );
                if without && !ca.exclusively_write_through() {
                    // Its latest files may be on the cache alone.
                    tracing::warn!(pool, home = %ca.home_id, "home offline without its SSD cache");
                    continue;
                }
                let ckey = format!("{pool}:{}:cache", ca.home_id);
                let charged = cache_ledger
                    .as_ref()
                    .is_some_and(|l| l.cache_attachments.contains_key(&ckey));
                if !charged {
                    tracing::error!(
                        pool,
                        home = %ca.home_id,
                        "refusing to assemble Stage D cache home missing admission ledger charge"
                    );
                    continue;
                }
                let resolved =
                    super::ssd_tier::resolve_cache_origin(pool, &ca.home_id, &active_layout);
                let Some(origin_ro) = resolve_origin_mount_ro(self, &ca.home_id, &active_layout)
                else {
                    if let Ok((_, _, ref mount_dir)) = resolved {
                        super::ssd_tier::withdraw_mount_if_present(pool, mount_dir)?;
                    }
                    tracing::error!(
                        pool,
                        home = %ca.home_id,
                        "refusing to assemble Stage D cache over origin that failed admission or geometry verification"
                    );
                    continue;
                };
                match resolved
                    .as_ref()
                    .map_err(|e| invalid(e.to_string()))
                    .and_then(|(origin_dev, _origin_uuid, mount_dir)| {
                        super::parity::session::mount_origin(
                            &self.journal,
                            pool,
                            &active_layout,
                            &ca.home_id,
                            origin_ro || without,
                            || {
                                if without {
                                    // The disks hold everything. Nothing is
                                    // written until the loss is settled.
                                    return super::ssd_tier::read_without_cache(
                                        pool, ca, origin_dev, mount_dir,
                                    );
                                }
                                super::ssd_tier::assemble_cache_home(
                                    pool,
                                    ca,
                                    origin_dev,
                                    mount_dir,
                                    &active_layout,
                                    &self.journal,
                                    origin_ro,
                                )
                            },
                        )
                    }) {
                    Ok(super::ssd_tier::CacheAssembleOutcome::Attached { degraded: true }) => {
                        tracing::warn!(
                            pool,
                            home = %ca.home_id,
                            "Stage D SSD cache assembled DEGRADED (1 of 2 SSDs); drain or replace missing SSD"
                        );
                    }
                    Ok(super::ssd_tier::CacheAssembleOutcome::NeedsWriteThroughBypass) => {
                        // Persist Bypassed durably before mounting bare origin writable.
                        if let Ok((origin_dev, _origin_uuid, mount_dir)) = resolved {
                            let mut next = active_layout.clone();
                            if let Some(slot) = next
                                .cache_attachments
                                .iter_mut()
                                .find(|c| c.home_id == ca.home_id)
                            {
                                slot.ownership = super::ssd_tier::CacheOwnership::Bypassed {
                                    attachment_generation: ca.attachment_generation,
                                    origin_uuid: ca.origin_uuid.clone(),
                                };
                            }
                            let disks_res: Result<Vec<RecordDisk>> =
                                next.members.iter().cloned().map(RecordDisk::open).collect();
                            let bd = super::records::digest(
                                format!(
                                    "wt-bypass:{}:{}:{}",
                                    pool, ca.home_id, ca.attachment_generation
                                )
                                .as_bytes(),
                            );
                            for home in next
                                .homes()
                                .filter(|h| next.caches(h).any(|c| c.home_id == ca.home_id))
                            {
                                super::damage::blame_cache(&self.journal, pool, home)?;
                            }
                            match disks_res
                                .and_then(|disks| {
                                    self.commit_layout(
                                        pool,
                                        active_tip.as_ref(),
                                        enzimos_server_protocol::SmartOperation::SmartPoolGrow,
                                        &bd,
                                        &next,
                                        &disks,
                                    )
                                })
                                .and_then(|decided| {
                                    use super::writers::cohort::Cohort;
                                    // Other homes stay open.
                                    if let Some(before) = &active_tip
                                        && !Cohort::lookup_all(pool).is_empty()
                                    {
                                        super::readiness::advance_writers(before, &decided, &next)?;
                                        Cohort::advance_pool_heads(pool, &decided);
                                    }
                                    Ok(decided)
                                }) {
                                Ok(br) => {
                                    active_layout = next;
                                    active_tip = Some(br);
                                    // The server checks it by itself, whatever
                                    // failed on the cache before.
                                    if let Some(set) = active_layout.parity_sets.iter().find(|p| {
                                        origin_ro
                                            && p.home_id == ca.home_id
                                            && p.state == super::records::ParitySetState::Ready
                                    }) {
                                        super::parity::session::fence_for_check(
                                            &self.journal,
                                            pool,
                                            set,
                                        )?;
                                    }
                                    if let Err(me) = super::parity::session::mount_origin(
                                        &self.journal,
                                        pool,
                                        &active_layout,
                                        &ca.home_id,
                                        origin_ro,
                                        || {
                                            super::ssd_tier::mount_bare_origin(
                                                pool,
                                                &origin_dev,
                                                ca.origin_sectors,
                                                &mount_dir,
                                                origin_ro,
                                            )
                                        },
                                    ) {
                                        if super::ssd_tier::is_mount_withdrawal_error(&me) {
                                            return Err(me);
                                        }
                                        tracing::warn!(pool, home = %ca.home_id, %me, "failed to mount bare origin after durable WT bypass");
                                    } else {
                                        tracing::warn!(
                                            pool,
                                            home = %ca.home_id,
                                            "write-through cache not used any more, the folder runs on its disks"
                                        );
                                    }
                                }
                                Err(ce) => {
                                    tracing::error!(
                                        pool,
                                        home = %ca.home_id,
                                        %ce,
                                        "refusing bare-origin mount: durable WT Bypassed commit failed"
                                    );
                                }
                            }
                        }
                    }
                    Ok(super::ssd_tier::CacheAssembleOutcome::Bypassed) => {
                        tracing::warn!(
                            pool,
                            home = %ca.home_id,
                            "Stage D WriteThrough cache remains durably bypassed to bare origin"
                        );
                    }
                    Ok(_) => {}
                    Err(e) => {
                        if super::ssd_tier::is_mount_withdrawal_error(&e) {
                            tracing::error!(
                                pool,
                                home = %ca.home_id,
                                %e,
                                "failed to withdraw writable Stage D cache mount; failing activation closed"
                            );
                            return Err(e);
                        }
                        if let Ok((origin_dev, area, mount_dir)) = &resolved
                            && let Err(open) =
                                super::ssd_tier::withdraw_mount_if_present(pool, mount_dir)
                        {
                            // Nobody can save there without its cache, so the
                            // other homes need not wait for it.
                            let works = super::ssd_tier::validate_cache_for_smb(
                                pool,
                                ca,
                                origin_dev,
                                mount_dir,
                                Some(&self.journal),
                            );
                            if works.is_ok()
                                && !without
                                && !super::damage::file_system_errors(&self.journal, pool)?
                                    .contains(area)
                            {
                                return Err(open);
                            }
                            super::writers::cohort::fence_home(pool, area);
                            tracing::warn!(pool, home = %ca.home_id, %open, "still in use");
                        }
                        tracing::warn!(
                            pool,
                            home = %ca.home_id,
                            %e,
                            "Stage D cache home fenced offline on activation"
                        );
                    }
                }
            }
            // Reconcile ParityAttachJob after parity sets are mounted; roll forward committed folders, delete uncommitted ones.
            let pajob_path = format!("pools/{pool}/parity-attach-job");
            if self.journal.exists(&pajob_path)?
                && let Some(pajob) = self
                    .journal
                    .single::<Option<super::parity::ParityAttachJob>>(&pajob_path)?
            {
                let committed = layout.folders.iter().any(|f| f.id == pajob.folder_id);
                if committed {
                    tracing::info!(
                        pool,
                        home = %pajob.home_id,
                        folder = %pajob.folder_id,
                        "rolling forward committed parity folder attach after crash before job clear"
                    );
                    self.journal
                        .replace(&pajob_path, &None::<super::parity::ParityAttachJob>)?;
                } else {
                    tracing::warn!(
                        pool,
                        home = %pajob.home_id,
                        folder = %pajob.folder_id,
                        "cleaning up uncommitted interrupted parity folder attach job"
                    );
                    super::parity::teardown_aborted_parity_attach(
                        &self.journal,
                        pool,
                        &pajob,
                        &layout,
                    )?;
                    self.journal
                        .replace(&pajob_path, &None::<super::parity::ParityAttachJob>)?;
                }
                super::store::set_cached_pool_pending_job(
                    pool,
                    self.has_active_job(pool).unwrap_or(true),
                );
            }
            read_ahead(&self.journal, pool, &layout);
        }
        Ok(statuses)
    }
}

/// Lets a large file keep all disks of its folder busy. Damaged files are read
/// the way they always were.
pub(super) fn read_ahead(j: &super::journal::Journal, pool: &str, layout: &Layout) {
    let damaged = match damaged_areas(j, pool, layout) {
        Ok(damaged) => damaged,
        Err(e) => return tracing::warn!(pool, %e, "read-ahead not changed"),
    };
    let disks = |area: &String, disks: usize| if damaged.contains(area) { 1 } else { disks };
    for a in &layout.areas {
        if a.preset == enzimos_server_protocol::SmartPreset::Fast {
            look_ahead(pool, &a.fs_uuid, disks(&a.fs_uuid, a.legs.len()));
        }
    }
    for set in &layout.parity_sets {
        if let super::policy::Recipe::Parity { p } = set.policy.recipe {
            let data = set.members.len().saturating_sub(usize::from(p));
            look_ahead(pool, &set.fs_uuid, disks(&set.fs_uuid, data));
        }
    }
}

fn damaged_areas(
    j: &super::journal::Journal,
    pool: &str,
    layout: &Layout,
) -> Result<BTreeSet<String>> {
    let mut damaged = super::pool_check::areas_with_problems(j, pool)?;
    damaged.extend(layout.local.damaged.iter().cloned());
    for set in &layout.parity_sets {
        if super::parity::rebuild::has_named_damage(j, pool, set)? {
            damaged.insert(set.fs_uuid.clone());
        }
    }
    Ok(damaged)
}

/// Btrfs by itself reads 4 MiB ahead, which is enough for one disk. With much
/// more, everyone waits longer after a jump in a film. Lasts until the file
/// system is unmounted.
pub(super) fn look_ahead(pool: &str, area: &str, data_disks: usize) {
    let file = format!("/sys/fs/btrfs/{area}/bdi/read_ahead_kb");
    let kib = 4096 * data_disks.clamp(1, 4).next_power_of_two();
    if std::path::Path::new(&file).exists()
        && let Err(e) = std::fs::write(&file, kib.to_string())
    {
        tracing::warn!(pool, area, %e, "read-ahead not changed");
    }
}

// A dedicated thread owns the only writable repair mount. Unsharing
// before mounting prevents SIGKILL from leaving it in the server namespace.
pub(super) fn isolated(
    pool: &str,
    areas: &[&str],
    run: impl FnOnce() -> Result<()> + Send,
) -> Result<()> {
    if !super::replacing(pool) {
        super::readiness::stop_pool(pool)?;
    }
    for id in areas {
        let dir = path(pool, id);
        protect(&dir, id)?;
        if mounted(&dir, id, 5)? {
            command("umount", &[&dir])?;
        }
    }
    std::thread::scope(|scope| {
        scope
            .spawn(move || {
                nix::sched::unshare(nix::sched::CloneFlags::CLONE_NEWNS).map_err(unavailable)?;
                command("mount", &["--make-rprivate", "/"])?;
                for id in areas {
                    require(!mounted(&path(pool, id), id, 5)?, "repair mount appeared")?;
                }
                run()
            })
            .join()
            .map_err(|_| invalid("repair worker stopped"))?
    })
}

pub(super) fn option(dir: &str, key: &str) -> Result<bool> {
    Ok(
        command("findmnt", &["-rn", "-o", "OPTIONS", "--mountpoint", dir])?
            .trim()
            .split(',')
            .any(|v| v == key),
    )
}

pub(super) fn degraded(layout: &Layout) -> bool {
    layout.homes().any(|home| layout.home_degraded(home))
}

/// Like `writable`, for one home.
/// Every disk of this home is still the one that was unlocked for it.
pub(super) fn check_mappers(l: &Layout, area: &str) -> Result<()> {
    for m in &l.members {
        if l.home_uses(area, |id| id == m.records_guid) && !l.lost(&m.records_guid) {
            super::crypto::verify_mapper(m)?;
        }
    }
    Ok(())
}

pub(super) fn home_writable(pool: &str, l: &Layout, area: &str) -> Result<()> {
    require(!l.home_closed(area), "a disk of this storage is missing")?;
    check_mappers(l, area)?;
    let dir = super::writers::home_mount_path(pool, l, area)?;
    require(
        mounted(&dir, area, 5)? && option(&dir, "rw")?,
        "maintenance deferred until repair",
    )
}

pub(super) fn writable(pool: &str, l: &Layout) -> Result<()> {
    for m in &l.members {
        super::crypto::verify_mapper(m)?;
    }
    for a in l.areas.iter().filter(|a| !l.home_given_up(&a.fs_uuid)) {
        let dir = path(pool, &a.fs_uuid);
        require(
            a.legs
                .iter()
                .all(|id| l.members.iter().any(|m| &m.records_guid == id))
                && mounted(&dir, &a.fs_uuid, 5)?
                && option(&dir, "rw")?,
            "maintenance deferred until repair",
        )?;
    }
    Ok(())
}

pub(super) fn protect(dir: &str, uuid: &str) -> Result<()> {
    if mounted(dir, uuid, 5)? && !option(dir, "ro")? {
        let result = command("mount", &["-o", "remount,ro", dir]);
        if !option(dir, "ro")? {
            command("umount", &[dir])?;
            require(!mounted(dir, uuid, 5)?, "failed to isolate area")?;
            result?;
        }
    }
    Ok(())
}

// A foreground decision can advance the head while the independent
// watcher records a loss. Acknowledge only the exact reviewed incident,
// never all loss through the current generation.
pub(super) fn outstanding(j: &super::journal::Journal, pool: &str) -> Result<Option<String>> {
    let path = format!("pools/{pool}/loss-epoch");
    if !j.exists(&path)? {
        return Ok(None);
    }
    let (id, members): (String, Vec<String>) = j.single(&path)?;
    require(
        crate::operation::valid_id(&id) && members.iter().all(|v| super::records::guid(v)),
        "invalid loss epoch",
    )?;
    let ack = format!("pools/{pool}/loss-ack");
    if j.exists(&ack)? && j.single::<String>(&ack)? == id {
        return Ok(None);
    }
    if members.is_empty() {
        // Legacy md-only incidents have no physical member to acknowledge.
        return Ok(None);
    }
    Ok(Some(id))
}
impl Store {
    pub(super) fn loss_epoch(&self, pool: &str) -> Result<Option<String>> {
        outstanding(&self.journal, pool)
    }
    pub(super) fn acknowledge_loss(&self, pool: &str, reviewed: &str) -> Result<()> {
        require(
            self.loss_epoch(pool)?.as_deref() == Some(reviewed),
            "member loss changed",
        )?;
        self.journal
            .replace(&format!("pools/{pool}/loss-ack"), &reviewed.to_owned())?;
        self.check_loss(pool)
    }
    pub(super) fn check_loss(&self, pool: &str) -> Result<()> {
        let lost = super::absence::incident(&self.journal, pool)?;
        let h = self.history(pool)?;
        // Without a decided set of members nothing says that the loss is settled.
        let settled = h
            .head
            .as_ref()
            .is_some_and(|d| !d.required.iter().any(|m| lost.contains(&m.records_guid)));
        require(
            lost.is_empty() || settled,
            "A disk of this pool is missing. Reconnect it, or choose on the Storage page to continue without it",
        )?;
        if let Some(r) = h.tip() {
            require(
                !self
                    .journal
                    .exists(&format!("pools/{pool}/loss-{}", r.txid))?,
                "A disk of this pool is missing. Reconnect it, or choose to continue without it",
            )?;
        }
        Ok(())
    }
}

fn stopped_key(pool: &str, set: &super::records::ParitySet) -> (String, String) {
    (pool.to_owned(), format!("stopped {}", set.home_id))
}

impl Store {
    /// Whether this set only opens again once it was taken apart.
    pub(super) fn stuck(
        &self,
        pool: &str,
        layout: &Layout,
        set: &super::records::ParitySet,
    ) -> Result<bool> {
        // A repair of other folders on the same disk can take hours.
        let elsewhere = || -> Result<bool> {
            let fills = super::parity::rebuild::filled_again(&self.journal, pool)?;
            let free = fills.is_some_and(|(_, homes)| !homes.contains(&set.home_id));
            Ok(free && self.pending_job(pool)?.is_none())
        };
        Ok(super::parity::session::stuck(pool, set)
            && layout.local.missing.is_empty()
            && super::writers::due(&stopped_key(pool, set))
            && (elsewhere()? || !self.has_other_job(pool)?))
    }
}

/// Whether a log on these disks holds saves that a mount still has to replay.
pub(super) fn unreplayed(paths: &[String]) -> bool {
    paths.iter().any(|lv| {
        command("btrfs", &["inspect-internal", "dump-super", lv])
            .and_then(|sb| super::growth::field(&sb, "log_root"))
            .ok()
            != Some(0)
    })
}

fn fence(j: &super::journal::Journal, pool: &str) -> Result<()> {
    if let Err(e) = super::ssd_tier::record_sole_writers(pool, j) {
        tracing::warn!(pool, %e, "remaining FastMirror side not recorded");
    }
    if let Err(e) = super::ssd_tier::note_stopped_sides(pool, j) {
        tracing::warn!(pool, %e, "stopped side of a Fast mirror not recorded");
    }
    let (lost, home_result) = super::parity::session::observe_loss(j, pool, || {
        let dir = format!("/run/enzimos-server/pools/{pool}");
        if !Path::new(&dir).try_exists().map_err(unavailable)? {
            return Ok(Vec::new());
        }
        let head: Option<super::store::Decision> = j.single(&super::store::head(pool))?;
        Ok(head.map(|h| h.required).unwrap_or_default())
    })?;
    let mut missing = super::absence::incident(j, pool);
    let known = missing.as_ref().is_ok_and(BTreeSet::is_empty);
    // A pool being deleted loses its disks one by one while they are erased.
    if lost.is_empty() && known || super::store::deleted(j, pool).unwrap_or(false) {
        super::absence::layout_warning(pool, None);
        return home_result;
    }
    super::pause("before-loss-record");
    let lost: BTreeSet<String> = lost.into_iter().collect();
    let saved =
        super::failpoint("loss-record").and_then(|_| super::absence::record(j, pool, &lost));
    if saved.is_err() {
        super::pause("failed-loss-record");
    }
    // A loss that is not on record would be forgotten by the next start.
    let isolated = match (&saved, &mut missing) {
        (Ok(()), Ok(missing)) => {
            missing.extend(lost);
            super::absence::isolate(j, pool, missing)
        }
        _ => isolate_pool(pool),
    };
    home_result.and(saved).and(isolated)
}

/// The loss incident and open writer epoch remain authoritative until
/// owner recovery. Fence first. Never infer a stopped worker from a
/// disappeared pathname or from an accepted Samba control message.
pub(super) fn isolate_pool(pool: &str) -> Result<()> {
    use super::{readiness, writers::cohort};
    cohort::fence(pool);
    if let Err(e) = readiness::protect_exports(pool, false) {
        tracing::warn!(pool,%e,"folder remount failed, escalating isolation");
    }
    let mut stopped = readiness::stop_pool(pool);
    let worker = cohort::stop_worker(pool);
    if stopped.is_err() {
        tracing::warn!(
            pool,
            "share withdrawal failed, retrying after worker isolation"
        );
        stopped = super::failpoint("share-close-retry").and_then(|_| readiness::stop_pool(pool));
    }
    // A restart may have lost the pidfd. When per-tree closure cannot
    // be proved, fail closed even if Samba also serves Classic shares.
    let drained = if stopped.is_err() || worker.is_err() {
        tracing::error!(pool, "quarantining pool, stopping Samba");
        command("systemctl", &["stop", "smb.service"]).and_then(|_| {
            require(
                command(
                    "systemctl",
                    &["show", "--property=ActiveState", "--value", "smb.service"],
                )?
                .trim()
                    == "inactive",
                "Samba still running",
            )?;
            cohort::stop_worker(pool)
        })
    } else {
        Ok(())
    };
    let folders = readiness::protect_exports(pool, drained.is_ok());
    let areas = protect_areas(pool);
    drained.and(folders).and(areas)
}

/// This fallback must work even when a failed journal read prevents assembly.
/// Only touch exact, identity-verified top-level mounts in this pool.
pub(super) fn protect_areas(pool: &str) -> Result<()> {
    require(crate::operation::valid_id(pool), "invalid pool identity")?;
    let dir = format!("/run/enzimos-server/pools/{pool}");
    if !Path::new(&dir).try_exists().map_err(unavailable)? {
        return Ok(());
    }
    let mut result = Ok(());
    for entry in std::fs::read_dir(&dir).map_err(unavailable)? {
        let name = match entry {
            Ok(entry) => entry.file_name(),
            Err(e) => {
                result = Err(unavailable(e));
                continue;
            }
        };
        if let Some(id) = name
            .to_str()
            .and_then(|v| v.strip_prefix('a'))
            .filter(|id| super::records::guid(id))
            && let Err(e) = protect(&path(pool, id), id)
        {
            result = Err(e);
        } else if let Some(home_id) = name
            .to_str()
            .and_then(|v| v.strip_prefix('p'))
            .filter(|id| super::policy::valid_home_id(id))
        {
            // Verify mountpoint is under this pool's private runtime dir and propagate withdrawal failure.
            let pdir = super::parity::mount_path(pool, home_id);
            let is_ro = option(&pdir, "ro").unwrap_or(false);
            let findmnt_out = std::process::Command::new("findmnt")
                .args(["-rn", "-o", "SOURCE,FSTYPE", "--mountpoint", &pdir])
                .output();
            let is_mounted_any = match &findmnt_out {
                Ok(o) if o.status.success() => {
                    !String::from_utf8_lossy(&o.stdout).trim().is_empty()
                }
                Ok(_) => false,
                Err(_) => true,
            };
            if is_mounted_any && !is_ro {
                let _ = command("mount", &["-o", "remount,ro", &pdir]);
                if !option(&pdir, "ro").unwrap_or(false) {
                    // Own private runtime dir `/run/enzimos-server/pools/{pool}/p{home_id}` fallback withdrawal.
                    if let Err(e) = command("umount", &[&pdir]) {
                        result = Err(e);
                    } else if option(&pdir, "rw").unwrap_or(false) {
                        result = Err(invalid(
                            "parity mount still writable after fallback withdrawal",
                        ));
                    }
                }
            }
        }
    }
    result
}

pub fn watch(mount: super::IntentMount) -> Result<()> {
    super::crypto::expire();
    let journal = super::journal::Journal::pin(mount.clone(), false);
    let mut result = super::parity::session::watch(journal.as_ref().ok());
    let j = journal?;
    let mut changed = false;
    for pool in j.pools()? {
        let isolated = fence(&j, &pool);
        if let Some(e) = super::news(&pool, "isolation", &isolated) {
            tracing::warn!(%pool, %e, "loss isolation incomplete");
        }
        result = isolated.and(result);
        super::cache_ssd::watch(&j, &pool);
        let looked = super::crypto::watch_key(&j, &pool);
        if let Some(e) = super::news(&pool, "key", &looked) {
            tracing::warn!(%pool, %e, "not known whether the key has to be kept or removed");
        }
        // A power cut before the next refresh would hide the error.
        match super::damage::notice(&j, &pool) {
            Ok(new) => changed |= new,
            Err(e) => tracing::warn!(%pool, %e, "file system error not recorded"),
        }
        if super::absence::changed(&j, &pool)? {
            super::topology::disks_changed(&pool);
            changed = true;
        }
        changed |= super::absence::pause_over(&pool);
    }
    if changed {
        super::readiness::refresh_soon(&mount);
    }
    result
}

/// Runs `provision` for a FastMirror create job after dropping `store` and `priority`,
/// persisting job progress through short-lived `open_store` handles while `_lease`
/// keeps mutations on `pool` serialized.
pub(super) fn run_unlocked_fast_mirror_provision<S, P, T, F>(
    store: S,
    priority: P,
    mut open_store: impl FnMut() -> Result<super::journal::Journal>,
    fmjob_path: &str,
    job: &mut super::ssd_tier::FastMirrorCreateJob,
    mut on_phase: impl FnMut(&super::ssd_tier::FastMirrorCreatePhase),
    provision: F,
) -> Result<T>
where
    F: FnOnce(
        &mut super::ssd_tier::FastMirrorCreateJob,
        &mut dyn FnMut(&super::ssd_tier::FastMirrorCreateJob) -> Result<()>,
    ) -> Result<T>,
{
    drop(store);
    drop(priority);
    let mut persist = |j: &super::ssd_tier::FastMirrorCreateJob| -> Result<()> {
        on_phase(&j.phase);
        let journal = open_store()?;
        journal.replace(fmjob_path, &Some(j))?;
        Ok(())
    };
    provision(job, &mut persist)
}

/// Set when a Fast mirror or a new home has a job that nobody is working on.
static RESUME_FAST_MIRRORS: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(true);

pub(super) fn resume_later() {
    RESUME_FAST_MIRRORS.store(true, std::sync::atomic::Ordering::Release);
}

/// Goes on with Fast mirror jobs and new homes that were interrupted, if there
/// are any. Called again and again.
pub fn resume_fast_mirrors(mount: super::IntentMount) {
    super::first_pass::finish(&mount);
    super::again::resume(&mount);
    if !RESUME_FAST_MIRRORS.swap(false, std::sync::atomic::Ordering::AcqRel) {
        return;
    }
    super::topology::resume_replacements(&mount);
    let creating = resume_pending_fast_mirror_jobs(mount.clone());
    let homes = super::create::resume(&mount);
    if resume_fast_mirror_replacements(&mount) | creating | homes {
        resume_later();
    }
}

/// Finishes replacements whose rebuild is done. `true` while one is left.
fn resume_fast_mirror_replacements(mount: &super::IntentMount) -> bool {
    let wait = std::time::Duration::from_secs(5);
    let Ok(pools) = Store::open_wait(mount.clone(), wait).and_then(|s| s.enrolled_pools()) else {
        return true;
    };
    let mut left = false;
    for pool in pools {
        match resume_fast_mirror_replacement(mount, &pool, wait) {
            Ok(done) => left |= !done,
            Err(e) => {
                tracing::warn!(pool, %e, "the rebuild of a Fast mirror isn't finished");
                left = true;
            }
        }
    }
    left
}

/// Copying again starts from the beginning, so a disk that keeps failing gets
/// some rest in between.
fn may_copy_anew(home_id: &str) -> bool {
    use std::time::{Duration, Instant};
    static LAST: std::sync::Mutex<BTreeMap<String, Instant>> =
        std::sync::Mutex::new(BTreeMap::new());
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    let rested = last
        .get(home_id)
        .is_none_or(|at| at.elapsed() >= Duration::from_secs(300));
    if rested {
        last.insert(home_id.to_owned(), Instant::now());
    }
    rested
}

fn give_up_fast_mirror_replacement(
    s: &mut Store,
    pool: &str,
    job: &mut super::ssd_tier::FastMirrorReplaceJob,
    layout: &Layout,
) -> Result<()> {
    let path = format!("pools/{pool}/fast-mirror-replace-job");
    super::ssd_tier::note_failed_rebuild(pool, job, layout, &s.journal);
    super::ssd_tier::give_up_replacement(pool, job, layout, &mut |job| {
        s.journal.replace(&path, &Some(job))
    })?;
    tracing::warn!(pool, home = %job.home_id, side = %job.side, "the new side of a Fast mirror was lost before it was complete");
    s.end_fast_mirror_replacement(pool, &job.home_id)
}

fn resume_fast_mirror_replacement(
    mount: &super::IntentMount,
    pool: &str,
    wait: std::time::Duration,
) -> Result<bool> {
    use super::ssd_tier::{self, FastMirrorReplaceJob};
    let path = format!("pools/{pool}/fast-mirror-replace-job");
    let Ok(mut s) = Store::open_wait(mount.clone(), wait) else {
        return Ok(false);
    };
    if !s.journal.exists(&path)? {
        return Ok(true);
    }
    let Some(mut job) = s.journal.single::<Option<FastMirrorReplaceJob>>(&path)? else {
        return Ok(true);
    };
    let _lease = super::acquire_pool_lease(pool, "smart-fast-mirror-replace")?;
    s.check_pool_admitted(pool)?;
    let layout = *s.verified_layout(pool)?;
    if ssd_tier::replacement_lost(pool, &job, &layout) {
        give_up_fast_mirror_replacement(&mut s, pool, &mut job, &layout)?;
        super::store::set_cached_pool_pending_job(pool, s.has_active_job(pool)?);
        return Ok(true);
    }
    let fm = layout
        .fast_mirrors
        .iter()
        .find(|f| f.home_id == job.home_id)
        .cloned()
        .ok_or_else(|| invalid("unknown FastMirror home"))?;
    if job.phase == ssd_tier::FastMirrorReplacePhase::Allocating
        && !ssd_tier::replacement_joined_to_parent_md(pool, &job)
    {
        ssd_tier::teardown_aborted_fast_mirror_replace(pool, &job, &layout)?;
        s.end_fast_mirror_replacement(pool, &job.home_id)?;
        super::store::set_cached_pool_pending_job(pool, s.has_active_job(pool)?);
        return Ok(true);
    }
    let digest = super::records::digest(
        format!("resume-fm-replace:{pool}:{}:{}", job.home_id, job.side).as_bytes(),
    );
    if ssd_tier::new_side_leads(pool, &fm, &s.journal, true)?.is_some() {
        // Without its other disk, the pool records this when it goes on.
        if !layout.local.missing.is_empty() {
            return Ok(false);
        }
        let mut job = s
            .fast_mirror_replacement(pool)?
            .ok_or_else(|| invalid("the replacement ended meanwhile"))?;
        super::backend::cut_over_fast_mirror(&mut s, pool, &mut job, &digest)?;
        super::readiness::refresh_soon(mount);
        return Ok(true);
    }
    let generation = s.history(pool)?.tip().map_or(0, |t| t.generation);
    let stuck = ssd_tier::rebuild_stuck(pool, &fm, &job);
    if let Some(why) = stuck {
        if why != ssd_tier::Stuck::Closed && !may_copy_anew(&fm.home_id) {
            return Ok(false);
        }
        if why == ssd_tier::Stuck::Failed {
            super::damage::report(&s.journal, pool, &fm.fs_uuid)?;
            ssd_tier::note_failed_rebuild(pool, &job, &layout, &s.journal);
        }
        tracing::warn!(pool, home = %fm.home_id, "the rebuild of a Fast mirror starts again");
        super::absence::release(pool, &layout, &fm.fs_uuid)?;
        super::readiness::refresh_soon(mount);
        if ssd_tier::open_with_new_side(pool, &fm, &mut job, &layout, &s.journal, generation)? {
            return Ok(false);
        }
        if why != ssd_tier::Stuck::Closed {
            let from = if job.side == "ssd" { "hdd" } else { "ssd" };
            ssd_tier::open_for_rebuild(pool, &fm, from, &layout, &s.journal)?;
        }
    }
    let joined = ssd_tier::join_fast_mirror_replacement(
        pool,
        &fm,
        &job,
        &layout,
        &s.journal,
        generation,
        stuck.is_some(),
    )?;
    if !joined {
        s.unlocked(|away| {
            ssd_tier::remake_replacement_side(pool, &fm, &mut job, &layout, &mut |job| {
                away.record(&path, &Some(job))
            })
        })?;
        return Ok(false);
    }
    if !ssd_tier::fast_mirror_rebuilt(pool, &fm.home_id) {
        return Ok(false);
    }
    ssd_tier::finish_fast_mirror_replace_rebuild(pool, &fm, &job)?;
    super::backend::cut_over_fast_mirror(&mut s, pool, &mut job, &digest)?;
    tracing::info!(pool, home = %job.home_id, side = %job.side, "a Fast mirror was rebuilt");
    Ok(true)
}

/// Resumes any uncommitted `FastMirrorCreateJob` after startup without holding
/// the `Store` flock across device provisioning. Returns `true` when at least one
/// job remains pending and should be retried later.
fn resume_pending_fast_mirror_jobs(mount: super::IntentMount) -> bool {
    let wait_dur = std::time::Duration::from_secs(5);
    let mut has_remaining = false;
    use super::ssd_tier::{FastMirrorCreateJob, FastMirrorCreatePhase};
    let Ok(pools) = Store::open_wait(mount.clone(), wait_dur).and_then(|s| s.enrolled_pools())
    else {
        return true;
    };
    for pool in pools {
        let Ok(mut admitted_store) = Store::open_wait(mount.clone(), wait_dur) else {
            return true;
        };
        let fmjob_path = format!("pools/{pool}/fast-mirror-create-job");
        let Ok(_lease) = super::acquire_pool_lease(&pool, "smart-fast-mirror-folder-create") else {
            has_remaining = true;
            continue;
        };
        let mut fmjob = match FastMirrorCreateJob::pending(&admitted_store, &pool) {
            Ok(Some(job)) => job,
            Ok(None) => continue,
            Err(e) => {
                tracing::warn!(%pool, %e, "could not read pending Fast mirror");
                has_remaining = true;
                continue;
            }
        };
        let Ok(layout) = admitted_store.verified_layout(&pool) else {
            has_remaining = true;
            continue;
        };
        if fmjob.published(&layout) {
            if admitted_store
                .journal
                .replace(&fmjob_path, &None::<FastMirrorCreateJob>)
                .is_err()
            {
                has_remaining = true;
            }
            super::store::set_cached_pool_pending_job(
                &pool,
                admitted_store.has_active_job(&pool).unwrap_or(true),
            );
            continue;
        }
        if fmjob.phase == FastMirrorCreatePhase::Cancelling {
            if let Err(e) = fmjob.finish_cancel(&mut admitted_store, &layout) {
                tracing::warn!(%pool, %e, "Fast mirror cancellation still pending");
                has_remaining = true;
            }
            continue;
        }
        if !fmjob.ready_to_resume(&layout) || admitted_store.check_pool_admitted(&pool).is_err() {
            has_remaining = true;
            continue;
        }
        let layout = *layout;
        let base_tip = admitted_store
            .history(&pool)
            .ok()
            .and_then(|h| h.tip().cloned());
        tracing::info!(
            pool = %pool,
            home = %fmjob.home_id,
            phase = ?fmjob.phase,
            "resuming in-progress FastMirrorCreateJob in background"
        );
        let mount_clone = mount.clone();
        let prov_res = run_unlocked_fast_mirror_provision(
            admitted_store,
            (),
            || Ok(Store::open_wait(mount_clone.clone(), wait_dur)?.journal),
            &fmjob_path,
            &mut fmjob,
            |_| {},
            |job, on_job| {
                super::ssd_tier::provision_fast_mirror_home(&pool, job, &layout.members, on_job)
            },
        );
        match prov_res {
            Ok(prov) => {
                let Ok(mut s) = Store::open_wait(mount.clone(), wait_dur) else {
                    tracing::warn!(
                        pool = %pool,
                        home = %fmjob.home_id,
                        "Store unavailable to commit resumed FastMirrorCreateJob"
                    );
                    has_remaining = true;
                    continue;
                };
                if let Err(e) = s.check_pool_admitted(&pool) {
                    tracing::warn!(
                        pool = %pool,
                        home = %fmjob.home_id,
                        error = %e,
                        "pool quarantined before committing resumed FastMirrorCreateJob"
                    );
                    continue;
                }
                let live_tip = s.history(&pool).ok().and_then(|h| h.tip().cloned());
                if live_tip != base_tip {
                    tracing::warn!(
                        pool = %pool,
                        home = %fmjob.home_id,
                        "pool layout changed during FastMirrorCreateJob resume; preserving job"
                    );
                    has_remaining = true;
                    continue;
                }
                let mut next = layout.clone();
                let fs_uuid = prov.record.fs_uuid.clone();
                next.fast_mirrors.push(prov.record);
                next.folders.push(super::Folder {
                    previous_versions: None,
                    snapshots: vec![],
                    retained_from: None,
                    id: fmjob.folder_id.clone(),
                    name: fmjob.folder_name.clone(),
                    area: fs_uuid,
                    subvolume_id: prov.subvolume_id,
                    subvolume_uuid: prov.subvolume_uuid,
                    grants: vec![],
                    retained_until: None,
                });
                let disks_res: Result<Vec<super::media::RecordDisk>> = next
                    .members
                    .iter()
                    .cloned()
                    .map(super::media::RecordDisk::open)
                    .collect();
                if let Ok(disks) = disks_res {
                    let resume_digest = super::records::digest(
                        format!("resume-fm-create:{}:{}", pool, fmjob.home_id).as_bytes(),
                    );
                    if let Ok(_r) = s.commit_layout(
                        &pool,
                        live_tip.as_ref(),
                        enzimos_server_protocol::SmartOperation::SmartFolderCreate,
                        &resume_digest,
                        &next,
                        &disks,
                    ) {
                        let _ = s
                            .journal
                            .replace(&fmjob_path, &None::<super::ssd_tier::FastMirrorCreateJob>);
                        if let Err(e) =
                            super::backend::follow_home(&s, &pool, &next, &fmjob.home_id)
                        {
                            tracing::warn!(pool, %e, "FastMirror not followed");
                        }
                        super::store::set_cached_pool_pending_job(
                            &pool,
                            s.has_active_job(&pool).unwrap_or(false),
                        );
                        tracing::info!(
                            pool = %pool,
                            home = %fmjob.home_id,
                            "resumed and committed FastMirrorCreateJob"
                        );
                    } else {
                        has_remaining = true;
                    }
                } else {
                    has_remaining = true;
                }
            }
            Err(e) => {
                tracing::warn!(
                    pool = %pool,
                    home = %fmjob.home_id,
                    error = %e,
                    "failed to resume FastMirrorCreateJob; preserving job for retry"
                );
                has_remaining = true;
            }
        }
    }
    has_remaining
}

// Verifies the decided layout is the exact decision produced by `djob` (by `decision_txid` or direct child of `base_txid`).
pub(super) fn device_change_decision_matches(
    tip: Option<&super::records::Revision>,
    layout: &Layout,
    djob: &super::live_change::DeviceChangeJob,
) -> bool {
    let Some(tip) = tip else {
        return false;
    };
    let rev_ok = if let Some(ref dt) = djob.decision_txid {
        tip.txid == *dt
    } else {
        tip.txid != djob.base_txid
            && !djob.base_digest.is_empty()
            && tip.parent.as_deref() == Some(djob.base_digest.as_str())
    };
    rev_ok
        && layout.areas.iter().any(|a| {
            a.fs_uuid == djob.area_uuid
                && a.policy.as_ref() == Some(&djob.target_policy)
                && a.exclusive_folder.as_deref() == Some(djob.folder_id.as_str())
                && {
                    let a_set: BTreeSet<&String> = a.legs.iter().collect();
                    let t_set: BTreeSet<&String> = djob.target_members.iter().collect();
                    a_set == t_set
                }
        })
}

impl Store {
    /// Closes a change of a folder's disks that is over, whether it was
    /// recorded, not begun or went back. Returns it if files still have to move.
    pub(super) fn settle_device_change(
        &mut self,
        pool: &str,
        layout: &mut Box<Layout>,
    ) -> Result<Option<super::live_change::DeviceChangeJob>> {
        let djob_path = format!("pools/{pool}/device-change-job");
        let reclaim_path = format!("pools/{pool}/reclaim-ledger");
        let mut reclaim = if self.journal.exists(&reclaim_path)? {
            self.journal
                .single::<super::live_change::ReclaimLedger>(&reclaim_path)?
        } else {
            super::live_change::ReclaimLedger::default()
        };
        let mut open = super::disk_move::open_job(self, pool)?;
        if let Some(job) = &mut open {
            let tip = self.history(pool)?.tip().cloned();
            // After a loss, the folder's old layout can look like the new one.
            let settled = if job.lost.is_empty()
                && device_change_decision_matches(tip.as_ref(), layout, job)
            {
                Ok(Some(job.removed_lvs.clone()))
            } else {
                self.settle_move(pool, tip.as_ref(), layout, job)
            };
            match settled {
                Ok(Some(leftover)) => {
                    let present = |lv: &super::live_change::ReclaimEntry| {
                        layout
                            .members
                            .iter()
                            .any(|m| m.records_guid == lv.disk_guid)
                    };
                    for lv in leftover.into_iter().filter(present) {
                        if !reclaim.entries.iter().any(|e| e.lv_uuid == lv.lv_uuid) {
                            reclaim.entries.push(lv);
                        }
                    }
                    self.journal.replace(&reclaim_path, &reclaim)?;
                    self.journal
                        .replace(&djob_path, &None::<super::live_change::DeviceChangeJob>)?;
                    super::store::set_cached_pool_pending_job(
                        pool,
                        self.has_active_job(pool).unwrap_or(true),
                    );
                    super::failpoint("device-change-before-reclaim")?;
                    open = None;
                }
                Ok(None) => {}
                Err(e) => {
                    tracing::warn!(pool, area = %job.area_uuid, %e, "disk change not settled")
                }
            }
        }
        if !reclaim.entries.is_empty() {
            let mut remaining = Vec::new();
            for entry in reclaim.entries {
                if let Err(e) = super::live_change::reclaim_detached_lv_verified(
                    pool,
                    layout,
                    open.as_ref(),
                    &entry,
                ) {
                    tracing::warn!(
                        pool,
                        lv = %format!("{}/{}", entry.vg_name, entry.lv_name),
                        %e,
                        "deferred LV reclaim retry"
                    );
                    remaining.push(entry);
                }
            }
            self.journal.replace(
                &reclaim_path,
                &super::live_change::ReclaimLedger { entries: remaining },
            )?;
        }
        Ok(open)
    }

    /// Commits a finished move or confirms that the old layout is back, by what
    /// the disks say. Returns the volumes nobody needs any more, or None if
    /// files still have to move.
    fn settle_move(
        &mut self,
        pool: &str,
        tip: Option<&super::records::Revision>,
        layout: &mut Box<Layout>,
        djob: &mut super::live_change::DeviceChangeJob,
    ) -> Result<Option<Vec<super::live_change::ReclaimEntry>>> {
        use super::disk_move::Stage;
        let unused = |djob: &super::live_change::DeviceChangeJob, layout: &Layout| {
            let found = super::live_change::discover_tagged_lvs(pool, djob, layout)?;
            Ok(Some(djob.added_lvs.iter().cloned().chain(found).collect()))
        };
        let lost = super::disk_move::lost(layout, djob)?;
        if djob.phase == super::live_change::DeviceChangePhase::Prepared {
            djob.target_members.retain(|id| !lost.contains(id));
            djob.added_lvs.retain(|lv| !lost.contains(&lv.disk_guid));
            return unused(djob, layout);
        }
        let base = tip.ok_or_else(|| invalid("missing head"))?;
        let area_idx = layout
            .areas
            .iter()
            .position(|a| a.fs_uuid == djob.area_uuid)
            .ok_or_else(|| invalid("unknown area"))?;
        if !lost.is_empty() {
            use super::disk_move::Settle;
            match super::disk_move::settle(pool, layout, djob)? {
                None => {}
                Some(Settle::Here) => super::disk_move::record(self, djob)?,
                Some(settled) => {
                    let (area, unused, readable) = match settled {
                        Settle::Lost(area, unused) => (area, unused, false),
                        Settle::NeedsDisk(area, unused) => (area, unused, true),
                        Settle::Here => unreachable!(),
                    };
                    if !readable {
                        let dir = path(pool, &djob.area_uuid);
                        super::guard::verified_unmount(&dir, &djob.area_uuid)?;
                    }
                    let mut next = (**layout).clone();
                    next.areas[area_idx] = area;
                    let verified = probe(pool, &next, &next.areas[area_idx])?;
                    require(
                        verified.status.readable == readable,
                        "the remaining disks did not verify",
                    )?;
                    self.commit_move(pool, base, layout, next, djob)?;
                    return Ok(Some(unused));
                }
            }
        }
        if djob.missed_writes() {
            return Ok(None);
        }
        match super::disk_move::stage(pool, layout, djob)? {
            Stage::Midway => return Ok(None),
            Stage::Before => {
                // An added device without files must never pass for the old state.
                let area = &layout.areas[area_idx];
                let verified = probe(pool, layout, area)?;
                require(verified.status.writable, "old layout did not verify")?;
                super::live_change::verify_complete_btrfs_inventory(
                    pool,
                    layout,
                    area,
                    &verified.bindings,
                )?;
                return unused(djob, layout);
            }
            Stage::Done => {
                // Only an open folder tells whether its disks took everything.
                let dir = path(pool, &djob.area_uuid);
                if !mounted(&dir, &djob.area_uuid, 5)? || !super::disk_move::sound(&dir) {
                    return Ok(None);
                }
            }
        }
        let mut next = (**layout).clone();
        super::live_change::apply_target_area_policy(
            &mut next.areas[area_idx],
            djob.target_members.clone(),
            djob.target_policy.clone(),
            djob.folder_id.clone(),
        );
        let target = &mut next.areas[area_idx];
        target
            .devices
            .retain(|g, _| djob.target_members.contains(g));
        for added in &djob.added_lvs {
            require(
                super::live_change::lv_uuid_of(&added.vg_name, &added.lv_name)? == added.lv_uuid,
                "added leg LV UUID changed before commit",
            )?;
        }
        let verified = probe(pool, &next, &next.areas[area_idx])?;
        require(verified.status.writable, "new layout did not verify")?;
        super::live_change::verify_complete_btrfs_inventory(
            pool,
            &next,
            &next.areas[area_idx],
            &verified.bindings,
        )?;
        next.areas[area_idx].devices = verified.bindings;
        self.commit_move(pool, base, layout, next, djob)?;
        Ok(Some(djob.removed_lvs.clone()))
    }

    fn commit_move(
        &mut self,
        pool: &str,
        base: &super::records::Revision,
        layout: &mut Box<Layout>,
        next: Layout,
        djob: &mut super::live_change::DeviceChangeJob,
    ) -> Result<()> {
        super::policy::check_record_budget(&next, true)?;
        let disks = next
            .members
            .iter()
            .cloned()
            .map(RecordDisk::open)
            .collect::<Result<Vec<_>>>()?;
        let digest = super::records::digest(&super::records::encode(&*djob)?);
        // The records may have moved on since the change was reviewed.
        if djob.base_txid != base.txid || djob.base_digest != base.digest {
            djob.base_txid = base.txid.clone();
            djob.base_digest = base.digest.clone();
            super::disk_move::record(self, djob)?;
        }
        let r = self.commit(
            pool,
            Some(base),
            enzimos_server_protocol::SmartOperation::SmartPoolGrow,
            &digest,
            &next,
            &disks,
        )?;
        if !super::writers::cohort::Cohort::lookup_all(pool).is_empty() {
            super::readiness::advance_writers(base, &r, &next)?;
            super::writers::cohort::Cohort::advance_pool_heads(pool, &r);
        }
        super::failpoint("device-change-after-commit")?;
        **layout = next;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn duplicate_paths_are_quarantined_but_repeated_lsblk_tree_rows_are_not() {
        let m = super::super::tests::member(1);
        let line = format!("/dev/test1 {}\n", m.records_guid);
        let disks = [m];
        inventory(&line.repeat(2), &disks).unwrap();
        assert!(
            inventory(
                &format!("{line}/dev/other {}\n", disks[0].records_guid),
                &disks
            )
            .is_err()
        );
    }
    #[test]
    fn superblock_requires_an_exact_unique_binding() {
        let s = "csum 0x12345678 [match]\nfsid 00000000-0000-0000-0000-000000000001\ndev_item.uuid 00000000-0000-0000-0000-000000000002\ndev_item.devid 2\ngeneration 7\n";
        let id = "00000000-0000-0000-0000-000000000001";
        assert_eq!(super_identity(s, id).unwrap().0, 2);
        assert!(super_identity(&s.repeat(2), id).is_err());
        assert!(super_identity(s, "other").is_err());
        // An unfinished replace target is no ordinary leg.
        let target = s.replace("devid 2", "devid 0");
        assert!(super_identity(&target, id).is_err());
        assert_eq!(read_super(&target, id).unwrap().devid, 0);
    }
    #[test]
    fn device_change_decision_matches_requires_exact_decision_txid_or_direct_child_of_base() {
        let m1 = super::super::tests::member(1);
        let m2 = super::super::tests::member(2);
        let area_uuid = "00000000-0000-0000-0000-0000000000aa".to_owned();
        let folder_id = "0123456789abcdef0123456789abcdef".to_owned();
        let policy = super::super::policy::LayoutPolicy {
            recipe: super::super::policy::Recipe::Copies { n: 2 },
            scope: super::super::policy::DiskScope::Exact {
                members: BTreeSet::from([m1.records_guid.clone(), m2.records_guid.clone()]),
            },
            media: super::super::policy::MediaFilter::Any,
            cache: None,
        };
        let pool_id = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".to_owned();
        let installation_id = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb".to_owned();
        let layout = Layout {
            local: Default::default(),
            name: "p".into(),
            members: vec![m1.clone(), m2.clone()],
            retired: vec![],
            areas: vec![super::super::Area {
                fs_uuid: area_uuid.clone(),
                preset: enzimos_server_protocol::SmartPreset::Safe,
                legs: vec![m1.records_guid.clone(), m2.records_guid.clone()],
                devices: std::collections::BTreeMap::new(),
                policy: Some(policy.clone()),
                striped: None,
                exclusive_folder: Some(folder_id.clone()),
            }],
            folders: vec![],
            writers_active: None,
            active_writer_homes: Default::default(),
            parity_sets: vec![],
            fast_mirrors: vec![],
            cache_attachments: vec![],
        };
        let base_txid = "11111111111111111111111111111111".to_owned();
        let base_digest = "a".repeat(64);
        let child_txid = "22222222222222222222222222222222".to_owned();
        let child_digest = "b".repeat(64);
        let later_txid = "33333333333333333333333333333333".to_owned();
        let make_rev = |txid: &str, parent: Option<&str>| super::super::records::Revision {
            pool: pool_id.clone(),
            installation: installation_id.clone(),
            generation: 2,
            writer_epoch: 1,
            grant_epoch: 1,
            txid: txid.into(),
            parent: parent.map(str::to_owned),
            digest: "0".repeat(64),
            min_reader: 4,
            min_writer: 4,
        };
        let mut job = super::super::live_change::DeviceChangeJob {
            job_id: "job1".into(),
            base_txid: base_txid.clone(),
            base_digest: base_digest.clone(),
            pool: pool_id.clone(),
            folder_id,
            area_uuid,
            target_policy: policy,
            target_members: vec![m1.records_guid, m2.records_guid],
            added_lvs: vec![],
            removed_lvs: vec![],
            phase: super::super::live_change::DeviceChangePhase::Committed,
            decision_txid: None,
            boundary: None,
            undo: false,
            problem: None,
            returned: vec![],
            lost: vec![],
        };
        let unrelated = make_rev(&later_txid, Some(&child_digest));
        assert!(!device_change_decision_matches(
            Some(&unrelated),
            &layout,
            &job
        ));
        let child = make_rev(&child_txid, Some(&base_digest));
        assert!(device_change_decision_matches(Some(&child), &layout, &job));
        job.decision_txid = Some(later_txid);
        assert!(!device_change_decision_matches(Some(&child), &layout, &job));
        assert!(device_change_decision_matches(
            Some(&unrelated),
            &layout,
            &job
        ));
    }

    #[test]
    fn parity_unresolved_scrub_fails_closed_on_unresolved_and_corrupt_markers() {
        let dir =
            std::env::temp_dir().join(format!("enzim-scrub-marker-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("pools/p1")).unwrap();
        let journal = super::super::journal::Journal::fixture(&dir);
        let pool = "p1";
        let home = "h1";
        let key = format!("pools/{pool}/parity-scrub-{home}");

        assert!(parity_unresolved_scrub(&journal, pool, home));
        for legacy in [Some(true), Some(false), None] {
            journal.replace(&key, &legacy).unwrap();
            assert!(parity_unresolved_scrub(&journal, pool, home));
        }
        let marker_file = dir.join(&key);
        std::fs::write(&marker_file, b"{not valid json").unwrap();
        assert!(parity_unresolved_scrub(&journal, pool, home));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn legacy_empty_loss_epoch_does_not_brick_pool_while_real_member_loss_stays_gated() {
        let dir = tempfile::tempdir().unwrap();
        let pool = "p_empty_loss";
        std::fs::create_dir_all(dir.path().join(format!("pools/{pool}"))).unwrap();
        let journal = super::super::journal::Journal::fixture(dir.path());
        let id = "0123456789abcdef0123456789abcdef".to_owned();
        let path = format!("pools/{pool}/loss-epoch");

        let empty: Vec<String> = Vec::new();
        journal.replace(&path, &(&id, &empty)).unwrap();
        assert_eq!(outstanding(&journal, pool).unwrap(), None);

        let real_members = vec!["11111111-1111-1111-1111-111111111111".to_owned()];
        journal.replace(&path, &(&id, &real_members)).unwrap();
        assert_eq!(
            outstanding(&journal, pool).unwrap().as_deref(),
            Some(id.as_str())
        );

        let bad = vec!["not-a-guid".to_owned()];
        journal.replace(&path, &(&id, &bad)).unwrap();
        assert!(outstanding(&journal, pool).is_err());
    }

    #[test]
    fn fast_mirror_unlocked_provision_does_not_block_concurrent_journal_readers() {
        let dir = tempfile::tempdir().unwrap();
        let pool = "p_fm_lock";
        let initial = super::super::journal::Journal::fixture(dir.path());
        initial.initialize().unwrap();
        std::fs::create_dir_all(dir.path().join(format!("pools/{pool}"))).unwrap();
        let fmjob_path = format!("pools/{pool}/fast-mirror-create-job");
        let mut job = super::super::ssd_tier::FastMirrorCreateJob {
            pool: pool.into(),
            home_id: "h1".into(),
            folder_id: "f1".into(),
            folder_name: "fast".into(),
            ssd_side: vec!["ssd-1".into()],
            hdd_side: vec!["hdd-1".into()],
            side_bytes: 1u64 << 30,
            journal_mib: 8,
            lv_tag: "ezfm-h1".into(),
            phase: super::super::ssd_tier::FastMirrorCreatePhase::Allocating,
            md_uuid: None,
            fs_uuid: None,
            exported_sectors: None,
            subvolume_id: None,
            subvolume_uuid: None,
            ssd_progress: None,
            hdd_progress: None,
            decided: false,
        };
        initial.replace(&fmjob_path, &Some(&job)).unwrap();
        let _lease =
            super::super::acquire_pool_lease(pool, "smart-fast-mirror-folder-create").unwrap();
        assert!(std::fs::File::open(dir.path()).unwrap().try_lock().is_err());

        let dir_path = dir.path().to_path_buf();
        let mut seen_phases = Vec::new();
        run_unlocked_fast_mirror_provision(
            initial,
            (),
            || Ok(super::super::journal::Journal::fixture(&dir_path)),
            &fmjob_path,
            &mut job,
            |phase| seen_phases.push(*phase),
            |j, on_job| {
                // Concurrent pool mutation stays serialized by the pool lease.
                assert!(
                    super::super::acquire_pool_lease(pool, "smart-fast-mirror-folder-create")
                        .is_err()
                );
                // Concurrent journal reader succeeds while provisioning is mid-flight.
                let reader_dir = dir_path.clone();
                let reader = std::thread::spawn(move || {
                    let rj = super::super::journal::Journal::fixture(&reader_dir);
                    rj.single::<Option<super::super::ssd_tier::FastMirrorCreateJob>>(&format!(
                        "pools/{pool}/fast-mirror-create-job"
                    ))
                    .unwrap()
                });
                assert!(reader.join().unwrap().is_some());

                // Progress update reacquires and releases the journal without deadlocking.
                j.phase = super::super::ssd_tier::FastMirrorCreatePhase::Formatting;
                on_job(j)?;
                Ok(())
            },
        )
        .unwrap();

        assert_eq!(
            seen_phases,
            vec![super::super::ssd_tier::FastMirrorCreatePhase::Formatting]
        );
        let final_j = super::super::journal::Journal::fixture(dir.path());
        let loaded: Option<super::super::ssd_tier::FastMirrorCreateJob> =
            final_j.single(&fmjob_path).unwrap();
        assert_eq!(
            loaded.unwrap().phase,
            super::super::ssd_tier::FastMirrorCreatePhase::Formatting
        );
    }
}
