//! What a missing disk takes away. Only homes with a part on it change: they
//! become read-only as long as every file can be read, and nothing is written
//! to them until the disk is proven unchanged or the owner continues without it.
use super::linux::{command, lvm, lvm_on, mounted};
use super::{
    Layout, Member, RecordDisk, Result, Revision, Store, activation, crypto, growth,
    journal::Journal, parity, provision, readiness, require, unavailable, writers,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// A disk that came back but is not used.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) enum Returned {
    /// Its copies are older, or nothing proves that they are not.
    Different,
    /// It came and went too often to rely on it.
    Unreliable,
}

/// Why the pool does not go on by itself without a missing disk.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) enum Waits {
    /// It will, once the disk has had time to come back.
    Pause,
    /// These folders have no copy anywhere else.
    OnlyCopy(Vec<String>),
    /// What is left of these folders may be older than the missing disk.
    Older(Vec<String>),
    /// These folders were cut off in a write and may need the missing disk.
    CutOff(Vec<String>),
    /// Something else has to be finished or repaired first.
    Unfinished,
}

/// A loose cable or a controller reset is over by then.
const PAUSE: Duration = Duration::from_secs(30);
/// Disks can show up late after a start.
const START: Duration = Duration::from_secs(180);

#[derive(Default)]
struct Loss {
    /// All disks were there since this process started.
    complete: bool,
    since: Option<(Instant, BTreeSet<String>)>,
    told: bool,
    /// Lost disks that are attached again.
    back: BTreeSet<String>,
    /// This process has compared a disk that came back.
    compared: bool,
}

impl Loss {
    fn over(&self) -> bool {
        let pause = if self.complete { PAUSE } else { START };
        self.since
            .as_ref()
            .is_some_and(|(at, _)| at.elapsed() >= pause)
    }
}

static LOSSES: Mutex<BTreeMap<String, Loss>> = Mutex::new(BTreeMap::new());

fn losses() -> std::sync::MutexGuard<'static, BTreeMap<String, Loss>> {
    LOSSES.lock().unwrap_or_else(|e| e.into_inner())
}

/// Whether these disks have been missing long enough. The pause starts again
/// when others go missing or some come back.
fn waited(pool: &str, lost: &BTreeSet<String>) -> bool {
    let mut losses = losses();
    let loss = losses.entry(pool.to_owned()).or_default();
    if loss.since.as_ref().is_none_or(|(_, known)| known != lost) {
        loss.since = Some((Instant::now(), lost.clone()));
        loss.told = false;
    }
    loss.over()
}

/// True once when the pause is over, so that nobody waits for the next refresh.
pub(super) fn pause_over(pool: &str) -> bool {
    let mut losses = losses();
    let Some(loss) = losses.get_mut(pool).filter(|l| !l.told && l.over()) else {
        return false;
    };
    loss.told = true;
    true
}

const HOUR: i64 = 3600;
const RETURNS_PER_HOUR: usize = 2;

fn returned_path(pool: &str) -> String {
    format!("pools/{pool}/returned-disks")
}
fn unreliable_path(pool: &str) -> String {
    format!("pools/{pool}/unreliable-disks")
}
fn name_path(pool: &str) -> String {
    format!("pools/{pool}/name")
}
fn returns_path(pool: &str) -> String {
    format!("pools/{pool}/disk-returns")
}

pub(super) fn attached(m: &Member) -> bool {
    Path::new(&m.disk.by_id).exists()
        && Path::new(&crypto::raw(m)).exists()
        && Path::new(&format!("/dev/disk/by-partuuid/{}", m.records_guid)).exists()
}

/// Members of the loss nobody has settled yet.
pub(super) fn incident(j: &Journal, pool: &str) -> Result<BTreeSet<String>> {
    if activation::outstanding(j, pool)?.is_none() {
        return Ok(BTreeSet::new());
    }
    let (_, members): (String, Vec<String>) = j.single(&format!("pools/{pool}/loss-epoch"))?;
    Ok(members.into_iter().collect())
}

/// Whether disks went missing or came back since the last call.
pub(super) fn changed(j: &Journal, pool: &str) -> Result<bool> {
    static SEEN: std::sync::Mutex<BTreeMap<String, BTreeSet<(String, bool)>>> =
        std::sync::Mutex::new(BTreeMap::new());
    let now = incident(j, pool)?
        .into_iter()
        .map(|g| {
            let there = Path::new(&format!("/dev/disk/by-partuuid/{g}")).exists();
            (g, there)
        })
        .collect();
    let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    let before = seen.insert(pool.to_owned(), now);
    Ok(before.unwrap_or_default() != seen[pool])
}

/// Remember these members as missing, together with those of an open incident.
pub(super) fn record(j: &Journal, pool: &str, lost: &BTreeSet<String>) -> Result<()> {
    let mut members = incident(j, pool)?;
    if lost.is_subset(&members) {
        return Ok(());
    }
    members.extend(lost.iter().cloned());
    j.replace(
        &format!("pools/{pool}/loss-epoch"),
        &(super::nonce()?, members),
    )
}

/// Withdraw one home without waiting for the store. Its files stay readable
/// once it is published again from the remaining disks.
fn isolate_home(pool: &str, layout: &Layout, area: &str) -> Result<()> {
    writers::cohort::note_loss(pool, area);
    let withdrawn = match readiness::withdraw_home(pool, area) {
        Ok(()) => Ok(()),
        Err(e) => {
            tracing::warn!(pool, area, %e, "folders not closed, stopping their worker");
            if let Some(c) = writers::cohort::Cohort::lookup_home(pool, area) {
                c.stop_worker()?;
            }
            readiness::withdraw_home(pool, area)
        }
    };
    let root = writers::home_mount_path(pool, layout, area)?;
    activation::protect(&root, area)?;
    withdrawn
}

/// Runs in the loss watcher. Homes that lost a disk stop accepting writes at
/// once. A layout that can't be read gives no way to tell them apart.
pub(super) fn isolate(j: &Journal, pool: &str, lost: &BTreeSet<String>) -> Result<()> {
    let head: Option<super::store::Decision> = j.single(&super::store::head(pool))?;
    let current = |s: &super::store::CachedLayoutSnapshot| {
        head.as_ref().is_some_and(|h| h.revision == s.revision)
    };
    // A service that just started has nothing in memory yet.
    let layout = super::store::get_cached_layout_snapshot(pool)
        .filter(current)
        .or_else(|| j.single(&format!("pools/{pool}/layout-cache")).ok())
        .filter(current)
        .map(|s| s.layout);
    let Some(layout) = layout else {
        return activation::isolate_pool(pool);
    };
    let mut result = super::damage::record(j, pool, &layout);
    for area in layout.homes() {
        if !layout.home_uses(area, |m| lost.contains(m)) {
            continue;
        }
        let open = writers::cohort::Cohort::lookup_home(pool, area).is_some_and(|c| c.admitting());
        let root = writers::home_mount_path(pool, &layout, area)?;
        let written = mounted(&root, area, 5)
            .and_then(|there| Ok(there && !activation::option(&root, "ro")?));
        // An unanswered question is no reason to leave a home open.
        if (open || written.unwrap_or(true))
            && let Err(e) = isolate_home(pool, &layout, area)
        {
            result = Err(e);
        }
    }
    result
}

pub(super) fn mapping(dev: &str) -> Result<Option<String>> {
    if !Path::new(dev).try_exists().map_err(unavailable)? {
        return Ok(None);
    }
    let name = command(
        "dmsetup",
        &["info", "-c", "--noheadings", "-o", "name", dev],
    )?;
    Ok(Some(name.trim().to_owned()))
}

/// Volumes of this home on one member, whether or not the disk still answers.
fn volumes(pool: &str, layout: &Layout, m: &Member, area: &str) -> Vec<String> {
    let mut devs = Vec::new();
    if layout.areas.iter().any(|a| a.fs_uuid == area) {
        devs.push(activation::lv_path(pool, m, area));
    }
    for set in layout.parity_sets.iter().filter(|p| p.fs_uuid == area) {
        devs.push(parity::parity_lv_path(pool, m, &set.home_id));
        for t in &set.extra_tiers {
            devs.push(parity::span::tier_lv_path(
                pool,
                m,
                &set.home_id,
                t.tier_index,
            ));
        }
    }
    for fm in layout.fast_mirrors.iter().filter(|f| f.fs_uuid == area) {
        devs.push(format!(
            "/dev/{}/{}",
            provision::vg(pool, m),
            super::ssd_tier::fast_mirror_lv_name(&fm.home_id)
        ));
    }
    let on_member = |c: &&super::ssd_tier::CacheAttachmentRecord| {
        c.cache_members.iter().any(|g| *g == m.records_guid)
    };
    for c in layout.caches(area).filter(on_member) {
        devs.push(format!(
            "/dev/{}/{}",
            provision::vg(pool, m),
            super::ssd_tier::cache_lv_name(&c.home_id)
        ));
    }
    devs
}

impl Layout {
    /// Lost disks that may hold newer files of this home, because one that is
    /// back stays in without being found current.
    pub(super) fn unproven(&self, area: &str, lost: &BTreeSet<String>) -> Vec<String> {
        let uses = |g: &&String| self.home_uses(area, |m| m == *g);
        let (away, back): (Vec<&String>, Vec<&String>) = self
            .local
            .missing
            .iter()
            .filter(uses)
            .partition(|g| lost.contains(*g));
        if back.is_empty() {
            return vec![];
        }
        away.into_iter().cloned().collect()
    }

    fn stale_volumes(&self, pool: &str, area: &str) -> Vec<String> {
        self.members
            .iter()
            .chain(&self.retired)
            .filter(|m| self.lost(&m.records_guid) && self.home_uses(area, |g| g == m.records_guid))
            .flat_map(|m| volumes(pool, self, m, area))
            .filter(|dev| Path::new(dev).exists())
            .collect()
    }
}

/// Close a home completely, including what the kernel still holds of the lost
/// disk, so that it can be opened again from the disks that are there.
pub(super) fn release(pool: &str, layout: &Layout, area: &str) -> Result<()> {
    readiness::stop_area_folders(pool, area)?;
    readiness::detach_area_folders(layout, area)?;
    let root = writers::home_mount_path(pool, layout, area)?;
    activation::protect(&root, area)?;
    if let Some(set) = layout.parity_sets.iter().find(|p| p.fs_uuid == area) {
        parity::withdraw_and_close_parity_set(pool, set)?;
    } else if let Some(fm) = layout.fast_mirrors.iter().find(|f| f.fs_uuid == area) {
        super::ssd_tier::unmount_fast_mirror(pool, fm)?;
    } else if mounted(&root, area, 5)? {
        super::guard::verified_unmount(&root, area)?;
    }
    for c in layout.caches(area) {
        super::ssd_tier::stop_cache_kernel_stack_strict(pool, &c.home_id)?;
    }
    for dev in layout.stale_volumes(pool, area) {
        if let Some(name) = mapping(&dev)? {
            // Btrfs would go on listing the volume by its number and refuse
            // the next volume that gets the same one.
            if layout.areas.iter().any(|a| a.fs_uuid == area)
                && let Err(e) = command("btrfs", &["device", "scan", "--forget", &dev])
            {
                tracing::warn!(pool, area, %e, "Btrfs still lists a lost volume");
            }
            command("dmsetup", &["remove", &name])?;
        }
    }
    Ok(())
}

/// Checksummed header fields that change with every commit.
fn commit_of(dev: &str, area: &str) -> Result<[u64; 5]> {
    let sb = command("btrfs", &["inspect-internal", "dump-super", dev])?;
    activation::super_identity(&sb, area)?;
    let mut found = [0; 5];
    for (slot, key) in
        found
            .iter_mut()
            .zip(["generation", "root", "chunk_root", "log_root", "bytes_used"])
    {
        *slot = growth::field(&sb, key)?;
    }
    require(found[0] > 0, "unreadable commit")?;
    Ok(found)
}

/// Compare the disks that came back with those that stayed.
fn unchanged(
    pool: &str,
    layout: &Layout,
    area: &str,
    guid: &str,
    back: &BTreeSet<String>,
    absent: &BTreeSet<String>,
) -> Result<()> {
    if let Some(a) = layout.areas.iter().find(|a| a.fs_uuid == area) {
        // The disks of a cache are compared whenever it is assembled.
        if !a.legs.iter().any(|leg| leg == guid) {
            return Ok(());
        }
        let mut stayed = BTreeSet::new();
        let mut newest = 0;
        let mut own = None;
        for m in layout
            .members
            .iter()
            .filter(|m| a.legs.contains(&m.records_guid) && !absent.contains(&m.records_guid))
        {
            let dev = activation::lv_path(pool, m, area);
            if !Path::new(&dev).try_exists().map_err(unavailable)? {
                return Err(unavailable("a disk of the folder is not open"));
            }
            let sb = command("btrfs", &["inspect-internal", "dump-super", &dev])?;
            let (devid, uuid) = activation::super_identity(&sb, area)?;
            require(
                a.devices
                    .get(&m.records_guid)
                    .is_some_and(|d| d.devid == devid && d.uuid == uuid),
                "a different volume came back",
            )?;
            let commit = commit_of(&dev, area)?;
            newest = newest.max(commit[0]);
            if m.records_guid == guid {
                own = Some(commit);
            } else if !back.contains(&m.records_guid) {
                stayed.insert(commit);
            }
        }
        let own = own.ok_or_else(|| unavailable("returned disk without its volume"))?;
        if stayed.is_empty() {
            if a.legs.iter().any(|leg| absent.contains(leg)) {
                return Err(unavailable("another disk could hold newer files"));
            }
            // All of them were gone together. That is no different from a
            // power cut, and their open epoch is verified before any write.
            return require(newest - own[0] <= 1, "an older copy came back");
        }
        stayed.insert(own);
        return require(stayed.len() == 1 && own[3] == 0, "copies of different age");
    }
    if let Some(set) = layout.parity_sets.iter().find(|p| p.fs_uuid == area) {
        let whole = set;
        let mut set = whole.clone();
        // The same goes for the disks of its cache.
        let tiers = set.extra_tiers.iter().flat_map(|t| &t.members);
        if !set
            .members
            .iter()
            .chain(tiers)
            .any(|m| m.member_guid == guid)
        {
            return Ok(());
        }
        // One that is older must not speak against another that is current.
        let stayed = set
            .members
            .iter()
            .any(|m| !back.contains(&m.member_guid) && !absent.contains(&m.member_guid));
        let tiers = set.extra_tiers.iter_mut().flat_map(|t| &mut t.members);
        for m in set.members.iter_mut().chain(tiers) {
            m.absent.0 |= stayed && m.member_guid != guid && back.contains(&m.member_guid);
        }
        return parity::same_age(pool, &set, &layout.members).or_else(|e| {
            if e.0 == "storage-state-unavailable" || !absent.is_empty() {
                return Err(e);
            }
            parity::reunite(pool, whole, &layout.members, back)
        });
    }
    // The two sides of a Fast mirror are compared whenever it is assembled.
    Ok(())
}

const SPARES_SHOWN: i64 = 7 * 24 * 3600;

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct SpareGone {
    at: i64,
    name: String,
    by_id: String,
}

fn spares_path(pool: &str) -> String {
    format!("pools/{pool}/spares-gone")
}

/// Disks without files that went missing lately and are still away.
pub(super) fn spares_gone(j: &Journal, pool: &str) -> Result<Vec<String>> {
    let path = spares_path(pool);
    if !j.exists(&path)? {
        return Ok(vec![]);
    }
    let gone: Vec<SpareGone> = j.single(&path)?;
    let now = crate::storage::now();
    Ok(gone
        .into_iter()
        .filter(|d| now - d.at < SPARES_SHOWN && !Path::new(&d.by_id).exists())
        .map(|d| d.name)
        .collect())
}

impl Store {
    /// Homes can go on without a member as long as nothing else is unsettled.
    pub(super) fn survivable(&self, pool: &str, h: &super::store::History) -> Result<bool> {
        Ok(!self.journal.rescue
            && !h.destroyed
            && h.settled()
            && h.head.is_some()
            && self.pending_job(pool)?.is_none()
            && super::cache_replace::pending(self, pool)?.is_none()
            && parity::reshape::pending_job(&self.journal, pool)?.is_none())
    }

    /// Whether the pool opens only once a person does something: no disk is
    /// attached, or its key is needed.
    pub(super) fn waits_for_owner(&self, pool: &str) -> Result<bool> {
        let head: Option<super::store::Decision> =
            self.journal.single(&super::store::head(pool))?;
        let Some(head) = head else { return Ok(false) };
        Ok(!head.required.iter().any(attached)
            || crypto::status(&self.journal, pool, &head.required)?["locked"] == true)
    }

    pub(super) fn member_gone(&self, pool: &str) -> Result<bool> {
        Ok(!self.members_gone(pool)?.is_empty())
    }

    fn members_gone(&self, pool: &str) -> Result<BTreeSet<String>> {
        let head: Option<super::store::Decision> =
            self.journal.single(&super::store::head(pool))?;
        let required = head.map(|h| h.required).unwrap_or_default();
        let gone: BTreeSet<String> = required
            .iter()
            .filter(|m| !attached(m))
            .map(|m| m.records_guid.clone())
            .collect();
        Ok(if gone.len() < required.len() {
            gone
        } else {
            BTreeSet::new()
        })
    }

    /// Whether a member is gone that was still there at the last call.
    pub(super) fn member_left(&self, pool: &str) -> Result<bool> {
        static GONE: Mutex<BTreeMap<String, BTreeSet<String>>> = Mutex::new(BTreeMap::new());
        let gone = self.members_gone(pool)?;
        let mut known = GONE.lock().unwrap_or_else(|e| e.into_inner());
        let before = known.insert(pool.to_owned(), gone.clone());
        Ok(!gone.is_subset(&before.unwrap_or_default()))
    }

    /// The name this pool had when a disk was last given up.
    pub(super) fn known_name(&self, pool: &str) -> Option<String> {
        self.journal.single(&name_path(pool)).ok()
    }

    /// The recorded layout as read from the members that are there. None if no
    /// member is missing.
    pub(super) fn without_missing(&self, pool: &str) -> Result<Option<(Revision, Box<Layout>)>> {
        let h = self.history(pool)?;
        if !self.survivable(pool, &h)? {
            return Ok(None);
        }
        let Some(head) = &h.head else {
            return Ok(None);
        };
        let mut missing = incident(&self.journal, pool)?;
        missing.retain(|g| head.required.iter().any(|m| m.records_guid == *g));
        let absent: BTreeSet<String> = head
            .required
            .iter()
            .filter(|m| !attached(m))
            .map(|m| m.records_guid.clone())
            .collect();
        if !absent.is_empty() {
            record(&self.journal, pool, &absent)?;
            missing.extend(absent);
        }
        if missing.is_empty() {
            return Ok(None);
        }
        activation::check_inventory(&head.required)?;
        activation::check_inventory(&head.retired)?;
        let mut members = Vec::new();
        // If no disk stayed, those that are back still say what they hold.
        let stayed = head
            .required
            .iter()
            .any(|m| !missing.contains(&m.records_guid));
        for m in head.required.iter().filter(|m| {
            if stayed {
                !missing.contains(&m.records_guid)
            } else {
                attached(m)
            }
        }) {
            let disk = RecordDisk::preview(m.clone())?;
            require(
                super::assembly::inspect(&h, &disk)?.state == super::MemberState::Current,
                "surviving member not current",
            )?;
            members.push(disk);
        }
        let (revision, mut layout) = self.resolution(pool, &members)?;
        layout.members.clone_from(&head.required);
        layout.retired.clone_from(&head.retired);
        let mirrors = &layout.fast_mirrors;
        let outdated = super::ssd_tier::outdated_without(pool, mirrors, &missing, &self.journal)?;
        layout.complete(self.local(pool, missing)?);
        layout.local.outdated = outdated;
        Ok(Some((revision, Box::new(layout))))
    }

    /// Nobody writes to a home while a loss it is part of is undecided.
    pub(super) fn check_home_loss(&self, pool: &str, layout: &Layout, area: &str) -> Result<()> {
        let lost = incident(&self.journal, pool)?;
        require(
            !layout.home_uses(area, |m| {
                lost.contains(m) || layout.local.missing.contains(m)
            }),
            "a disk of this storage is missing",
        )
    }

    /// Close the homes of a lost disk as long as something still holds on to it.
    pub(super) fn release_lost(&mut self, pool: &str, layout: &Layout) -> Result<()> {
        let layout = &super::disk_move::spread(self, pool, layout)?;
        for area in layout.homes().filter(|a| layout.home_degraded(a)) {
            let result: Result<()> = (|| {
                let root = writers::home_mount_path(pool, layout, area)?;
                let devs = writers::home_expected_backing_devs(pool, layout, area)?;
                let devs: Vec<&str> = devs.iter().map(String::as_str).collect();
                let stale = !layout.stale_volumes(pool, area).is_empty()
                    || super::damage::stopped(&root)?
                    || mounted(&root, area, 5)?
                        && !readiness::verify_mount_backing_device_in_set(&root, &devs)?;
                if !stale && !layout.home_closed(area) {
                    return Ok(());
                }
                if let Some(c) = writers::cohort::Cohort::lookup_home(pool, area) {
                    c.close_admission()?;
                    readiness::stop_area_folders(pool, area)?;
                    readiness::detach_area_folders(layout, area)?;
                    c.retire(self)?;
                }
                if stale {
                    release(pool, layout, area)?;
                }
                Ok(())
            })();
            if let Err(e) = result {
                tracing::warn!(pool, area, %e, "storage of a missing disk still in use");
            }
        }
        Ok(())
    }

    /// Whether a failed cache is still in use. No check can pass on it.
    pub(super) fn cache_has_to_go(&self, pool: &str, layout: &Layout) -> bool {
        layout
            .cache_attachments
            .iter()
            .any(|ca| super::ssd_tier::has_to_go(pool, ca, layout, &self.journal))
    }

    /// Whether every home is open, those of a missing disk read-only as far as
    /// they can be.
    pub(super) fn all_served(&self, pool: &str, layout: &Layout) -> Result<bool> {
        if self.cache_has_to_go(pool, layout) {
            return Ok(false);
        }
        for a in layout
            .areas
            .iter()
            .filter(|a| !layout.home_degraded(&a.fs_uuid))
        {
            if !mounted(&activation::path(pool, &a.fs_uuid), &a.fs_uuid, 5)? {
                return Ok(false);
            }
        }
        for area in layout.homes().filter(|a| layout.home_degraded(a)) {
            let root = writers::home_mount_path(pool, layout, area)?;
            if layout.home_readable(area, |m| layout.lost(m))
                && !(mounted(&root, area, 5)?
                    && (!layout.home_closed(area) || activation::option(&root, "ro")?))
                || !layout.stale_volumes(pool, area).is_empty()
            {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// Homes the owner is about to continue without these members.
    pub(super) fn release_homes(&mut self, pool: &str, lost: &BTreeSet<String>) -> Result<()> {
        let layout = self.verified_layout(pool)?;
        let mut layout = super::disk_move::spread(self, pool, &layout)?;
        layout.local.missing.extend(lost.iter().cloned());
        for area in layout
            .homes()
            .filter(|a| layout.home_uses(a, |m| lost.contains(m)))
        {
            if let Some(c) = writers::cohort::Cohort::lookup_home(pool, area) {
                require(c.close_admission()?, "writer still executing")?;
                c.forget();
            }
            release(pool, &layout, area)?;
        }
        Ok(())
    }

    /// What keeps the pool from going on without these members.
    pub(super) fn waits_for(
        &self,
        pool: &str,
        layout: &Layout,
        lost: &BTreeSet<String>,
    ) -> Result<Option<Waits>> {
        let gone = |m: &str| lost.contains(m) || layout.retired.iter().any(|r| r.records_guid == m);
        let affected: Vec<&str> = layout
            .homes()
            .filter(|home| layout.home_uses(home, |m| lost.contains(m)))
            .collect();
        let only = folder_names(layout, |area| {
            affected.contains(&area)
                && !layout.local.outdated.contains(area)
                && !layout.home_readable(area, gone)
        });
        if !only.is_empty() {
            return Ok(Some(Waits::OnlyCopy(only)));
        }
        let older = self.older_folders(pool, layout, lost)?;
        if !older.is_empty() {
            return Ok(Some(Waits::Older(older)));
        }
        let checking = |set: &super::records::ParitySet| {
            parity::session::paused(pool, &set.home_id) == Some(parity::session::Pause::Checking)
        };
        let cut_off: Vec<&str> = layout
            .parity_sets
            .iter()
            .filter(|set| affected.contains(&set.fs_uuid.as_str()) && !checking(set))
            // A lost cache takes nothing from the set itself.
            .filter(|set| layout.home_stored_on(&set.fs_uuid, |m| lost.contains(m)))
            .filter(|set| !parity::session::goes_on(&self.journal, pool, set))
            .map(|set| set.fs_uuid.as_str())
            .collect();
        let names = folder_names(layout, |area| cut_off.contains(&area));
        if !names.is_empty() {
            return Ok(Some(Waits::CutOff(names)));
        }
        let ready = !super::pool_busy(pool)
            && !super::pool_held(pool)
            && !self.has_other_job(pool)?
            // One that lost its new disk can only be given up.
            && self
                .fast_mirror_replacement(pool)?
                .is_none_or(|job| job.replacement_members.iter().any(|m| gone(m)))
            && layout.local.damaged.iter().all(|home| {
                layout.lost_only_copies(home, lost)
                    && !layout.home_stored_on(home, |m| lost.contains(m))
            })
            && affected.iter().all(|home| layout.home_readable(home, gone))
            && cut_off.is_empty()
            && !layout.parity_sets.iter().any(checking);
        Ok((!ready).then_some(Waits::Unfinished))
    }

    /// Folders that would be left with a copy that may be older. Only a person
    /// can decide to use that one.
    fn older_folders(
        &self,
        pool: &str,
        layout: &Layout,
        lost: &BTreeSet<String>,
    ) -> Result<Vec<String>> {
        let members = layout.members.iter();
        let stay: Vec<Member> = members
            .filter(|m| !lost.contains(&m.records_guid))
            .cloned()
            .collect();
        let mut areas: BTreeSet<&str> = layout
            .homes()
            .filter(|home| !layout.unproven(home, lost).is_empty())
            .collect();
        for fm in &layout.fast_mirrors {
            if super::ssd_tier::older_copy_without(pool, fm, &stay, &self.journal)?.is_some() {
                areas.insert(&fm.fs_uuid);
            }
        }
        Ok(folder_names(layout, |area| areas.contains(area)))
    }

    /// Stop everything that uses one home, so that it can be taken apart.
    pub(super) fn withdraw_home(&mut self, pool: &str, layout: &Layout, area: &str) -> Result<()> {
        if let Some(c) = writers::cohort::Cohort::lookup_home(pool, area) {
            require(c.close_admission()?, "writer still executing")?;
            readiness::stop_area_folders(pool, area)?;
            readiness::detach_area_folders(layout, area)?;
            return c.retire(self);
        }
        readiness::stop_area_folders(pool, area)?;
        readiness::detach_area_folders(layout, area)
    }

    /// The members this pool would go on without, and what keeps it from that.
    pub(super) fn waiting(&self, pool: &str) -> Result<Option<Waits>> {
        let Some((_, layout)) = self.without_missing(pool)? else {
            return Ok(None);
        };
        let lost = self.set_aside(pool)?;
        if lost.is_empty() {
            return Ok(None);
        }
        Ok(Some(
            self.waits_for(pool, &layout, &lost)?
                .unwrap_or(Waits::Pause),
        ))
    }

    /// Once disks have been missing for a while, go on without them wherever
    /// every file is still there. Nobody has to confirm that.
    pub(super) fn go_on(&mut self, pool: &str) -> Result<()> {
        let h = self.history(pool)?;
        let Some((_, layout)) = self.without_missing(pool)? else {
            if self.survivable(pool, &h)? {
                // The server can stop between a decision and this note of it.
                let lost = incident(&self.journal, pool)?;
                if let Some(epoch) = self.loss_epoch(pool)?
                    && let Some(head) = &h.head
                    && !head.required.iter().any(|m| lost.contains(&m.records_guid))
                {
                    self.acknowledge_loss(pool, &epoch)?;
                }
                losses().insert(
                    pool.to_owned(),
                    Loss {
                        complete: true,
                        ..Default::default()
                    },
                );
            }
            return Ok(());
        };
        let lost = self.set_aside(pool)?;
        // A disk that is back but was never found to be current may hold older
        // files than one that is still away.
        if !layout.local.missing.is_subset(&lost) {
            return Ok(());
        }
        if lost.is_empty()
            || !waited(pool, &lost)
            || self.waits_for(pool, &layout, &lost)?.is_some()
        {
            return Ok(());
        }
        let stay: Vec<&Member> = layout
            .members
            .iter()
            .filter(|m| !lost.contains(&m.records_guid))
            .collect();
        if stay.iter().any(|m| crypto::verify_mapper(m).is_err()) {
            return Ok(());
        }
        let key = (pool.to_owned(), "alone".to_owned());
        if !writers::due(&key) {
            return Ok(());
        }
        self.note_unreliable(pool, &lost)?;
        let decided = (|| {
            let disks = stay
                .iter()
                .map(|m| RecordDisk::preview((*m).clone()))
                .collect::<Result<Vec<_>>>()?;
            let (base, next) = self.resolution(pool, &disks)?;
            drop(disks);
            let epoch = self
                .loss_epoch(pool)?
                .ok_or_else(|| unavailable("loss not recorded"))?;
            self.release_homes(pool, &lost)?;
            for home in layout.homes().filter(|h| layout.lost_only_copies(h, &lost)) {
                super::damage::blame_cache(&self.journal, pool, home)?;
            }
            let digest = super::records::digest(&super::records::encode(&next)?);
            self.decide_without(pool, &base, &next, &digest, Some(&epoch))
        })();
        writers::settled(key, decided.is_err());
        decided?;
        tracing::warn!(pool, ?lost, "disks missing, saving goes on without them");
        self.note_spares(pool, &layout, &lost)?;
        Ok(())
    }

    /// The owner should hear why the pool goes on without a disk that is there.
    fn note_unreliable(&self, pool: &str, lost: &BTreeSet<String>) -> Result<()> {
        let mut all = self.unreliable(pool)?;
        let known = self.returned(pool)?;
        let before = all.len();
        all.extend(
            known
                .into_iter()
                .filter(|(id, why)| *why == Returned::Unreliable && lost.contains(id))
                .map(|(id, _)| id),
        );
        if all.len() == before {
            return Ok(());
        }
        self.journal.replace(&unreliable_path(pool), &all)
    }

    /// Disks this pool has given up because they kept disconnecting.
    pub(super) fn unreliable(&self, pool: &str) -> Result<BTreeSet<String>> {
        let path = unreliable_path(pool);
        if self.journal.exists(&path)? {
            self.journal.single(&path)
        } else {
            Ok(BTreeSet::new())
        }
    }

    /// The pool forgets a disk that held nothing, but its owner should hear of it.
    fn note_spares(&self, pool: &str, layout: &Layout, lost: &BTreeSet<String>) -> Result<()> {
        let path = spares_path(pool);
        let mut gone: Vec<SpareGone> = if self.journal.exists(&path)? {
            self.journal.single(&path)?
        } else {
            vec![]
        };
        let now = crate::storage::now();
        gone.retain(|d| now - d.at < SPARES_SHOWN);
        for m in &layout.members {
            let id = &m.records_guid;
            if lost.contains(id) && !layout.homes().any(|h| layout.home_uses(h, |g| g == id)) {
                gone.retain(|d| d.by_id != m.disk.by_id);
                gone.push(SpareGone {
                    at: now,
                    name: format!("{} ({})", m.disk.model.trim(), m.disk.serial),
                    by_id: m.disk.by_id.clone(),
                });
            }
        }
        self.journal.replace(&path, &gone)
    }

    /// Record on every disk that stays, then in this server's own log, that the
    /// others are gone for good. Only then are their homes opened again.
    pub(super) fn decide_without(
        &mut self,
        pool: &str,
        base: &Revision,
        layout: &Layout,
        digest: &str,
        epoch: Option<&str>,
    ) -> Result<Revision> {
        // The disks that know the name can all be missing later.
        self.journal.replace(&name_path(pool), &layout.name)?;
        let disks = layout
            .members
            .iter()
            .cloned()
            .map(RecordDisk::open)
            .collect::<Result<Vec<_>>>()?;
        let decided = self.commit_layout(
            pool,
            Some(base),
            enzimos_server_protocol::SmartOperation::SmartPoolAdjudicate,
            digest,
            layout,
            &disks,
        )?;
        drop(disks);
        if let Some(epoch) = epoch {
            self.acknowledge_loss(pool, epoch)?;
        }
        self.advance_live(base)?;
        self.follow_decision(pool)?;
        if let Some(mut job) = parity::reshape::pending_job(&self.journal, pool)? {
            job.retry(self, pool)?;
        }
        if let Some(mut job) = parity::rebuild::current(&self.journal, pool, layout)? {
            job.retry(&self.journal, pool)?;
        }
        if self.pending_job(pool)?.is_none() {
            self.activate(pool, false)?;
        }
        Ok(decided)
    }

    pub(super) fn returned(&self, pool: &str) -> Result<BTreeMap<String, Returned>> {
        let path = returned_path(pool);
        if self.journal.exists(&path)? {
            self.journal.single(&path)
        } else {
            Ok(BTreeMap::new())
        }
    }

    /// Attached disks of the open loss that nobody should go on with. One stays
    /// in if a home could not be read without it.
    pub(super) fn set_aside(&self, pool: &str) -> Result<BTreeSet<String>> {
        let Some((_, layout)) = self.without_missing(pool)? else {
            return Ok(BTreeSet::new());
        };
        let known = self.returned(pool)?;
        let (mut aside, mut back): (BTreeSet<String>, Vec<&Member>) = (BTreeSet::new(), vec![]);
        for m in &layout.members {
            if layout.local.missing.contains(&m.records_guid) {
                if attached(m) {
                    back.push(m);
                } else {
                    aside.insert(m.records_guid.clone());
                }
            }
        }
        // Older copies are the first to go.
        back.sort_by_key(|m| known.get(&m.records_guid) != Some(&Returned::Different));
        for m in back {
            aside.insert(m.records_guid.clone());
            let lost =
                |g: &str| aside.contains(g) || layout.retired.iter().any(|r| r.records_guid == g);
            let needed = layout.homes().any(|home| {
                layout.home_uses(home, |g| g == m.records_guid) && !layout.home_readable(home, lost)
            });
            if needed {
                aside.remove(&m.records_guid);
            }
        }
        Ok(aside)
    }

    /// Disks of the open loss that are back and stay in, although they could not
    /// be taken back, with the folders that can't be read without them.
    pub(super) fn needed(&self, pool: &str) -> Result<BTreeMap<String, Vec<String>>> {
        let Some((_, layout)) = self.without_missing(pool)? else {
            return Ok(BTreeMap::new());
        };
        let aside = self.set_aside(pool)?;
        let known = self.returned(pool)?;
        let retired = |g: &str| layout.retired.iter().any(|r| r.records_guid == g);
        Ok(layout
            .local
            .missing
            .iter()
            .filter(|g| !aside.contains(*g) && known.contains_key(*g))
            .map(|g| {
                let lost = |m: &str| m == g || aside.contains(m) || retired(m);
                let on = |area: &str| {
                    layout.home_uses(area, |m| m == g) && !layout.home_readable(area, lost)
                };
                (g.clone(), folder_names(&layout, on))
            })
            .filter(|(_, folders)| !folders.is_empty())
            .collect())
    }

    /// Take back missing disks that are attached again and hold the same data
    /// as the others. Everything else waits for the owner.
    pub(super) fn take_back(&mut self, pool: &str) -> Result<()> {
        let Some((_, layout)) = self.without_missing(pool)? else {
            return Ok(());
        };
        let known = self.returned(pool)?;
        let mut verdicts = known.clone();
        let back: BTreeSet<String> = layout
            .members
            .iter()
            .filter(|m| layout.local.missing.contains(&m.records_guid) && attached(m))
            .map(|m| m.records_guid.clone())
            .collect();
        verdicts.retain(|g, _| back.contains(g));
        let now = crate::storage::now();
        let path = returns_path(pool);
        let mut returns: Vec<(String, i64)> = if self.journal.exists(&path)? {
            self.journal.single(&path)?
        } else {
            Vec::new()
        };
        returns.retain(|(_, at)| (now - HOUR..=now).contains(at));
        for guid in &back {
            if returns.iter().filter(|(g, _)| g == guid).count() >= RETURNS_PER_HOUR {
                if verdicts.insert(guid.clone(), Returned::Unreliable) != Some(Returned::Unreliable)
                {
                    tracing::warn!(pool, member = %guid, "a disk keeps disconnecting");
                }
            } else if verdicts.get(guid) == Some(&Returned::Unreliable) {
                verdicts.remove(guid);
            }
        }
        let key = (pool.to_owned(), "returned".to_owned());
        {
            let mut losses = losses();
            let loss = losses.entry(pool.to_owned()).or_default();
            // Something else may have been in the way before the last start.
            if !back.is_empty() && !std::mem::replace(&mut loss.compared, true) {
                verdicts.retain(|_, why| *why != Returned::Different);
            }
            if loss.back != back {
                loss.back.clone_from(&back);
                writers::settled(key.clone(), false);
            }
        }
        let asked: BTreeSet<String> = back
            .iter()
            .filter(|g| !verdicts.contains_key(*g))
            .cloned()
            .collect();
        let compared = !asked.is_empty() && writers::due(&key);
        let same = if !compared {
            BTreeSet::new()
        } else {
            let same = self.compare(pool, &layout, &back, &asked, &mut verdicts);
            writers::settled(
                key,
                !same.as_ref().is_ok_and(|same| {
                    asked
                        .iter()
                        .all(|g| same.contains(g) || verdicts.contains_key(g))
                }),
            );
            same?
        };
        if verdicts != known {
            self.journal.replace(&returned_path(pool), &verdicts)?;
        }
        if !same.is_empty() {
            returns.extend(same.iter().map(|g| (g.clone(), now)));
            self.journal.replace(&path, &returns)?;
            let left: Vec<&String> = layout.local.missing.difference(&same).collect();
            self.journal.replace(
                &format!("pools/{pool}/loss-epoch"),
                &(super::nonce()?, left),
            )?;
            tracing::info!(pool, disks = same.len(), "missing disks are back unchanged");
        }
        if compared {
            self.activate(pool, false)?;
        }
        Ok(())
    }

    /// Returns the disks that are proven unchanged. Their homes are closed.
    fn compare(
        &mut self,
        pool: &str,
        layout: &Layout,
        back: &BTreeSet<String>,
        asked: &BTreeSet<String>,
        verdicts: &mut BTreeMap<String, Returned>,
    ) -> Result<BTreeSet<String>> {
        let layout = &super::disk_move::spread(self, pool, layout)?;
        let absent: BTreeSet<String> = layout.local.missing.difference(back).cloned().collect();
        let homes: Vec<&str> = layout
            .homes()
            .filter(|a| layout.home_uses(a, |m| asked.contains(m)))
            .collect();
        for area in &homes {
            if let Some(c) = writers::cohort::Cohort::lookup_home(pool, area) {
                require(c.close_admission()?, "writer still executing")?;
                c.forget();
            }
            release(pool, layout, area)?;
        }
        let mut same = BTreeSet::new();
        for m in layout
            .members
            .iter()
            .filter(|m| !absent.contains(&m.records_guid))
        {
            open_volumes(&self.journal, pool, m)?;
        }
        let mut moving = super::disk_move::open_job(self, pool)?;
        for guid in asked {
            if let Some(job) = &mut moving
                && layout.home_uses(&job.area_uuid, |m| m == guid)
            {
                super::disk_move::rejoin(self, job, guid)?;
            }
            let moves = moving.as_ref().map(|job| job.area_uuid.as_str());
            let result = homes
                .iter()
                .filter(|a| layout.home_uses(a, |m| m == guid) && Some(**a) != moves)
                .try_for_each(|area| unchanged(pool, layout, area, guid, back, &absent));
            match result {
                Ok(()) => {
                    same.insert(guid.clone());
                }
                Err(e) if e.0 == "storage-state-unavailable" => {
                    tracing::warn!(pool, member = %guid, %e, "returned disk not readable");
                }
                Err(e) => {
                    tracing::warn!(pool, member = %guid, %e, "returned disk not taken back");
                    verdicts.insert(guid.clone(), Returned::Different);
                }
            }
        }
        for area in &homes {
            let mut rest = layout.clone();
            rest.local.missing.retain(|g| !same.contains(g));
            release(pool, &rest, area)?;
        }
        Ok(same)
    }

    /// Why a home with a missing disk is not used normally.
    pub(super) fn returned_to(&self, pool: &str, layout: &Layout, area: &str) -> Option<Returned> {
        self.returned(pool).ok()?.into_iter().find_map(|(g, why)| {
            (layout.local.missing.contains(&g) && layout.home_uses(area, |m| m == g)).then_some(why)
        })
    }
}

fn open_volumes(j: &Journal, pool: &str, m: &Member) -> Result<()> {
    if m.luks.is_some() && crypto::verify_mapper(m).is_err() {
        crypto::discard_stale(m)?;
    }
    crypto::activate(j, pool, std::slice::from_ref(m))?;
    if lvm("pvs", &[&super::linux::pv(m)]).is_err() {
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
    }
    provision::report(pool, m)?;
    let group = provision::vg(pool, m);
    lvm_on(
        m,
        "vgchange",
        &["-ay", "--activationmode", "complete", &group],
    )?;
    Ok(())
}

fn folder_names(layout: &Layout, on: impl Fn(&str) -> bool) -> Vec<String> {
    let folders = layout.folders.iter();
    let names: BTreeSet<&String> = folders.filter(|f| on(&f.area)).map(|f| &f.name).collect();
    names.into_iter().cloned().collect()
}

/// Let go of a disk the pool no longer uses, so that it can be erased.
pub(super) fn close_volumes(pool: &str, m: &Member) -> Result<()> {
    if provision::report(pool, m).is_ok() {
        lvm_on(m, "vgchange", &["-an", &provision::vg(pool, m)])?;
    }
    crypto::discard_stale(m)
}
