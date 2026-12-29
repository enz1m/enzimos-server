//! Commit the removal of a lost home before releasing any surviving volume.
use super::activation::{lv_path, super_identity, verify_lv};
use super::jobs::{Job, Provider, Step};
use super::linux::{command, lvm};
use super::live_change::{ReclaimEntry, ReclaimLedger};
use super::provision::{report, vg};
use super::records::Revision;
use super::{Area, Assembly, Layout, Member, RecordDisk, Result, Store};
use super::{invalid, require, unavailable};
use enzimos_server_protocol::{SmartOperation, SmartPreset};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::path::Path;

pub(super) fn is_lost(layout: &Layout, a: &Area) -> bool {
    // A failed probe is not permission to discard a striped home.
    if a.striped() {
        return false;
    }
    let gone = |leg: &str| layout.retired.iter().any(|m| m.records_guid == leg);
    if a.preset == SmartPreset::Fast {
        return a.legs.iter().any(|leg| gone(leg));
    }
    !layout.home_readable(&a.fs_uuid, gone) && !layout.folders.iter().any(|f| f.area == a.fs_uuid)
}
/// A lost area that nothing was stored in.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Empty {
    /// The disks that are left show it.
    Seen,
    /// Every disk with its directory is gone, and the records list nothing.
    Recorded,
}
impl Empty {
    fn confirm(self) -> &'static str {
        match self {
            Self::Seen => "Finish the repair",
            Self::Recorded => "Remove the unreadable part",
        }
    }
}
pub(super) fn empty(store: &Store, pool: &str, l: &Layout, a: &Area) -> Option<Empty> {
    if holds_nothing(pool, l, a).unwrap_or(false) {
        return Some(Empty::Seen);
    }
    (a.preset != SmartPreset::Fast && nothing_recorded(store, pool, l, a).unwrap_or(false))
        .then_some(Empty::Recorded)
}
fn nothing_recorded(store: &Store, pool: &str, l: &Layout, a: &Area) -> Result<bool> {
    if l.folders.iter().any(|f| f.area == a.fs_uuid)
        || l.caches(&a.fs_uuid).next().is_some()
        || !l.local.missing.is_empty()
        || store.pending_job(pool)?.is_some()
        || store.has_other_job(pool)?
        || super::disk_move::open_job(store, pool)?.is_some()
        || super::folders::waiting(&store.journal, pool)?
        || !super::activation::stray(pool).is_empty()
    {
        return Ok(false);
    }
    missing_chunk(pool, l, a, true)
}

fn missing_chunk(pool: &str, l: &Layout, a: &Area, directory: bool) -> Result<bool> {
    offline(&a.fs_uuid)?;
    let mut gone = BTreeSet::new();
    let (mut paths, mut supers) = (vec![], vec![]);
    for (id, known) in &a.devices {
        if let Some(m) = l.retired.iter().find(|m| m.records_guid == *id) {
            if unplugged(m)? {
                gone.insert(known.devid);
            }
            continue;
        }
        let m = l.members.iter().find(|m| m.records_guid == *id);
        let m = m.ok_or_else(|| invalid("unknown area disk"))?;
        report(pool, m)?;
        let lv = lv_path(pool, m, &a.fs_uuid);
        verify_lv(m, &lv)?;
        let text = command("btrfs", &["inspect-internal", "dump-super", "-f", &lv])?;
        require(
            super_identity(&text, &a.fs_uuid)? == (known.devid, known.uuid.clone()),
            "unexpected filesystem leg",
        )?;
        paths.push(lv);
        supers.push(text);
    }
    let Some(first) = supers.first() else {
        require(gone.len() == a.devices.len(), "unverified missing disk")?;
        return Ok(true);
    };
    let generation = field(first, "generation");
    if generation.is_none() || supers.iter().any(|s| field(s, "generation") != generation) {
        return Err(invalid("inconsistent filesystem generations"));
    }
    let dump = |tree| {
        let mut args = vec!["inspect-internal", "dump-tree", "--noscan", "-t", tree];
        args.extend(paths.iter().map(String::as_str));
        command("btrfs", &args)
    };
    if directory {
        directory_gone(first, dump, &gone)
    } else {
        let devices = a
            .devices
            .iter()
            .map(|(id, d)| (d.devid, id.clone()))
            .collect();
        let present = l.members.iter().map(|m| m.records_guid.clone()).collect();
        let status = super::health::assess(a, &dump("chunk")?, &devices, &present, false);
        require(
            matches!(status.salvage, enzimos_server_protocol::Salvage::Known),
            "incomplete chunk inventory",
        )?;
        Ok(!status.readable)
    }
}
/// Whether no trace of the disk is left. One that is silent or gives errors can
/// still have what the others lack.
fn unplugged(m: &Member) -> Result<bool> {
    Ok(!m.disk.serial.is_empty() && !connected(m)?)
}
/// The given-up disks of a lost area that are connected again. They may still
/// have its files.
pub(super) fn back<'a>(l: &'a Layout, a: &Area) -> Result<Vec<&'a Member>> {
    given_up_and_back(l, |id| a.legs.iter().any(|leg| leg == id))
}
fn given_up_and_back(l: &Layout, had: impl Fn(&str) -> bool) -> Result<Vec<&Member>> {
    let mut back = Vec::new();
    for m in l.retired.iter().filter(|m| had(&m.records_guid)) {
        if connected(m)? {
            back.push(m);
        }
    }
    Ok(back)
}
pub(super) const REMOVE_FOLDER: &str = "Remove lost folder";
// An offline mirror cannot gain chunks between page visits. Review and execution
// still read the current disks before giving up any files.
fn missing_for_page(pool: &str, l: &Layout, a: &Area) -> Option<(bool, bool)> {
    use std::sync::{Mutex, mpsc};
    type Answer = (Vec<String>, Option<(bool, bool)>, std::time::Instant);
    static CHECKED: Mutex<std::collections::BTreeMap<String, Answer>> =
        Mutex::new(std::collections::BTreeMap::new());
    let key = format!("{pool}/{}", a.fs_uuid);
    let Ok(guard) = super::linux::try_reserve_probe(&key) else {
        return None;
    };
    if !back(l, a).is_ok_and(|disks| disks.is_empty())
        || l.members.iter().any(|m| {
            a.legs.contains(&m.records_guid) && !Path::new(&lv_path(pool, m, &a.fs_uuid)).exists()
        })
    {
        return None;
    }
    let legs: Vec<_> = a
        .legs
        .iter()
        .filter(|id| l.members.iter().any(|m| m.records_guid == **id))
        .cloned()
        .collect();
    if let Some((then, lost, checked)) = CHECKED.lock().unwrap_or_else(|e| e.into_inner()).get(&key)
        && *then == legs
        && (lost.is_some() || checked.elapsed().as_secs() < 60)
    {
        return *lost;
    }
    let (send, answer) = mpsc::channel();
    let (pool, layout, area) = (pool.to_owned(), l.clone(), a.clone());
    let _ = std::thread::Builder::new().spawn(move || {
        let _guard = guard;
        let lost = missing_chunk(&pool, &layout, &area, false)
            .ok()
            .map(|missing| {
                let logged = !missing
                    && super::returned::survivor(&layout, &area).is_some_and(|m| {
                        super::activation::unreplayed(&[lv_path(&pool, m, &area.fs_uuid)])
                    });
                (missing, logged)
            });
        CHECKED
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key, (legs, lost, std::time::Instant::now()));
        let _ = send.send(lost);
    });
    answer
        .recv_timeout(std::time::Duration::from_secs(2))
        .ok()
        .flatten()
}

fn removable_home(pool: &str, l: &Layout, area: &str, page: bool, copied: bool) -> bool {
    l.home_given_up(area)
        && !l.filling(area)
        && !l.home_uses(area, |id| l.local.missing.contains(id))
        && l.homes().count() > 1
        && l.areas.iter().find(|a| a.fs_uuid == area).is_none_or(|a| {
            // A surviving leg can still contain a copy of every chunk.
            a.preset != SmartPreset::Fast
                && (a
                    .legs
                    .iter()
                    .all(|id| l.retired.iter().any(|m| m.records_guid == *id))
                    || copied
                    || if page {
                        matches!(missing_for_page(pool, l, a), Some((true, _)))
                    } else {
                        missing_chunk(pool, l, a, false).unwrap_or(false)
                    })
        })
}

fn copied_all(l: &Layout, area: &str, copied: &BTreeSet<String>) -> bool {
    let mut folders = l
        .folders
        .iter()
        .filter(|f| f.area == area && f.retained_until.is_none())
        .peekable();
    folders.peek().is_some() && folders.all(|f| copied.contains(&f.id))
}

pub(super) fn removable(
    pool: &str,
    l: &Layout,
    copied: &BTreeSet<String>,
    inventory: &mut Value,
) -> Result<Vec<Value>> {
    for a in &l.areas {
        let Some(m) = super::returned::survivor(l, a) else {
            continue;
        };
        let Some((missing, logged)) = missing_for_page(pool, l, a) else {
            continue;
        };
        for f in l
            .folders
            .iter()
            .filter(|f| f.area == a.fs_uuid && f.retained_until.is_none())
        {
            if let Some(row) = inventory["folders"]
                .as_array_mut()
                .and_then(|rows| rows.iter_mut().find(|row| row["id"] == f.id))
            {
                row["unreplayed"] = json!(logged);
                row["survivor"] = json!(if missing {
                    "incomplete"
                } else if copied.contains(&f.id) {
                    "copied"
                } else {
                    "available"
                });
                if !missing {
                    row["recovery"] = super::returned::survivor_offer(pool, m, f);
                }
            }
        }
    }
    l.homes()
        .filter(|area| removable_home(pool, l, area, true, copied_all(l, area, copied)))
        .map(|area| {
            let had = |id: &str| l.home_uses(area, |m| m == id);
            let gone = l
                .retired
                .iter()
                .map(|m| m.records_guid.as_str())
                .filter(|id| had(id));
            let back = given_up_and_back(l, had)?;
            let back = back.iter().map(|m| m.records_guid.as_str());
            Ok(json!({
                "area": area,
                "copied": copied_all(l, area, copied),
                "folders": l.folder_names(area),
                "disks": l.disk_names(gone),
                "back": l.disk_names(back),
            }))
        })
        .collect()
}

pub(super) fn plan_removal(
    store: &Store,
    pool: &str,
    l: &Layout,
    area: &str,
) -> Result<Vec<ReclaimEntry>> {
    require(
        removable_home(
            pool,
            l,
            area,
            false,
            copied_all(l, area, &super::returned::copied(&store.journal, pool, l)),
        ),
        "This folder isn't lost, so it can't be removed this way.",
    )?;
    require(
        given_up_and_back(l, |id| l.home_uses(area, |m| m == id))?.is_empty(),
        "A disk with parts of this folder is connected again. Take it out first to give up the files for good.",
    )?;
    require(!store.has_active_job(pool)?, super::BUSY)?;
    let mut volumes = Vec::new();
    let mut add = |id: &str, lv_name: String, lv_uuid: &str| {
        if let Some(m) = l.members.iter().find(|m| m.records_guid == id) {
            volumes.push(ReclaimEntry {
                disk_guid: id.to_owned(),
                vg_name: vg(pool, m),
                lv_name,
                lv_uuid: lv_uuid.to_owned(),
            });
        }
    };
    if let Some(a) = l.areas.iter().find(|a| a.fs_uuid == area) {
        own_caches(store, pool, l, a)?;
        for m in l
            .members
            .iter()
            .filter(|m| a.legs.contains(&m.records_guid))
        {
            let uuid =
                identity(store, pool, m, a)?.ok_or_else(|| invalid("missing folder volume"))?;
            add(&m.records_guid, format!("a{area}"), &uuid);
        }
    }
    if let Some(fm) = l.fast_mirrors.iter().find(|f| f.fs_uuid == area) {
        let parts = fm.ssd_side.union(&fm.hdd_side).cloned().collect();
        for part in super::linux::old_stripe(pool, &without(l, area), &fm.home_id, &parts)? {
            add(&part.disk_guid, part.lv_name, &part.lv_uuid);
        }
    }
    for set in l.parity_sets.iter().filter(|p| p.fs_uuid == area) {
        for (tier, members) in set.groups() {
            for m in members {
                let name = super::parity::span::tier_lv_name(&set.home_id, tier);
                add(&m.member_guid, name, &m.lv_uuid);
            }
        }
    }
    for cache in l.caches(area) {
        for (id, lv_uuid) in &cache.cache_lv_uuids {
            add(id, super::ssd_tier::cache_lv_name(&cache.home_id), lv_uuid);
        }
    }
    require(
        volumes.iter().all(|v| !v.lv_uuid.is_empty()),
        "The parts of this folder can't be told apart from other data, so nothing was removed.",
    )?;
    Ok(volumes)
}
fn connected(m: &Member) -> Result<bool> {
    if Path::new(&format!("/dev/disk/by-partuuid/{}", m.records_guid)).exists()
        || Path::new(&m.disk.by_id).exists()
    {
        return Ok(true);
    }
    if m.disk.serial.is_empty() {
        return Ok(false);
    }
    for link in std::fs::read_dir("/dev/disk/by-id").map_err(unavailable)? {
        let name = link.map_err(unavailable)?.file_name();
        if name.to_string_lossy().contains(&m.disk.serial) {
            return Ok(true);
        }
    }
    Ok(false)
}
fn field(text: &str, key: &str) -> Option<u64> {
    text.lines().find_map(|line| {
        let mut words = line.split_whitespace();
        (words.next() == Some(key)).then(|| words.next()?.parse().ok())?
    })
}
/// Follows the way to the top directory. Only a block whose every copy was on
/// one of these disks proves that it can't be read again.
fn directory_gone(
    superblock: &str,
    dump: impl Fn(&'static str) -> Result<String>,
    gone: &BTreeSet<u64>,
) -> Result<bool> {
    let lost = |chunks: &str, block: Option<u64>| -> Result<bool> {
        let at = block.ok_or_else(|| invalid("unknown btrfs block"))?;
        let chunks = super::health::listed(chunks)?;
        let chunk = chunks
            .iter()
            .find(|c| (c.logical..c.logical + c.length).contains(&at))
            .ok_or_else(|| invalid("unknown btrfs chunk"))?;
        Ok(chunk.stripes.iter().all(|(id, _)| gone.contains(id)))
    };
    let (_, system) = superblock
        .split_once("sys_chunk_array")
        .ok_or_else(|| invalid("no system chunks"))?;
    let system = system.split("backup_roots").next().unwrap_or_default();
    if lost(system, field(superblock, "chunk_root"))? {
        return Ok(true);
    }
    let chunks = dump("chunk")?;
    if lost(&chunks, field(superblock, "root"))? {
        return Ok(true);
    }
    let roots = dump("root")?;
    let top = roots.split_once("key (FS_TREE ROOT_ITEM 0)");
    if field(superblock, "root_level") != Some(0) || has_subvolume(&keys(&roots)) {
        return Ok(false);
    }
    let block = top.and_then(|(_, item)| {
        let mut words = item.split_whitespace().skip_while(|w| *w != "bytenr");
        words.nth(1)?.parse().ok()
    });
    lost(&chunks, block)
}
fn lost<'a>(layout: &'a Layout, id: &str) -> Result<&'a Area> {
    layout
        .areas
        .iter()
        .find(|a| a.fs_uuid == id && is_lost(layout, a))
        .ok_or_else(|| invalid("no adjudicated loss"))
}
/// Whether the disks that are left show that nothing was stored in a lost area.
/// Each of them can have the whole directory, though not whole files.
fn holds_nothing(pool: &str, l: &Layout, a: &Area) -> Result<bool> {
    if l.folders.iter().any(|f| f.area == a.fs_uuid) {
        return Ok(false);
    }
    offline(&a.fs_uuid)?;
    // Also verifies that these are the disks of this area.
    let paths = super::activation::probe(pool, l, a)?.paths;
    let dump = |tree| {
        let mut args = vec!["inspect-internal", "dump-tree", "--noscan", "-t", tree];
        args.extend(paths.iter().map(String::as_str));
        command("btrfs", &args)
    };
    Ok(nothing_in(&dump("root")?, &dump("5")?))
}
fn keys(dump: &str) -> Vec<&str> {
    dump.lines()
        .filter(|line| line.trim_start().starts_with("item "))
        .filter_map(|line| line.split_once("key (")?.1.split_once(')'))
        .map(|(key, _)| key)
        .collect()
}
fn has_subvolume(roots: &[&str]) -> bool {
    roots
        .iter()
        .any(|key| key.contains(" ROOT_ITEM ") && key.starts_with(|c: char| c.is_ascii_digit()))
}
/// No subvolume, and nothing in the top directory.
fn nothing_in(roots: &str, top: &str) -> bool {
    let (roots, top) = (keys(roots), keys(top));
    roots.contains(&"FS_TREE ROOT_ITEM 0")
        && !has_subvolume(&roots)
        && top == ["256 INODE_ITEM 0", "256 INODE_REF 256"]
}
fn offline(id: &str) -> Result<()> {
    require(!super::linux::in_use(id)?, "Fast area mounted")
}
fn identity(store: &Store, pool: &str, m: &Member, a: &Area) -> Result<Option<String>> {
    report(pool, m)?;
    let lv = format!("a{}", a.fs_uuid);
    let list = lvm(
        "lvs",
        &[
            "--noheadings",
            "--separator",
            "|",
            "--units",
            "b",
            "--nosuffix",
            "-o",
            "lv_name,lv_uuid,vg_uuid,lv_tags,segtype,lv_size",
            &vg(pool, m),
        ],
    )?;
    let mut found = None;
    for line in list.lines() {
        let c = line.split('|').map(str::trim).collect::<Vec<_>>();
        require(c.len() == 6, "incomplete LV report")?;
        if c[0] == lv {
            let bytes = c[5].parse::<u64>().map_err(invalid)?;
            require(
                found.is_none()
                    && !c[1].is_empty()
                    && c[2] == m.vg_uuid
                    && c[3].split(',').any(|tag| tag == "enz_lv")
                    && c[4] == "linear"
                    && (bytes == a.devices[&m.records_guid].bytes
                        || store.lost_target(pool, &a.fs_uuid, &m.records_guid)? == Some(bytes)),
                "unverified Fast leg",
            )?;
            found = Some(c[1].to_owned());
        }
    }
    Ok(found)
}
/// The SSD cache of a lost area goes with it. What is erased has to be recorded
/// as the part of this cache alone.
fn own_caches(store: &Store, pool: &str, l: &Layout, a: &Area) -> Result<()> {
    use super::ssd_tier::cache_lv_name;
    for cache in l.caches(&a.fs_uuid) {
        let name = cache_lv_name(&cache.home_id);
        let same = |c: &&super::ssd_tier::CacheAttachmentRecord| cache_lv_name(&c.home_id) == name;
        let here = |id: &&String| l.members.iter().any(|m| m.records_guid == **id);
        require(
            !cache.lv_tag.is_empty()
                && l.cache_attachments.iter().filter(same).count() == 1
                && (cache.cache_members.iter().filter(here))
                    .all(|id| cache.cache_lv_uuids.contains_key(id)),
            "The SSD cache of this folder can't be told apart from other data, so nothing was removed.",
        )?;
        require(!store.has_other_job(pool)?, super::BUSY)?;
    }
    Ok(())
}
/// The records without this area and everything that belongs only to it.
pub(super) fn without(l: &Layout, area: &str) -> Layout {
    let mut next = l.clone();
    let caches: BTreeSet<_> = l.caches(area).map(|c| c.home_id.clone()).collect();
    next.cache_attachments
        .retain(|c| !caches.contains(&c.home_id));
    next.areas.retain(|a| a.fs_uuid != area);
    next.fast_mirrors.retain(|f| f.fs_uuid != area);
    next.parity_sets.retain(|p| p.fs_uuid != area);
    next.folders.retain(|f| f.area != area);
    next.clear_writer_home(area);
    next
}
pub(super) fn plan(store: &Store, pool: &str, l: &Layout, p: &Value) -> Result<Vec<Step>> {
    let a = lost(l, p["area"].as_str().unwrap_or_default())?;
    require(
        store.fast_mirror_replacement(pool)?.is_none(),
        "The new disk of a Fast mirror is not complete yet. Try again when it is.",
    )?;
    let empty = empty(store, pool, l, a);
    require(
        empty.is_some() || a.preset == SmartPreset::Fast,
        "This part of the pool may not be empty.",
    )?;
    require(
        p["confirm"] == l.name && p["discard"] == empty.map_or("Discard Fast data", Empty::confirm),
        "confirm permanent Fast data loss",
    )?;
    offline(&a.fs_uuid)?;
    own_caches(store, pool, l, a)?;
    let mut volumes = std::collections::BTreeMap::new();
    for m in l
        .members
        .iter()
        .filter(|m| a.legs.contains(&m.records_guid))
    {
        volumes.insert(
            m.records_guid.clone(),
            identity(store, pool, m, a)?.ok_or_else(|| invalid("missing Fast LV"))?,
        );
    }
    Ok(vec![Step::DiscardFast {
        area: a.fs_uuid.clone(),
        volumes,
    }])
}
pub(super) fn fenced(j: &Job, id: &str) -> Result<()> {
    lost(&j.layout, id)?;
    offline(id)?;
    for f in j.layout.folders.iter().filter(|f| f.area == id) {
        require(
            !super::readiness::published(&f.id)? && super::linux::inactive(&f.id)?,
            "Fast consumer active",
        )?;
    }
    Ok(())
}
impl Store {
    /// Takes a lost folder off the records while the others stay open.
    pub(super) fn remove_lost_home(
        &mut self,
        base: &Revision,
        l: &Layout,
        area: &str,
        digest: &str,
        volumes: Vec<ReclaimEntry>,
    ) -> Result<()> {
        let pool = &base.pool;
        require(
            plan_removal(self, pool, l, area)? == volumes,
            super::PLAN_CHANGED,
        )?;
        super::absence::close(pool, l, area)?;
        // Recorded first, so that a restart after the decision still frees them.
        let path = format!("pools/{pool}/reclaim-ledger");
        let mut reclaim: ReclaimLedger = if self.journal.exists(&path)? {
            self.journal.single(&path)?
        } else {
            ReclaimLedger::default()
        };
        reclaim
            .entries
            .retain(|e| !volumes.iter().any(|v| v.lv_uuid == e.lv_uuid));
        reclaim.entries.extend(volumes);
        self.journal.replace(&path, &reclaim)?;
        let mut next = Box::new(without(l, area));
        let disks = next.members.iter().cloned().map(RecordDisk::open);
        let disks = disks.collect::<Result<Vec<_>>>()?;
        let operation = SmartOperation::SmartFastDiscard;
        super::workloads::record_removal(self, pool, area, digest)?;
        self.commit(pool, Some(base), operation, digest, &next, &disks)?;
        drop(disks);
        super::failpoint("lost-folder-removed")?;
        // The folder is gone now, so nothing below may report a failure.
        let mut finish = || -> Result<()> {
            self.advance_live(base)?;
            for f in l.folders.iter().filter(|f| f.area == area) {
                super::readiness::forget_export(&f.id)?;
            }
            let mut ledger = self.admission_ledger()?;
            if let Some(set) = l.parity_sets.iter().find(|p| p.fs_uuid == area) {
                ledger
                    .mappings
                    .remove(&format!("{pool}:{}:steady", set.home_id));
                super::parity::rebuild::forget_removed(&self.journal, pool, &set.home_id)?;
            }
            if let Some(fm) = l.fast_mirrors.iter().find(|f| f.fs_uuid == area) {
                ledger.release_dedicated_home(&fm.home_id);
                ledger
                    .fast_mirrors
                    .remove(&format!("{pool}:{}:fast-mirror", fm.home_id));
            } else if l
                .areas
                .iter()
                .any(|a| a.fs_uuid == area && a.exclusive_folder.is_some())
            {
                ledger.release_dedicated_home(area);
            }
            for cache in l.caches(area) {
                ledger
                    .cache_attachments
                    .remove(&format!("{pool}:{}:cache", cache.home_id));
            }
            self.save_admission_ledger(&ledger)?;
            super::pool_check::forget(&self.journal, pool, area)?;
            self.settle_device_change(pool, &mut next)?;
            super::store::invalidate_free_extents(pool);
            Ok(())
        };
        if let Err(e) = finish() {
            tracing::warn!(pool, area, %e, "a removed folder is not fully cleared away");
        }
        Ok(())
    }
    pub(super) fn discard_fast(&mut self, j: &Job, provider: &mut impl Provider) -> Result<()> {
        let [Step::DiscardFast { area, volumes }] = j.steps.as_slice() else {
            return Err(invalid("missing discard evidence"));
        };
        let a = lost(&j.layout, area)?;
        let base = j.base.as_ref().ok_or_else(|| invalid("missing base"))?;
        let pool = &j.pool;
        require(
            matches!(self.reconcile(pool)?,Assembly::Fenced(ref id) if id==&j.id),
            "discard not fenced",
        )?;
        fenced(j, area)?;
        let next = without(&j.layout, area);
        let disks = next
            .members
            .iter()
            .cloned()
            .map(RecordDisk::open)
            .collect::<Result<Vec<_>>>()?;
        if self.history(pool)?.tip() == Some(base) {
            self.execute(j, provider)?;
            self.commit_layout(pool, Some(base), j.operation, &j.plan_digest, &next, &disks)?;
        }
        let (r, actual) = self.resolution(pool, &disks)?;
        require(
            actual == next
                && r.generation == base.generation + 1
                && r.parent.as_ref() == Some(&base.digest),
            "discard diverged",
        )?;
        for m in next
            .members
            .iter()
            .filter(|m| a.legs.contains(&m.records_guid))
        {
            report(pool, m)?;
            let device = super::linux::open_pv(m)?;
            if let Some(uuid) = identity(self, pool, m, a)? {
                require(
                    volumes.get(&m.records_guid) == Some(&uuid),
                    "Fast LV changed",
                )?;
                fenced(j, area)?;
                let lv = format!("{}/a{area}", vg(pool, m));
                lvm("lvchange", &["-an", &lv])?;
                require(
                    identity(self, pool, m, a)?.as_ref() == Some(&uuid),
                    "Fast LV changed",
                )?;
                lvm("lvremove", &["--yes", &lv])?;
                require(identity(self, pool, m, a)?.is_none(), "Fast LV not removed")?;
            }
            // Absence proves the live map only. Retry the flush even when
            // lvremove succeeded in an earlier process.
            super::failpoint("discard-flush")?;
            device.sync_all().map_err(super::unavailable)?;
        }
        for cache in j.layout.caches(area) {
            super::ssd_tier::reclaim_cache_lvs_guarded(
                pool,
                &cache.home_id,
                &cache.lv_tag,
                &cache.cache_members,
                &cache.cache_lv_uuids,
                &next,
            )?;
        }
        super::pool_check::forget(&self.journal, pool, area)?;
        self.end_job(j)?;
        drop(disks);
        self.after_repair(pool)
    }
}

#[cfg(test)]
mod tests {
    use super::{directory_gone, nothing_in};
    use crate::storage::smart_pools::invalid;

    #[test]
    fn a_shared_home_needs_a_finished_copy_of_each_folder() {
        let (_dir, _, _, mut l, _, _) = super::super::tests::setup();
        let area = l.areas[0].fs_uuid.clone();
        let mut copied = std::collections::BTreeSet::new();
        for (index, name) in ["photos", "music"].into_iter().enumerate() {
            l.folders.push(super::super::Folder {
                id: name.into(),
                name: name.into(),
                area: area.clone(),
                subvolume_id: 257 + index as u64,
                subvolume_uuid: super::super::nonce().unwrap(),
                grants: vec![],
                snapshots: vec![],
                previous_versions: None,
                retained_from: None,
                retained_until: None,
            });
            assert!(!super::copied_all(&l, &area, &copied));
            l.folders[index].retained_until = Some(1);
            assert_eq!(super::copied_all(&l, &area, &copied), index > 0);
            l.folders[index].retained_until = None;
            copied.insert(name.into());
            assert!(super::copied_all(&l, &area, &copied));
        }
    }

    #[test]
    fn a_protected_home_needs_permanent_loss_and_another_home_to_keep() {
        let (_dir, _, _, mut l, _, _) = super::super::tests::setup();
        let area = l.areas[0].fs_uuid.clone();
        let mut other = l.areas[0].clone();
        other.fs_uuid = "other".into();
        l.areas.push(other);
        l.retired.push(l.members.pop().unwrap());
        l.local.missing.insert(l.members[0].records_guid.clone());
        assert!(!super::removable_home("pool", &l, &area, false, false));
        l.local.missing.clear();
        l.retired.push(l.members.pop().unwrap());
        assert!(super::removable_home("pool", &l, &area, false, false));
        l.areas.pop();
        assert!(!super::removable_home("pool", &l, &area, false, false));
    }

    #[test]
    fn a_directory_is_gone_only_with_every_disk_that_had_it() {
        let chunk = |at: u64, kind: &str, on: [u64; 2]| {
            format!(
                "\titem 0 key (FIRST_CHUNK_TREE CHUNK_ITEM {at}) itemoff 1 itemsize 112\n\t\tlength 1000 owner 2 stripe_len 65536 type {kind}|RAID1\n\t\tio_align 65536 io_width 65536 sector_size 4096\n\t\tnum_stripes 2 sub_stripes 1\n\t\t\tstripe 0 devid {} offset 1\n\t\t\tdev_uuid a\n\t\t\tstripe 1 devid {} offset 1\n\t\t\tdev_uuid b\n",
                on[0], on[1]
            )
        };
        let system = chunk(1000, "SYSTEM", [1, 2]);
        let superblock = format!(
            "generation\t\t9\nroot\t\t\t3000\nroot_level\t\t0\nchunk_root\t\t1000\nsys_chunk_array[2048]:\n{system}backup_roots[4]:\n"
        );
        let chunks = format!(
            "leaf 1000 items 3 free space 1\n{system}{}{}",
            chunk(3000, "METADATA", [2, 3]),
            chunk(5000, "METADATA", [3, 4])
        );
        let top = "\titem 3 key (FS_TREE ROOT_ITEM 0) itemoff 1 itemsize 439\n\t\tgeneration 9 root_dirid 256 bytenr 5000 byte_limit 0\n";
        let folder = "\titem 4 key (256 ROOT_ITEM 0) itemoff 1 itemsize 439\n";
        let gone = |roots: &str, disks: &[u64]| {
            let dump = |tree| match tree {
                "chunk" => Ok(chunks.clone()),
                "root" => Ok(roots.to_owned()),
                _ => Err(invalid("unexpected tree")),
            };
            directory_gone(&superblock, dump, &disks.iter().copied().collect()).unwrap_or(false)
        };
        for disks in [[1, 2], [2, 3], [3, 4]] {
            assert!(gone(top, &disks));
        }
        assert!(!gone(top, &[1, 3]));
        assert!(!gone(top, &[2, 4]));
        assert!(!gone(&format!("{top}{folder}"), &[3, 4]));
        assert!(!gone("", &[3, 4]));
    }

    #[test]
    fn only_an_area_without_folders_and_files_is_empty() {
        let roots = "\titem 3 key (FS_TREE ROOT_ITEM 0) itemoff 14949 itemsize 439\n\t\tlocation key (256 ROOT_ITEM 0) type DIR\n";
        let folder = "\titem 13 key (256 ROOT_ITEM 0) itemoff 12055 itemsize 439\n";
        let top = "\titem 0 key (256 INODE_ITEM 0) itemoff 16123 itemsize 160\n\titem 1 key (256 INODE_REF 256) itemoff 16111 itemsize 12\n";
        let file = "\titem 2 key (256 DIR_ITEM 3997812933) itemoff 16048 itemsize 63\n";
        assert!(nothing_in(roots, top));
        assert!(!nothing_in(&format!("{roots}{folder}"), top));
        assert!(!nothing_in(roots, &format!("{top}{file}")));
        assert!(!nothing_in("", ""));
    }
}
