//! Rebuilds the parity slices of a lost disk on a spare. The surviving disks
//! are the only source: the new slice always starts empty and is added as a new
//! member, so md can never trust old blocks on it.
use super::super::journal::{IntentMount, Journal};
use super::super::records::{Snapshot, TierKind};
use super::super::ssd_tier::{CacheAttachmentRecord, CacheOwnership};
use super::super::writers::recent::errors_of;
use super::super::writers::stripes::Stripes;
use super::super::{Layout, RecordDisk, Store, guard, policy::DiskScope};
use super::super::{damage, media};
use super::missed::Marks;
use super::*;
use enzimos_server_protocol::{SmartOperation, SmartPreset};
use serde_json::Value;
use std::collections::BTreeMap;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::sync::Mutex;

const STORE_WAIT: Duration = Duration::from_secs(15 * 60);
/// A longer list of files is cut and says so.
const MAX_LIST: usize = 2 << 20;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Slice {
    progress: Option<ZeroProofProgress>,
    added: Option<ParityMember>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Home {
    id: String,
    slices: BTreeMap<u32, Slice>,
    checked: bool,
    found: bool,
    /// The folder tree itself is damaged, so the storage must not be used on.
    broken: bool,
    /// The owner saw the damaged files and wants to go on.
    accepted: bool,
    /// Which disk holds the slice is recorded in the pool. Only checks remain.
    committed: bool,
    /// The arrays have their protection back, so the folder can be opened.
    #[serde(default)]
    protected: bool,
    /// Members that are still connected but stopped too early to be used.
    #[serde(default)]
    outdated: usize,
    /// It only opened with a spare copy of its superblock, which still has to
    /// replace the damaged one.
    #[serde(default)]
    spare_superblock: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    stopped: Option<Stopped>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(in super::super) struct Job {
    source: String,
    target: String,
    digest: String,
    /// The owner agreed that files saved during a power loss may be damaged.
    accept_damage: bool,
    home: Option<Home>,
    failed: Option<String>,
    /// Homes whose part on the source itself is filled again.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    again: Vec<String>,
}

fn path(pool: &str) -> String {
    format!("pools/{pool}/parity-rebuild-job")
}

// Marker for forced assembly or degraded continuation before parity proof; cleared on clean check.
fn forced_path(pool: &str, home: &str) -> String {
    format!("pools/{pool}/parity-forced-{home}")
}

fn forced(j: &Journal, pool: &str, home: &str) -> Result<bool> {
    let key = forced_path(pool, home);
    Ok(session::unproven(j, pool, home) || j.exists(&key)? && j.single(&key)?)
}

/// Remembers that contents computed for a missing disk can be wrong.
pub(in super::super) fn note_forced(j: &Journal, pool: &str, home: &str) -> Result<()> {
    j.replace(&forced_path(pool, home), &true)
}

pub(super) fn check_all(
    j: &Journal,
    pool: &str,
    l: &Layout,
    set: &ParitySet,
    digest: &str,
) -> Result<()> {
    let target = set
        .members
        .iter()
        .find(|m| l.members.iter().any(|d| d.records_guid == m.member_guid))
        .ok_or_else(|| invalid("no parity disk is left"))?;
    Job {
        source: String::new(),
        target: target.member_guid.clone(),
        digest: digest.into(),
        accept_damage: true,
        home: Some(Home {
            id: set.home_id.clone(),
            slices: BTreeMap::new(),
            checked: false,
            found: false,
            broken: false,
            accepted: false,
            committed: true,
            protected: true,
            outdated: 0,
            spare_superblock: false,
            stopped: None,
        }),
        failed: None,
        again: vec![],
    }
    .save(j, pool)
}

// Keep findings after repair so the owner can identify files to restore.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(in super::super) struct Findings {
    damaged: Vec<String>,
    /// Files without checksums. Damage in them can't be recognised.
    unchecked: Vec<String>,
    unlisted: u64,
    unsaved: bool,
    /// The disks this storage went on without. They may hold good copies.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    without: BTreeSet<String>,
    /// The owner removed a list of damaged files. Those disks still count.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    removed: bool,
    /// The file system in which a full check tied all damage to these files, or
    /// to space that no file uses any more.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    tied: Option<String>,
}

impl Findings {
    /// The file system where reading these files explains damaged blocks.
    fn explains(&self) -> Option<&str> {
        self.tied.as_deref().filter(|_| !self.damaged.is_empty())
    }
    /// Whether another disk may hold a good copy of one of these files.
    fn names_damage(&self) -> bool {
        self.removed || !self.damaged.is_empty() || self.unlisted > 0
    }
    fn worth_a_look(&self) -> bool {
        !self.damaged.is_empty() || !self.unchecked.is_empty() || self.unlisted > 0
    }
    pub(in super::super) fn summary(&self) -> Value {
        serde_json::json!({
            "damaged": self.damaged.len(),
            "unchecked": self.unchecked.len(),
            "unlisted": self.unlisted,
            "unsaved": self.unsaved,
            "examples": self.damaged.iter().take(20).collect::<Vec<_>>(),
        })
    }
}

fn findings_path(pool: &str) -> String {
    format!("pools/{pool}/repair-findings")
}

fn all_findings(j: &Journal, pool: &str) -> Result<BTreeMap<String, Findings>> {
    let key = findings_path(pool);
    if j.exists(&key)? {
        j.single(&key)
    } else {
        Ok(BTreeMap::new())
    }
}

fn save_findings(j: &Journal, pool: &str, all: &BTreeMap<String, Findings>) -> Result<()> {
    if let Ok(mut recent) = RECENT_BLOCKS.lock() {
        recent.remove(pool);
    }
    j.replace(&findings_path(pool), all)?;
    expect_damage(j, pool)
}

pub(in super::super) fn expect_damage(j: &Journal, pool: &str) -> Result<()> {
    let all = all_findings(j, pool)?;
    super::super::writers::recent::expect(pool, all.values().filter_map(Findings::explains))
}

// Keep a short list only until the next check or change of findings.
// Losing it on restart just means checking with saving stopped.
struct DamagedBlocks {
    area: String,
    blocks: BTreeSet<u64>,
}

static RECENT_BLOCKS: Mutex<BTreeMap<String, DamagedBlocks>> = Mutex::new(BTreeMap::new());

/// A scrub of known damage raises error counts while people save. Use the
/// ordinary online check only if no file or snapshot still uses those blocks.
/// The findings stay in place until the full check succeeds.
pub(in super::super) fn needs_closed_check(
    j: &Journal,
    pool: &str,
    set: &ParitySet,
) -> Result<bool> {
    let all = all_findings(j, pool)?;
    let Some(area) = all.get(&set.home_id).and_then(|f| f.tied.as_ref()) else {
        return Ok(false);
    };
    let recent = RECENT_BLOCKS.lock().ok().and_then(|mut r| r.remove(pool));
    let dir = mount_path(pool, &set.home_id);
    Ok(!recent.is_some_and(|r| {
        r.area == *area
            && *area == set.fs_uuid
            && r.blocks
                .into_iter()
                .all(|block| damaged::users(&dir, block).is_ok_and(|files| files.is_empty()))
    }))
}

pub(in super::super) fn has_named_damage(j: &Journal, pool: &str, set: &ParitySet) -> Result<bool> {
    let all = all_findings(j, pool)?;
    Ok(all
        .get(&set.home_id)
        .is_some_and(|f| f.explains().is_some()))
}

pub(in super::super) fn name_damage(
    j: &Journal,
    pool: &str,
    layout: &Layout,
    set: &ParitySet,
    scrub: &str,
) -> Result<Option<String>> {
    let dir = mount_path(pool, &set.home_id);
    let mut blocks = BTreeSet::new();
    let found = list_damage(&dir, layout, Some(scrub), 1, Some(&mut blocks))?;
    let home = (&set.home_id[..], &set.fs_uuid[..]);
    let why = keep_damage(j, pool, home, found, gone(layout, set))?;
    if why.is_none() {
        if !blocks.is_empty()
            && blocks.len() <= 8
            && let Ok(mut recent) = RECENT_BLOCKS.lock()
            && recent.len() < 64
        {
            recent.insert(
                pool.to_owned(),
                DamagedBlocks {
                    area: set.fs_uuid.clone(),
                    blocks,
                },
            );
        }
        super::super::activation::look_ahead(pool, &set.fs_uuid, 1);
    }
    Ok(why)
}

/// The same for a home that Btrfs keeps itself. It goes by its file system.
pub(in super::super) fn name_area_damage(
    j: &Journal,
    pool: &str,
    layout: &Layout,
    area: &str,
    scrub: &str,
) -> Result<Option<String>> {
    let dir = home_dir(pool, area, area);
    let found = list_damage(&dir, layout, Some(scrub), copies(layout, area), None)?;
    keep_damage(j, pool, (area, area), found, vec![])
}

pub(in super::super) fn forget_area_damage(j: &Journal, pool: &str, area: &str) -> Result<()> {
    if !all_findings(j, pool)?.contains_key(area) {
        return Ok(());
    }
    clear_damage(j, pool, (area, area), None)
}

fn home_dir(pool: &str, home: &str, area: &str) -> String {
    if home == area {
        super::super::activation::path(pool, area)
    } else {
        mount_path(pool, home)
    }
}

fn keep_damage(
    j: &Journal,
    pool: &str,
    (home, area): (&str, &str),
    found: std::result::Result<Findings, String>,
    without: Vec<String>,
) -> Result<Option<String>> {
    let found = match found {
        Ok(found) => found,
        Err(why) => return Ok(Some(why)),
    };
    if found.damaged.is_empty() {
        clear_damage(j, pool, (home, area), Some(area.to_owned()))?;
        return Ok(None);
    }
    let mut all = all_findings(j, pool)?;
    let known = all.entry(home.to_owned()).or_default();
    known.damaged = found.damaged;
    known.unlisted = found.unlisted;
    known.tied = Some(area.to_owned());
    known.without.extend(without);
    save_findings(j, pool, &all)?;
    super::super::damage::settle_checksums(j, pool, area, &home_dir(pool, home, area))?;
    Ok(None)
}

pub(super) fn nothing_new(
    j: &Journal,
    pool: &str,
    layout: &Layout,
    set: &ParitySet,
    scrub: Option<&str>,
) -> Result<bool> {
    let all = all_findings(j, pool)?;
    let known = all.get(&set.home_id).filter(|f| f.tied.is_some());
    if scrub.is_some() && known.is_none() {
        return Ok(false);
    }
    let dir = mount_path(pool, &set.home_id);
    Ok(
        list_damage(&dir, layout, scrub, 1, None)?.is_ok_and(|found| {
            found.damaged.is_empty() && found.unlisted == 0
                || known.is_some_and(|known| {
                    found.unlisted <= known.unlisted
                        && found.damaged.iter().all(|f| known.damaged.contains(f))
                })
        }),
    )
}

fn list_damage(
    dir: &str,
    layout: &Layout,
    scrub: Option<&str>,
    copies: u64,
    blocks: Option<&mut BTreeSet<u64>>,
) -> Result<std::result::Result<Findings, String>> {
    let bad = match damaged::find(dir, scrub, copies)? {
        damaged::Damage::Files(files, bad) => {
            if let Some(blocks) = blocks {
                *blocks = bad;
            }
            files
        }
        damaged::Damage::Untied(why) => return Ok(Err(why)),
    };
    let mut found = Damage {
        root: format!("{dir}/"),
        layout,
        read: false,
        unchecked: false,
        broken: false,
        list: Findings::default(),
        room: [MAX_LIST / 2; 2],
        bad: Some(bad),
        met: BTreeSet::new(),
        striped: false,
        wanted: 0,
        blocks: BTreeSet::new(),
    };
    found.walk(Path::new(dir), 0)?;
    if !found.accounted() {
        return Ok(Err("not all damaged files could be named".into()));
    }
    Ok(Ok(found.list))
}

pub(in super::super) fn forget_damage(j: &Journal, pool: &str, set: &ParitySet) -> Result<()> {
    super::super::writers::settled((pool.to_owned(), set.fs_uuid.clone()), false);
    session::prove(j, pool, &set.home_id)?;
    let known = all_findings(j, pool)?;
    let known = known.get(&set.home_id);
    if known.is_none_or(|f| f.damaged.is_empty() && f.tied.is_none()) {
        return Ok(());
    }
    clear_damage(j, pool, (&set.home_id, &set.fs_uuid), None)
}

pub(in super::super) fn forget_removed(j: &Journal, pool: &str, home: &str) -> Result<()> {
    let mut all = all_findings(j, pool)?;
    if all.remove(home).is_none() {
        return Ok(());
    }
    save_findings(j, pool, &all)
}

fn clear_damage(
    j: &Journal,
    pool: &str,
    (home, area): (&str, &str),
    unused: Option<String>,
) -> Result<()> {
    let mut all = all_findings(j, pool)?;
    let f = all.entry(home.to_owned()).or_default();
    f.removed |= !f.damaged.is_empty() && !f.without.is_empty();
    f.damaged.clear();
    f.tied = unused;
    if f.unchecked.is_empty() {
        f.unlisted = 0;
        if f.tied.is_none() && !f.removed && !f.unsaved {
            all.remove(home);
        }
    }
    super::super::damage::settle_checksums(j, pool, area, &home_dir(pool, home, area))?;
    save_findings(j, pool, &all)
}

pub(in super::super) fn page(j: &Journal, pool: &str) -> Result<Option<Value>> {
    use super::super::writers::cohort::Cohort;
    let all = all_findings(j, pool)?;
    let open = |area: &str| Cohort::lookup_home(pool, area).is_some_and(|c| c.admitting());
    let unused = all
        .values()
        .any(|f| f.damaged.is_empty() && f.tied.as_deref().is_some_and(open));
    let Some(sum) = findings(j, pool)?.or_else(|| unused.then(Findings::default)) else {
        return Ok(None);
    };
    let mut damaged = all.values().filter(|f| !f.damaged.is_empty()).peekable();
    let mut value = sum.summary();
    value["savable"] =
        (damaged.peek().is_some() && damaged.all(|f| f.explains().is_some_and(open))).into();
    value["unused"] = unused.into();
    Ok(Some(value))
}

pub(in super::super) fn findings(j: &Journal, pool: &str) -> Result<Option<Findings>> {
    let all = all_findings(j, pool)?;
    let mut sum = Findings::default();
    for f in all.into_values() {
        sum.damaged.extend(f.damaged);
        sum.unchecked.extend(f.unchecked);
        sum.unlisted += f.unlisted;
        sum.unsaved |= f.unsaved;
    }
    Ok((sum.worth_a_look() || sum.unsaved).then_some(sum))
}

pub(in super::super) fn note_unsaved(
    j: &Journal,
    pool: &str,
    home: &str,
    unsaved: bool,
) -> Result<()> {
    let mut all = all_findings(j, pool)?;
    if all.get(home).is_some_and(|f| f.unsaved) == unsaved {
        return Ok(());
    }
    all.entry(home.to_owned()).or_default().unsaved = unsaved;
    save_findings(j, pool, &all)
}

pub(in super::super) fn unsaved_in(
    j: &Journal,
    pool: &str,
    areas: &BTreeSet<String>,
) -> Result<bool> {
    let all = all_findings(j, pool)?;
    Ok(areas.iter().any(|a| all.get(a).is_some_and(|f| f.unsaved)))
}

pub(in super::super) fn worth_keeping<'a>(
    j: &Journal,
    pool: &str,
    l: &'a Layout,
) -> Result<Vec<&'a Member>> {
    let mut ids = BTreeSet::new();
    for found in all_findings(j, pool)?.into_values() {
        if found.names_damage() {
            ids.extend(found.without);
        }
    }
    for set in &l.parity_sets {
        if may_be_damaged(j, pool, set)? {
            ids.extend(gone(l, set));
        }
    }
    let old = l.retired.iter().filter(|m| ids.contains(&m.records_guid));
    Ok(old
        .filter(|old| {
            !l.members
                .iter()
                .any(|m| m.disk.id == old.disk.id && m.disk.serial == old.disk.serial)
        })
        .collect())
}

fn gone(l: &Layout, set: &ParitySet) -> Vec<String> {
    l.retired
        .iter()
        .map(|m| m.records_guid.clone())
        .filter(|id| !slices(set, id).is_empty())
        .collect()
}

pub(in super::super) fn forget_findings(j: &Journal, pool: &str) -> Result<()> {
    let mut all = all_findings(j, pool)?;
    for (home, area) in all.iter().filter_map(|(h, f)| Some((h, f.explains()?))) {
        // These files raised the counts. From here on every new error counts.
        let dir = home_dir(pool, home, area);
        if let Err(e) = super::super::damage::settle_checksums(j, pool, area, &dir) {
            tracing::warn!(pool, home, %e, "errors of damaged files not settled");
        }
    }
    all.retain(|_, f| f.names_damage() && !f.without.is_empty());
    for f in all.values_mut() {
        *f = Findings {
            without: std::mem::take(&mut f.without),
            removed: true,
            ..Findings::default()
        };
    }
    save_findings(j, pool, &all)
}

pub(in super::super) fn pending(j: &Journal, pool: &str) -> Result<Option<Job>> {
    let key = path(pool);
    if j.exists(&key)? {
        j.single(&key)
    } else {
        Ok(None)
    }
}

pub(in super::super) fn blocks(j: &Journal, pool: &str, l: &Layout, area: &str) -> Result<bool> {
    let Some(job) = pending(j, pool)? else {
        return Ok(false);
    };
    let Some(set) = l.parity_sets.iter().find(|set| set.fs_uuid == area) else {
        return Ok(false);
    };
    if let Some(h) = job.home.as_ref().filter(|h| h.id == set.home_id) {
        if !h.committed && job.live(pool, set) {
            return Ok(false);
        }
        // A protected copy still needs a live admission. A restarted check
        // or a damaged set cannot grant it from the job record alone.
        return Ok(!(h.committed
            && h.protected
            && job.unattended()
            && !job.in_place()
            && !job.source.is_empty()
            && session::require_in_use(j, pool, set).is_ok()));
    }
    // A replacement leaves the other sets on their proven survivors until
    // their turn. In-place refills still reserve all their original slices.
    Ok(job.fills(set) && (job.in_place() || !job.unattended()))
}

pub(in super::super) fn current(j: &Journal, pool: &str, l: &Layout) -> Result<Option<Job>> {
    Ok(pending(j, pool)?.filter(|job| {
        job.stopped().is_some() || l.members.iter().any(|m| m.records_guid == job.target)
    }))
}

impl Job {
    fn save(&self, j: &Journal, pool: &str) -> Result<()> {
        j.replace(&path(pool), &Some(self))
    }
    /// Whether the new part goes where the old one of the same disk was.
    fn in_place(&self) -> bool {
        self.source == self.target
    }
    pub(in super::super) fn decision_homes(
        &self,
        layout: &Layout,
        returning: &BTreeSet<String>,
        digest: &str,
    ) -> Option<&[String]> {
        (self.in_place()
            && self.digest == digest
            && returning.contains(&self.target)
            && layout.members.iter().any(|m| m.records_guid == self.target))
        .then_some(&self.again)
    }

    fn fills(&self, set: &ParitySet) -> bool {
        if self.in_place() {
            self.again.contains(&set.home_id)
        } else {
            !slices(set, &self.source).is_empty()
        }
    }
    /// The next set that gets a new part. One that lost too many disks can't. If
    /// its old part should be filled again, it still stays on the list, because
    /// nothing else says that the part is old.
    fn next<'a>(&self, l: &'a Layout) -> Option<&'a ParitySet> {
        let can = |set: &ParitySet| self.in_place() || !l.home_given_up(&set.fs_uuid);
        l.parity_sets.iter().find(|set| self.fills(set) && can(set))
    }
    /// Whether this set lost too many disks during its repair. If the new part is
    /// `full`, it can still take the place of the one on the lost disk.
    fn lets_go(
        &self,
        l: &Layout,
        set: &ParitySet,
        full: impl FnOnce() -> Result<bool>,
    ) -> Result<bool> {
        if self.in_place() || !l.home_given_up(&set.fs_uuid) {
            return Ok(false);
        }
        let gone = |m: &str| m != self.source && l.retired.iter().any(|r| r.records_guid == m);
        Ok(!l.home_complete(&set.fs_uuid, gone) || !full()?)
    }
    fn stopped(&self) -> Option<&Stopped> {
        self.home.as_ref()?.stopped.as_ref()
    }
    pub(in super::super) fn read_view(&self, layout: &Layout, area: &str) -> Option<String> {
        let home = self.home.as_ref()?;
        let stop = home.stopped.as_ref()?;
        layout
            .parity_sets
            .iter()
            .find(|p| p.fs_uuid == area && p.home_id == home.id)?;
        Some(format!("/dev/mapper/ez-rescue-{}", stop.view))
    }
    pub(in super::super) fn another_disk(&self, request: &Value) -> bool {
        self.stopped().is_some()
            && request["member"] == self.source
            && request["target"].as_str().is_some_and(|t| t != self.target)
    }

    fn needs_review(&self) -> bool {
        self.home
            .as_ref()
            .is_some_and(|h| h.stopped.is_some() || h.found && !h.accepted)
    }
    /// The new disk is in place. What remains is a check of the files.
    pub(in super::super) fn checking(&self) -> bool {
        self.home.as_ref().is_some_and(|h| h.committed) && self.unattended()
    }
    pub(in super::super) fn unattended(&self) -> bool {
        self.failed.is_none() && !self.needs_review()
    }
    /// Whether the owner should review files that a restart closed.
    fn closed(&self, pool: &str, l: &Layout) -> Result<bool> {
        let Some(home) = self.home.as_ref().filter(|h| !h.committed || h.broken) else {
            return Ok(false);
        };
        let Some(set) = l.parity_sets.iter().find(|s| s.home_id == home.id) else {
            return Ok(false);
        };
        if let Some(stop) = self.stopped() {
            return Ok(super::super::writers::due(&stop.key(pool))
                && (!stop.scanned || !stop.mounted(pool, set)?));
        }
        Ok(self.failed.is_none() && !mounted(&mount_path(pool, &home.id), &set.fs_uuid, 5)?)
    }
    pub(in super::super) fn live(&self, pool: &str, set: &ParitySet) -> bool {
        self.unattended() && session::copying(pool, set, &self.digest, &self.target)
    }

    /// Activation must leave the array to the repair worker.
    pub(in super::super) fn holds(&self, home: &str) -> bool {
        match self.home.as_ref().filter(|h| h.id == home) {
            Some(h) => !h.protected && (!self.needs_review() || h.stopped.is_some()),
            None => self.stopped().is_none() && self.again.iter().any(|h| h == home),
        }
    }
    /// The owner went on without a lost disk, so a failed repair can go on.
    pub(in super::super) fn retry(&mut self, j: &Journal, pool: &str) -> Result<()> {
        self.failed = None;
        self.save(j, pool)
    }
    pub(in super::super) fn resume(&mut self, j: &Journal, pool: &str) -> Result<()> {
        require(
            self.stopped().is_none(),
            "A disk cannot read part of a file. Copy the files you can open to another place.",
        )?;
        if self.in_place() && self.failed.as_deref() == Some(CUT_OFF) {
            // Only the owner's explicit Continue can authorize a forced start.
            self.accept_damage = true;
        }
        if let Some(home) = &mut self.home
            && home.found
        {
            require(
                !home.broken,
                "The folder structure is damaged. Copy the files you can still open to another place first.",
            )?;
            home.accepted = true;
        }
        self.failed = None;
        self.save(j, pool)
    }
}

/// A folder that can be read while the new disk is filled.
#[derive(Clone, PartialEq)]
pub(in super::super) enum Reading {
    Open,
    /// Who still has files open, once that holds up the repair.
    Ending(Option<String>),
}
static READING: Mutex<BTreeMap<(String, String), Reading>> = Mutex::new(BTreeMap::new());

pub(in super::super) fn reading(pool: &str, area: &str) -> Option<Reading> {
    let all = READING.lock().unwrap_or_else(|e| e.into_inner());
    all.get(&(pool.to_owned(), area.to_owned())).cloned()
}

pub(super) fn note_reading(pool: &str, area: &str, now: Option<Reading>) {
    let mut all = READING.lock().unwrap_or_else(|e| e.into_inner());
    let key = (pool.to_owned(), area.to_owned());
    match now {
        Some(now) => all.insert(key, now),
        None => all.remove(&key),
    };
}

/// Whether nothing uses the array, not even a file system that was detached.
fn unused(md: &str) -> Result<bool> {
    let mut open = std::fs::File::options();
    match open.read(true).custom_flags(libc::O_EXCL).open(md) {
        Err(e) if e.raw_os_error() == Some(libc::EBUSY) => Ok(false),
        open => open.map(|_| true).map_err(unavailable),
    }
}

/// Readers would otherwise slow the repair down to a crawl. The unusual value
/// tells it from an owner's own setting, also after a restart.
fn before_readers(md: &str, on: bool) -> Result<()> {
    let (from, to) = if on {
        ("(system)", "199999")
    } else {
        ("199999 (local)", "system")
    };
    if reshape::sys(md, "sync_speed_min")?.ends_with(from) {
        std::fs::write(sysfs(md, "sync_speed_min")?, to).map_err(unavailable)?;
    }
    Ok(())
}

/// Homes whose surviving members were left in the middle of a write.
static DIRTY: Mutex<BTreeSet<(String, String)>> = Mutex::new(BTreeSet::new());

pub(super) fn note_dirty(pool: &str, home: &str, dirty: bool) {
    if let Ok(mut homes) = DIRTY.lock() {
        let key = (pool.to_owned(), home.to_owned());
        if dirty {
            homes.insert(key);
        } else {
            homes.remove(&key);
        }
    }
}

// Without a log, power loss can leave stale parity so rebuild corrupts unrelated files in the stripe.
pub(in super::super) fn may_be_damaged(j: &Journal, pool: &str, set: &ParitySet) -> Result<bool> {
    let dirty = is_dirty(pool, &set.home_id);
    let marked = session::marked(j, pool, set)
        && (!set.absent().is_empty() || session::lost_member(pool, set));
    Ok(dirty || marked || forced(j, pool, &set.home_id)?)
}

pub(in super::super) fn is_dirty(pool: &str, home: &str) -> bool {
    (DIRTY.lock()).is_ok_and(|h| h.contains(&(pool.to_owned(), home.to_owned())))
}

/// The slices a disk holds, as (tier, bytes).
pub(in super::super) fn slices(set: &ParitySet, disk: &str) -> Vec<(u32, u64)> {
    let base = set.members.iter().any(|m| m.member_guid == disk);
    base.then_some((0, set.member_bytes))
        .into_iter()
        .chain(set.extra_tiers.iter().filter_map(|t| {
            let m = t.members.iter().find(|m| m.member_guid == disk)?;
            Some((t.tier_index, t.member_bytes + m.journal_size))
        }))
        .collect()
}

/// The sets with a part on this disk that can be made again. One that lost too
/// many disks stays as it is.
pub(in super::super) fn affected<'a>(l: &'a Layout, disk: &str) -> Vec<&'a ParitySet> {
    l.parity_sets
        .iter()
        .filter(|s| !slices(s, disk).is_empty() && !l.home_given_up(&s.fs_uuid))
        .collect()
}

/// Nothing is known or suspected to be wrong with the files of this set.
fn sound(s: &Store, pool: &str, set: &ParitySet) -> Result<bool> {
    Ok(set.state == ParitySetState::Ready
        && !dual(set)
        && set.ready.is_none()
        && set.extra_tiers.is_empty()
        && !may_be_damaged(&s.journal, pool, set)?
        && !all_findings(&s.journal, pool)?.contains_key(&set.home_id)
        && !super::super::pool_check::areas_with_problems(&s.journal, pool)?.contains(&set.fs_uuid))
}

pub(super) fn open_set(s: &Store, pool: &str, set: &ParitySet) -> Result<bool> {
    Ok(sound(s, pool, set)? && session::healthy_open(&s.journal, pool, set)?)
}

fn candidate(
    s: &Store,
    pool: &str,
    layout: &Layout,
    set: &ParitySet,
    source: &str,
) -> Result<bool> {
    Ok(!layout
        .cache_attachments
        .iter()
        .any(|c| c.home_id == set.home_id)
        && set.absent().len() == 1
        && set.absent().contains(source)
        && !forced(&s.journal, pool, &set.home_id)?)
}

pub(in super::super) fn may_stay_open(
    s: &Store,
    pool: &str,
    layout: &Layout,
    set: &ParitySet,
    source: &str,
) -> Result<bool> {
    Ok(open_set(s, pool, set)? && candidate(s, pool, layout, set, source)?)
}

fn missing(l: &Layout, members: &[ParityMember], except: &str) -> usize {
    members
        .iter()
        .filter(|m| m.member_guid != except)
        .filter(|m| l.retired.iter().any(|d| d.records_guid == m.member_guid))
        .count()
}

/// Members without a place in the running array.
fn away(places: &BTreeMap<String, Option<usize>>, members: &[ParityMember], except: &str) -> usize {
    members
        .iter()
        .filter(|m| m.member_guid != except)
        .filter(|m| !matches!(places.get(&m.member_guid), Some(Some(_))))
        .count()
}

pub(in super::super) fn cached(l: &Layout, source: &str) -> Vec<String> {
    affected(l, source)
        .into_iter()
        .filter(|set| l.cache_attachments.iter().any(|c| c.home_id == set.home_id))
        .map(|set| set.home_id.clone())
        .collect()
}

/// Why the parity storage on a lost disk can't be rebuilt yet.
pub(in super::super) fn refusal(l: &Layout, source: &str) -> Option<&'static str> {
    let sets = affected(l, source);
    sets.into_iter().find_map(|set| refused(l, set, source))
}

fn refused(l: &Layout, set: &ParitySet, source: &str) -> Option<&'static str> {
    if set.state != ParitySetState::Ready {
        return Some(
            "The parity storage reported damage. Copy the files you can still open to another place first.",
        );
    }
    let lost = missing(l, &set.members, source) > usize::from(dual(set))
        || set
            .extra_tiers
            .iter()
            .any(|t| missing(l, &t.members, source) > 0);
    lost.then_some("More disks are missing than these parity folders can lose.")
}

/// Refuses what this repair can't handle before anything changes.
pub(in super::super) fn admit(
    j: &Journal,
    pool: &str,
    l: &Layout,
    source: &str,
    target: &str,
    accept_damage: bool,
) -> Result<()> {
    if let Some(reason) = refusal(l, source) {
        return Err(invalid(reason));
    }
    for set in affected(l, source) {
        require(
            slices(set, target).is_empty(),
            "This disk already holds a part of the same parity folders. Choose another one.",
        )?;
        require(
            accept_damage || !may_be_damaged(j, pool, set)?,
            "Power was lost while files were being saved. Confirm that files may be damaged.",
        )?;
    }
    Ok(())
}

pub(in super::super) fn start(
    s: &Store,
    pool: &str,
    l: &Layout,
    request: &Value,
    digest: &str,
) -> Result<()> {
    require(
        current(&s.journal, pool, l)?.is_none_or(|job| job.another_disk(request)),
        "a repair is already running",
    )?;
    let disk = |key: &str| {
        request[key]
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| invalid("missing disk"))
    };
    require(
        cached(l, &disk("member")?).is_empty(),
        "SSD cache is still attached",
    )?;
    Job {
        source: disk("member")?,
        target: disk("target")?,
        digest: digest.into(),
        accept_damage: request["acceptDamage"] == true,
        home: None,
        failed: None,
        again: vec![],
    }
    .save(&s.journal, pool)
}

const UNKNOWN_SPARE: &str = "smart-spare-unanswered";

pub(super) fn unknown_spare() -> crate::operation::Refusal {
    crate::operation::Refusal(
        UNKNOWN_SPARE,
        "The new disk is not responding. Check its connection before continuing.".into(),
    )
}

// Caller holds the pool lease, not the store.
pub(super) fn run(mount: &IntentMount, pool: &str) -> Result<()> {
    // Closed recovery reads the actual slots before deciding whether to add.
    if media::unanswered(&format!("spare {pool}"))
        || Path::new(&format!(
            "/sys/fs/cgroup/system.slice/enzimos-spare-{pool}.scope"
        ))
        .try_exists()
        .map_err(unavailable)?
    {
        return Err(unknown_spare());
    }
    let repair = Repair::new(mount, pool)?;
    let result = repair
        .run()
        .or_else(|e| if e.0 == STOPPED { repair.run() } else { Err(e) });
    (READING.lock().unwrap_or_else(|e| e.into_inner())).retain(|(p, _), _| p != pool);
    if let Err(e) = &result {
        if super::super::writers::cohort::ended_by_stop() {
            // The next start goes on by itself.
            return result;
        }
        let s = Store::open_wait(mount.clone(), STORE_WAIT)?;
        if let Some(mut job) = pending(&s.journal, pool)? {
            // No record names the new member yet, so nothing else could close
            // the array for a disk that is gone.
            if job.stopped().is_none()
                && e.0 != UNKNOWN_SPARE
                && let Err(e) = repair.close(&s, &job)
            {
                tracing::warn!(pool, %e, "array of a stopped repair not closed");
            }
            if let Some(stop) = job.stopped() {
                super::super::writers::settled(stop.key(pool), true);
            } else {
                job.failed = Some(e.1.clone());
                job.save(&s.journal, pool)?;
            }
        }
        if e.0 == UNKNOWN_SPARE {
            // Do not probe a suspended volume during activation.
            return result;
        }
    }
    let shown = Store::open_wait(mount.clone(), STORE_WAIT)?.after_repair(pool);
    result.and(shown)
}

pub(in super::super) fn resume_all(mount: &IntentMount) -> Result<()> {
    // Someone watching the pool page asks for its status all the time.
    let s = Store::open_wait(mount.clone(), Duration::from_secs(30))?;
    let waits = |pool: &str| -> Result<bool> {
        Ok(!super::super::pool_busy(pool)
            && match pending(&s.journal, pool)? {
                Some(j) => j.unattended() || j.closed(pool, s.verified_layout(pool)?.as_ref())?,
                None => false,
            }
            && !s.history(pool)?.destroyed
            && s.pending_job(pool)?.is_none()
            && s.check_loss(pool).is_ok()
            // Nothing can go on before its disks are unlocked.
            && super::super::crypto::status(&s.journal, pool, &s.verified_layout(pool)?.members)?
                ["locked"]
                != true
            && reshape::pending_job(&s.journal, pool)?.is_none()
            && current(&s.journal, pool, s.verified_layout(pool)?.as_ref())?.is_some())
    };
    let mut waiting = s.enrolled_pools()?;
    waiting.retain(|pool| {
        waits(pool).unwrap_or_else(|e| {
            tracing::warn!(pool, %e, "disk repair can't continue");
            false
        })
    });
    drop(s);
    waiting.iter().try_for_each(|pool| spawn(mount, pool))
}

pub(in super::super) fn spawn(mount: &IntentMount, pool: &str) -> Result<()> {
    let (mount, pool) = (mount.clone(), pool.to_owned());
    std::thread::Builder::new()
        .name("pool-repair".into())
        .spawn(move || {
            let result = super::super::acquire_pool_lease(&pool, super::super::REPAIR)
                .and_then(|_lease| run(&mount, &pool))
                // Nobody can save in a set that waits for its check.
                .and_then(|()| {
                    let now = crate::storage::now();
                    super::super::pool_check::check_interrupted(&mount, &pool, now)
                });
            if let Err(e) = result {
                tracing::warn!(pool, %e, "disk repair stopped");
            }
        })
        .map(drop)
        .map_err(unavailable)
}

struct Tier<'a> {
    index: u32,
    md: String,
    uuid: &'a str,
    offset: u64,
    members: &'a [ParityMember],
    kind: Option<TierKind>,
}

fn tiers<'a>(pool: &str, set: &'a ParitySet) -> Vec<Tier<'a>> {
    std::iter::once(Tier {
        index: 0,
        md: md_device_path(pool, &set.home_id),
        uuid: &set.md_uuid,
        offset: set.data_offset_sectors,
        members: &set.members,
        kind: None,
    })
    .chain(set.extra_tiers.iter().map(|t| Tier {
        index: t.tier_index,
        md: span::tier_md_path(pool, &set.home_id, t.tier_index),
        uuid: &t.md_uuid,
        offset: t.data_offset_sectors,
        members: &t.members,
        kind: Some(t.kind),
    }))
    .collect()
}

fn open(
    pool: &str,
    layout: &Layout,
    set: &ParitySet,
    tier: u32,
    pm: &ParityMember,
) -> Result<String> {
    let disk = layout
        .members
        .iter()
        .find(|d| d.records_guid == pm.member_guid)
        .ok_or_else(|| invalid("missing parity disk"))?;
    let lv = span::tier_lv_path(pool, disk, &set.home_id, tier);
    require(
        lvm_on(disk, "lvs", &["--noheadings", "-o", "lv_uuid", &lv])?.trim() == pm.lv_uuid,
        "parity volume identity changed",
    )?;
    let name = span::tier_dm_name(pool, &pm.member_guid, &set.home_id, tier);
    if !guard::verify_dm_identity(&name, Some(&pm.dm_uuid), Some(&lv))? {
        checksums::open_marked(&lv, &name, set.marks.as_ref())?;
        require(
            guard::verify_dm_identity(&name, Some(&pm.dm_uuid), Some(&lv))?,
            "missing integrity mapping",
        )?;
    }
    checksums::settle(&[Volume {
        disk: disk.clone(),
        path: lv,
        name: name.clone(),
        marks: set.marks.clone(),
    }])?;
    Ok(format!("/dev/mapper/{name}"))
}

fn present<'a>(layout: &Layout, members: &'a [ParityMember]) -> Vec<&'a ParityMember> {
    let here = |m: &&ParityMember| {
        let mut disks = layout.members.iter();
        !m.absent.0 && disks.any(|d| d.records_guid == m.member_guid)
    };
    members.iter().filter(here).collect()
}

/// Whether the set opens at all when it is started without the disk that could
/// complete its last saves. Nothing is changed until it did.
fn try_out(pool: &str, layout: &Layout, set: &ParitySet) -> Result<bool> {
    let mut groups = Vec::new();
    for tier in tiers(pool, set) {
        let devices = present(layout, tier.members)
            .into_iter()
            .map(|pm| open(pool, layout, set, tier.index, pm))
            .collect::<Result<Vec<_>>>()?;
        groups.push((tier.index, devices));
    }
    super::try_forced(pool, set, &groups).map_err(|e| {
        tracing::warn!(pool, home = %set.home_id, %e, "forced start tried in vain");
        invalid("This storage can’t be opened without the missing disk. Nothing was changed on the other disks. Connect the missing disk again: it can still bring everything back.")
    })
}

/// Giving up a disk is final. If its set then only starts by force, that has to
/// work on throwaway copies first.
pub(in super::super) fn admit_loss(pool: &str, next: &Layout, set: &ParitySet) -> Result<()> {
    if dual(set) || set.state != ParitySetState::Ready {
        return Ok(());
    }
    for tier in tiers(pool, set) {
        if tier.kind == Some(TierKind::Raid1Mirror) {
            continue;
        }
        for pm in present(next, tier.members) {
            let dev = open(pool, next, set, tier.index, pm)?;
            let out = command("mdadm", &["--examine", &dev])?;
            let head = match tier.kind {
                Some(kind) => span::parse_tier_member_examine(&out, kind)?,
                None => parse_member_header(&out)?,
            };
            if head.state_dirty && !head.has_ppl {
                return try_out(pool, next, set).map(drop);
            }
        }
    }
    Ok(())
}

fn headers(
    pool: &str,
    next: &Layout,
    set: &ParitySet,
    tier: &Tier,
) -> Result<Vec<(usize, MemberExamine)>> {
    let mut found = Vec::new();
    for (slot, pm) in tier.members.iter().enumerate() {
        let mut disks = next.members.iter();
        if pm.absent.0 || !disks.any(|d| d.records_guid == pm.member_guid) {
            continue;
        }
        let dev = open(pool, next, set, tier.index, pm)?;
        let out = command("mdadm", &["--examine", &dev])?;
        let head = match tier.kind {
            Some(kind) => span::parse_tier_member_examine(&out, kind)?,
            None => parse_member_header(&out)?,
        };
        found.push((slot, head));
    }
    Ok(found)
}

fn can_bypass(cache: &CacheAttachmentRecord, set: &ParitySet) -> bool {
    cache.finish_durable
        && cache.mode == super::super::policy::CacheMode::WriteThrough
        && cache.origin_uuid == set.fs_uuid
        && cache.exclusively_write_through()
        && match &cache.ownership {
            CacheOwnership::Attached {
                attachment_generation,
                ..
            } => *attachment_generation == cache.attachment_generation,
            CacheOwnership::Bypassed {
                attachment_generation,
                origin_uuid,
            } => {
                *attachment_generation == cache.attachment_generation && *origin_uuid == set.fs_uuid
            }
            _ => false,
        }
}

/// The decision that admits the repair must also invalidate the old cache.
/// The rebuilt set can be mounted without it even after a power cut.
pub(in super::super) fn bypass_caches(layout: &mut Layout, homes: &[String]) -> Result<()> {
    for cache in &mut layout.cache_attachments {
        if !homes.contains(&cache.home_id) {
            continue;
        }
        let set = layout
            .parity_sets
            .iter()
            .find(|p| p.home_id == cache.home_id);
        require(set.is_some_and(|p| can_bypass(cache, p)), OLDER)?;
        cache.ownership = CacheOwnership::Bypassed {
            attachment_generation: cache.attachment_generation,
            origin_uuid: cache.origin_uuid.clone(),
        };
    }
    Ok(())
}

// Returns a disk that must be refilled because the set ran without it (it may have lost confirmed writes).
pub(in super::super) fn overdue(
    pool: &str,
    next: &Layout,
    set: &ParitySet,
) -> Result<Option<String>> {
    if set.state != ParitySetState::Ready {
        return Ok(None);
    }
    let mut disk = None;
    for tier in tiers(pool, set) {
        if tier.kind == Some(TierKind::Raid1Mirror) {
            continue;
        }
        let spare = 1 + usize::from(tier.kind.is_none() && dual(set));
        let heads = headers(pool, next, set, &tier)?;
        let all: Vec<_> = heads.iter().map(|(_, head)| head.clone()).collect();
        if !super::outdated(&all, spare) {
            continue;
        }
        let late = left_behind(tier.members, tier.uuid, tier.offset, spare, &heads);
        let [slot] = late.unwrap_or_default()[..] else {
            return Err(invalid(OLDER));
        };
        let guid = &tier.members[slot].member_guid;
        require(disk.get_or_insert_with(|| guid.clone()) == guid, OLDER)?;
    }
    if let Some(disk) = &disk {
        // Its other sets may need it as it is. They are not filled.
        require(
            refused(next, set, disk).is_none()
                && next
                    .cache_attachments
                    .iter()
                    .all(|c| c.home_id != set.home_id || can_bypass(c, set)),
            OLDER,
        )?;
    }
    Ok(disk)
}

/// An array, the devices that went on, and the parts that the disk needs.
type Missed<'a> = (Tier<'a>, Vec<String>, BTreeSet<u64>, u64, u32);

/// The arrays of a set in which this disk only needs marked parts. Fails if
/// anything else is different, or not certain.
fn missed<'a>(
    pool: &str,
    layout: &Layout,
    set: &'a ParitySet,
    disk: &str,
) -> Result<Vec<Missed<'a>>> {
    let mut found = Vec::new();
    for tier in tiers(pool, set) {
        let Some(slot) = tier.members.iter().position(|m| m.member_guid == disk) else {
            continue;
        };
        // This opens the volumes.
        let heads = headers(pool, layout, set, &tier)?;
        let whole = heads.len() == tier.members.len()
            && heads.iter().all(|(s, m)| {
                m.array_uuid == tier.uuid
                    && m.device_role as usize == *s
                    && m.data_offset_sectors == tier.offset
                    && m.protected
                    && !m.has_ppl
                    && !m.bad
            });
        require(whole, "the array does not have all disks and marks")?;
        let device = |m: &ParityMember| {
            let name = span::tier_dm_name(pool, &m.member_guid, &set.home_id, tier.index);
            format!("/dev/mapper/{name}")
        };
        let marks: Vec<_> = (tier.members.iter())
            .map(|m| Marks::read(&device(m)))
            .collect::<Result<_>>()?;
        let own = &marks[slot];
        require(
            marks
                .iter()
                .all(|m| m.sectors == own.sectors && m.chunk == own.chunk),
            "the disks have different bitmap sizes",
        )?;
        let parts: BTreeSet<_> = marks.iter().flat_map(|m| &m.parts).copied().collect();
        // A cut in the middle of this leaves equal counts.
        let same = !own.filling
            && heads
                .iter()
                .all(|(_, m)| m.events == own.events && !m.array_degraded);
        if same && parts.is_empty() {
            continue;
        }
        let spare = 1 + usize::from(tier.kind.is_none() && dual(set));
        let behind = left_behind(tier.members, tier.uuid, tier.offset, spare, &heads);
        require(
            own.filling || same || behind == Some(vec![slot]),
            "not only this disk is behind",
        )?;
        let mut others = Vec::new();
        for (s, m) in heads.iter().filter(|(s, _)| *s != slot) {
            require(
                !m.state_dirty
                    && !marks[*s].filling
                    && m.events == marks[(slot + 1) % marks.len()].events,
                "the other disks are not of one age",
            )?;
            require(
                marks[*s].cover(own.events),
                "the marks don't cover its absence",
            )?;
            others.push(device(&tier.members[*s]));
        }
        found.push((tier, others, parts, own.sectors, own.chunk));
    }
    Ok(found)
}

/// The set once this disk has its part again.
fn filled(set: &ParitySet, disk: &str) -> ParitySet {
    let mut set = set.clone();
    let tiers = set.extra_tiers.iter_mut().flat_map(|t| &mut t.members);
    for m in set.members.iter_mut().chain(tiers) {
        m.absent.0 &= m.member_guid != disk;
    }
    set
}

/// Fails unless md can bring this disk up to date without filling all of its part.
pub(in super::super) fn can_rejoin(
    pool: &str,
    layout: &Layout,
    set: &ParitySet,
    disk: &str,
) -> Result<()> {
    let found = missed(pool, layout, set, disk);
    for (tier, _) in (set.groups()).filter(|(_, g)| g.iter().any(|m| m.member_guid == disk)) {
        let name = span::tier_dm_name(pool, disk, &set.home_id, tier);
        guard::verified_dm_close(&name, None, None)?;
    }
    found.map(drop)
}

pub(in super::super) fn safe_to_refill(j: &Journal, pool: &str, set: &ParitySet) -> bool {
    session::goes_on(j, pool, set)
        && !session::marked(j, pool, set)
        && matches!(forced(j, pool, &set.home_id), Ok(false))
}

/// Fills the part of a disk in these homes again once the pool goes on.
pub(in super::super) fn fill_again(
    j: &Journal,
    pool: &str,
    disk: &str,
    homes: Vec<String>,
    digest: &str,
    accept_damage: bool,
) -> Result<()> {
    let mut homes: BTreeSet<String> = homes.into_iter().collect();
    if let Some(mut job) = pending(j, pool)?.filter(|job| job.stopped().is_some()) {
        // A second loss can change the decision, never the saved stop.
        require(job.in_place() && job.target == disk, OLDER)?;
        homes.extend(job.again);
        job.again = homes.into_iter().collect();
        job.digest = digest.into();
        return job.save(j, pool);
    }
    Job {
        source: disk.into(),
        target: disk.into(),
        digest: digest.into(),
        accept_damage,
        home: None,
        failed: None,
        again: homes.into_iter().collect(),
    }
    .save(j, pool)
}

pub(in super::super) fn filled_again(
    j: &Journal,
    pool: &str,
) -> Result<Option<(String, Vec<String>)>> {
    let job = pending(j, pool)?.filter(Job::in_place);
    Ok(job.map(|job| (job.target, job.again)))
}

/// The homes that such a job hasn't filled yet, with the disk.
pub(in super::super) fn filling(j: &Journal, pool: &str) -> Result<BTreeMap<String, String>> {
    let Some(job) = pending(j, pool)?.filter(Job::in_place) else {
        return Ok(BTreeMap::new());
    };
    let done = job.home.as_ref().filter(|h| h.committed).map(|h| &h.id);
    let left = job.again.iter().filter(|home| Some(*home) != done);
    Ok(left.map(|h| (h.clone(), job.target.clone())).collect())
}

/// Drops such a job if the decision that it belongs to was never made.
pub(in super::super) fn forget_unbegun(
    j: &Journal,
    pool: &str,
    undecided: &BTreeSet<String>,
) -> Result<()> {
    let job = pending(j, pool)?;
    if job.is_some_and(|j| j.in_place() && j.home.is_none() && undecided.contains(&j.target)) {
        j.replace(&path(pool), &None::<Job>)?;
    }
    Ok(())
}

pub(in super::super) const OLDER: &str = "One of the connected disks has older files. Connect the missing disk, or shut the server down, take out the disk that failed first and start again.";

/// Nobody goes on with a disk that the others saved without. One that was lost
/// when the set stopped missed nothing. A disk that is left out may be the only
/// one that knows.
pub(in super::super) fn admit_returned(
    pool: &str,
    next: &Layout,
    set: &ParitySet,
    left_out: bool,
) -> Result<()> {
    if set.state != ParitySetState::Ready {
        return Ok(());
    }
    for tier in tiers(pool, set) {
        if tier.kind == Some(TierKind::Raid1Mirror) {
            continue;
        }
        let spare = 1 + usize::from(tier.kind.is_none() && dual(set));
        let found = headers(pool, next, set, &tier)?;
        let heads: Vec<_> = found.iter().map(|(_, head)| head.clone()).collect();
        require(!super::outdated(&heads, spare), OLDER)?;
        if left_out && super::unproven(&found, spare) {
            let folders = next.folder_names(&set.fs_uuid);
            return Err(invalid(format!(
                "The newest files of {folders} can be on the missing disk. Connect it again. Nothing was changed. If it is broken, shut the server down, take out the disk that came back and start again. You can then continue without both, but {folders} stays closed.",
            )));
        }
    }
    Ok(())
}

const CUT_OFF: &str =
    "Power was lost while files were being saved. Confirm that files may be damaged.";

struct Start {
    devices: Vec<String>,
    striped: bool,
    force: bool,
    parted: bool,
}

pub(super) struct Repair<'a> {
    journal: Journal,
    mount: &'a IntentMount,
    pool: &'a str,
}

impl<'a> Repair<'a> {
    pub(super) fn new(mount: &'a IntentMount, pool: &'a str) -> Result<Self> {
        Ok(Self {
            journal: Journal::pin(mount.clone(), false)?,
            mount,
            pool,
        })
    }
}

impl Repair<'_> {
    fn store(&self) -> Result<Store> {
        let s = Store::open_wait(self.mount.clone(), STORE_WAIT)?;
        require(
            !super::super::writers::cohort::stopping(),
            "the server is stopping",
        )?;
        Ok(s)
    }

    fn run(&self) -> Result<()> {
        loop {
            let mut s = self.store()?;
            let Some(mut job) = pending(&s.journal, self.pool)? else {
                return Ok(());
            };
            s.check_pool_admitted(self.pool)?;
            let layout = (*s.verified_layout(self.pool)?).clone();
            if s.pending_job(self.pool)?.is_some() {
                // The copies outside the parity storage come first.
                return Ok(());
            }
            if let Some(stop) = job.stopped() {
                let set = layout
                    .parity_sets
                    .iter()
                    .find(|p| job.home.as_ref().is_some_and(|h| h.id == p.home_id))
                    .ok_or_else(|| invalid("missing parity storage"))?;
                drop(s);
                self.review_stopped(&job, &layout, set, stop)?;
                return Ok(());
            }
            if self.let_go(&mut job, &layout)? {
                continue;
            }
            let home = match &job.home {
                Some(h) => Some(h.id.clone()),
                None => job.next(&layout).map(|s| s.home_id.clone()),
            };
            let Some(home) = home else {
                return self.clear(&s);
            };
            let set = layout
                .parity_sets
                .iter()
                .find(|p| p.home_id == home)
                .ok_or_else(|| invalid("missing parity storage"))?
                .clone();
            if job.in_place() {
                require(
                    layout.caches(&set.fs_uuid).all(|c| {
                        matches!(c.ownership, CacheOwnership::Bypassed { .. })
                            && can_bypass(c, &set)
                    }),
                    OLDER,
                )?;
            }
            let fresh = job.home.is_none();
            if fresh {
                if !job.in_place() {
                    admit(
                        &s.journal,
                        self.pool,
                        &layout,
                        &job.source,
                        &job.target,
                        job.accept_damage,
                    )?;
                }
                // Record the same job for either path. Only an open session
                // knows that the old membership can keep serving this copy.
                reshape::reserve(&mut s, self.pool, &set, set.total_slice_count(), true)?;
                job.home = Some(Home {
                    id: home.clone(),
                    slices: slices(&set, &job.source)
                        .into_iter()
                        .map(|(tier, _)| (tier, Slice::default()))
                        .collect(),
                    checked: false,
                    found: false,
                    broken: false,
                    accepted: false,
                    committed: false,
                    protected: false,
                    outdated: 0,
                    spare_superblock: false,
                    stopped: None,
                });
                match self.begin_live(&s, &job, &layout, &set) {
                    Ok(()) => {
                        let saved = job.save(&s.journal, self.pool);
                        drop(s);
                        let copied = saved.and_then(|()| {
                            if !self.fill_live(&mut job, &layout, &set)? {
                                return Ok(None);
                            }
                            self.commit(&mut job, &set, true).map(Some)
                        });
                        let complete = match copied {
                            Ok(None) => return Ok(()),
                            Ok(Some(set)) => set,
                            Err(e) if e.0 == UNKNOWN_SPARE || job.stopped().is_some() => {
                                return Err(e);
                            }
                            Err(e) => {
                                tracing::warn!(pool = self.pool, home, %e, "continuing the repair with the folder closed");
                                let mut s = self.store()?;
                                // Reload the durable job even if publication was interrupted.
                                if pending(&s.journal, self.pool)?.is_none_or(|j| j.home.is_none())
                                {
                                    return Err(e);
                                }
                                let current = s.verified_layout(self.pool)?;
                                s.withdraw_home(self.pool, &current, &set.fs_uuid)?;
                                // Until withdrawal succeeds, shutdown must still skip the remount.
                                session::end_copy(self.pool, &home);
                                continue;
                            }
                        };
                        if !self.check_in_use(&layout, &complete)? {
                            continue;
                        }
                        let mut s = self.store()?;
                        s.check_loss(self.pool)?;
                        reshape::reserve(
                            &mut s,
                            self.pool,
                            &complete,
                            complete.total_slice_count(),
                            true,
                        )?;
                        job.home = None;
                        job.again.retain(|id| *id != home);
                        job.save(&s.journal, self.pool)?;
                        continue;
                    }
                    Err(e) => {
                        tracing::info!(pool = self.pool, home, %e, "repairing with the folder closed")
                    }
                }
                job.save(&s.journal, self.pool)?;
            }
            if job.needs_review() {
                drop(s);
                if let Err(e) = self.reopen(&mut job, &layout, &set) {
                    tracing::warn!(pool = self.pool, %e, "damaged parity folders stay offline");
                }
                return Ok(());
            }
            s.check_parity_admitted(self.pool, &home)?;
            let committed = if job.in_place() {
                self.home(&mut job)?.committed
            } else {
                slices(&set, &job.source).is_empty()
            };
            // The new part takes the place of the one on the lost disk.
            reshape::reserve(&mut s, self.pool, &set, set.total_slice_count(), true)?;
            if !committed {
                s.withdraw_home(self.pool, &layout, &set.fs_uuid)
                    .or_else(|e| self.detach_reading(&layout, &set, e))?;
            }
            let readable = !committed
                && self.readable(&s, &job, &layout, &set).unwrap_or_else(|e| {
                    tracing::warn!(pool = self.pool, home, %e, "folder stays closed during the repair");
                    false
                });
            let healthy = self.ordinary(&s, &job, &set)?;
            // A clean stop keeps the proof of a rebuilt set, so the next start
            // opens it before its check is over.
            let goes_on = healthy
                && set.absent().is_empty()
                && !damage::recorded(&s.journal, self.pool)?.contains(&set.fs_uuid)
                && (job.home.iter()).any(|h| h.committed && h.protected && !h.found);
            let proof = if goes_on {
                None
            } else if healthy
                && fresh
                && !committed
                && set.absent().len() == 1
                && set
                    .members
                    .iter()
                    .any(|m| m.absent.0 && m.member_guid == job.source)
            {
                Some(session::seal_for_copy(&s.journal, self.pool, &set)?)
            } else {
                session::fence(&s.journal, self.pool, &set)?;
                None
            };
            super::super::readiness::refresh_soon(self.mount);
            // Assembly can overwrite a survivor's only mark before re-add.
            // Keep the note even if another loss replaces the repair job.
            let returning = missed::note(self.pool, &home, &job.target);
            if fresh
                && !committed
                && job.in_place()
                && !self.begun(&job)
                && !job.accept_damage
                && missed::start(&s.journal, &returning)
            {
                drop(s);
                let set = filled(&set, &job.target);
                if self.rejoin(&mut job, &layout, &set)? {
                    let s = self.store()?;
                    s.check_loss(self.pool)?;
                    session::caught_up(&s.journal, self.pool, &set)?;
                    job.home = None;
                    job.again.retain(|id| *id != home);
                    job.save(&s.journal, self.pool)?;
                    missed::finish(&s.journal, &returning);
                    continue;
                }
                s = self.store()?;
            }
            let set = if committed {
                drop(s);
                let away = self.outdated(&layout, &set)?;
                let home = self.home(&mut job)?;
                home.outdated = home.outdated.max(away);
                set
            } else {
                drop(s);
                if !self.rebuild(&mut job, &layout, &set, readable)? {
                    return Ok(());
                }
                if job.in_place() {
                    // Nothing is left of what this disk had, and all of it is
                    // read again below.
                    session::prove(&self.journal, self.pool, &set.home_id)?;
                    self.home(&mut job)?.committed = true;
                    job.save(&self.journal, self.pool)?;
                    filled(&set, &job.source)
                } else {
                    self.commit(&mut job, &set, false)?
                }
            };
            // With another disk still missing there is nothing to check
            // against. The files stay read-only until it is replaced too.
            if self.home(&mut job)?.outdated > 0 {
                // The next activation compares the disks and asks to leave the
                // outdated one out.
                self.stop(&set, &job.target)?;
            } else if missing(&layout, &set.members, &job.source) == 0 {
                let checked = if goes_on {
                    self.check_in_use(&layout, &set)?.then_some(true)
                } else {
                    self.verify(&mut job, &layout, &set, proof)?
                };
                match checked {
                    Some(true) => {}
                    Some(false) => return Ok(()),
                    // It is closed now. A disk may have dropped out, and
                    // folders may have been added meanwhile.
                    None => continue,
                }
            }
            let mut s = self.store()?;
            s.check_loss(self.pool)?;
            reshape::reserve(&mut s, self.pool, &set, set.total_slice_count(), true)?;
            job.home = None;
            job.again.retain(|id| *id != home);
            job.save(&s.journal, self.pool)?;
            if job.in_place() {
                missed::finish(&s.journal, &returning);
            }
        }
    }

    fn begin_live(&self, s: &Store, job: &Job, layout: &Layout, set: &ParitySet) -> Result<()> {
        require(
            self.ordinary(s, job, set)? && candidate(s, self.pool, layout, set, &job.source)?,
            "the set needs an offline check",
        )?;
        let root = mount_path(self.pool, &set.home_id);
        require(
            mounted(&root, &set.fs_uuid, 5)? && super::super::activation::option(&root, "rw")?,
            "no writable parity mount",
        )?;
        session::begin_copy(&s.journal, self.pool, set, &job.digest, &job.target)
    }

    fn wait_for_copy(
        &self,
        job: &mut Job,
        set: &ParitySet,
        tier: &Tier,
        lost: usize,
        name: &str,
    ) -> Result<()> {
        let Some((bad, sector)) = settle(&tier.md, lost, Some((name, job.in_place())))? else {
            return Ok(());
        };
        let slot = tier
            .members
            .iter()
            .position(|m| m.member_guid == job.source)
            .ok_or_else(|| invalid("missing repair slot"))?;
        let survivor = tier
            .members
            .iter()
            .find(|m| {
                m.member_guid != job.source
                    && std::fs::canonicalize(self.device(set, tier.index, &m.member_guid))
                        .is_ok_and(|p| p == Path::new("/dev").join(&bad))
            })
            .ok_or_else(|| invalid("unknown disk read error"))?;
        let h = self.home(job)?;
        h.stopped = Some(Stopped {
            scanned: false,
            view: super::super::nonce()?,
            tier: tier.index,
            slot,
            survivor: survivor.member_guid.clone(),
            sector,
        });
        job.save(&self.journal, self.pool)?;
        Err(crate::operation::Refusal(
            STOPPED,
            "A disk could not read the same block again.".into(),
        ))
    }

    /// The stop is durable before touching the spare. A service restart may
    /// find md still trying, while after a power cut there is nothing to stop.
    fn withdraw_spare(&self, job: &Job, set: &ParitySet, stop: &Stopped) -> Result<()> {
        let tier = tiers(self.pool, set)
            .into_iter()
            .find(|t| t.index == stop.tier)
            .ok_or_else(|| invalid("missing repair array"))?;
        if !Path::new(&tier.md).try_exists().map_err(unavailable)?
            || reshape::sys(&tier.md, "sync_action")? != "recover"
        {
            return Ok(());
        }
        let target = self.device(set, tier.index, &job.target);
        let path = std::fs::canonicalize(&target).map_err(unavailable)?;
        let name = path
            .file_name()
            .and_then(|v| v.to_str())
            .ok_or_else(|| invalid("invalid spare"))?;
        let key = |k: &str| format!("dev-{name}/{k}");
        let mut state = OpenOptions::new()
            .write(true)
            .open(sysfs(&tier.md, &key("state"))?)
            .map_err(unavailable)?;
        let new = job
            .home
            .as_ref()
            .and_then(|h| h.slices.get(&tier.index))
            .and_then(|s| s.added.as_ref());
        self.places(set, &tier, new)?;
        require(
            tier.members
                .get(stop.slot)
                .is_some_and(|m| m.member_guid == job.source)
                && tier.members.iter().any(|m| {
                    m.member_guid == stop.survivor && !m.absent.0 && m.member_guid != job.source
                })
                && session::survivors_in_sync(self.pool, set, &job.source, Some(tier.index))
                && std::fs::canonicalize(&target).map_err(unavailable)? == path
                && reshape::sys(&tier.md, &key("slot"))? == stop.slot.to_string()
                && reshape::sys(&tier.md, &key("recovery_start"))?
                    .parse::<u64>()
                    .is_ok()
                && reshape::sys(&tier.md, &key("state"))? == "spare"
                && reshape::sys(&tier.md, "sync_action")? == "recover",
            "the repair disk or the remaining disks changed",
        )?;
        std::io::Write::write_all(&mut state, b"faulty").map_err(unavailable)
    }

    /// A degraded md can also repeat the failed read forever during a
    /// scrub. Let Btrfs see EIO for the block and any reconstruction that
    /// needs it. The temporary view goes away with the read-only mount.
    fn read_around(&self, set: &ParitySet, stop: &Stopped) -> Result<()> {
        let tier = tiers(self.pool, set)
            .into_iter()
            .find(|t| t.index == stop.tier)
            .ok_or_else(|| invalid("missing repair array"))?;
        let path = &tier.md;
        let field = |key| reshape::sys(path, key);
        let n = tier.members.len();
        let bad = tier
            .members
            .iter()
            .position(|m| m.member_guid == stop.survivor)
            .ok_or_else(|| invalid("missing damaged disk"))?;
        let md = md_dir(path)?;
        let member = md_slot(&md, bad)?;
        let chunk = set.chunk_bytes / 512;
        require(
            field("level")? == "raid5"
                && field("layout")? == "2"
                && field("degraded")? == "1"
                && field("raid_disks")? == n.to_string()
                && n >= 3
                && stop.slot < n
                && stop.slot != bad
                && find_slot(&md, stop.slot)?.is_none()
                && field("array_state")? == "readonly"
                && field("chunk_size")? == set.chunk_bytes.to_string()
                && chunk >= 8
                && chunk.is_multiple_of(8)
                && field(&format!("{member}/offset"))? == tier.offset.to_string()
                && stop.sector >= tier.offset,
            "cannot locate the unreadable block safely",
        )?;
        let size = command("blockdev", &["--getsz", path])?
            .trim()
            .parse::<u64>()
            .map_err(invalid)?;
        let block = (stop.sector - tier.offset) / 8 * 8;
        let row = block / chunk;
        require(
            row < size / chunk / (n - 1) as u64,
            "block outside the array",
        )?;
        // Left symmetric RAID5 places the first data chunk after parity.
        let parity = n - 1 - (row % n as u64) as usize;
        let mut table = String::new();
        let mut next = 0;
        for i in 0..n - 1 {
            let slot = (parity + 1 + i) % n;
            if slot != bad && slot != stop.slot {
                continue;
            }
            let at = (row * (n - 1) as u64 + i as u64) * chunk + block % chunk;
            if at > next {
                table += &format!("{next} {} linear {path} {next}\n", at - next);
            }
            table += &format!("{at} 8 error\n");
            next = at + 8;
        }
        if size > next {
            table += &format!("{next} {} linear {path} {next}\n", size - next);
        }
        let name = format!("ez-rescue-{}", stop.view);
        command("btrfs", &["device", "scan", "--forget", path])?;
        command(
            "dmsetup",
            &["create", &name, "--readonly", "--table", &table],
        )?;
        let view = format!("/dev/mapper/{name}");
        let mut devices = span::all_tier_md_paths(self.pool, set);
        for dev in &mut devices {
            if dev == path {
                *dev = view.clone();
            }
        }
        let dir = mount_path(self.pool, &set.home_id);
        let result = if super::super::activation::unreplayed(&devices) {
            mount_unreplayed(&view, &dir)
        } else {
            mount_root(&view, &dir, "ro")
        };
        let removed = guard::verified_dm_remove_deferred(&name, "ez-rescue-", None);
        result?;
        removed?;
        require(mounted(&dir, &set.fs_uuid, 5)?, "wrong recovery mount")
    }

    fn review_stopped(
        &self,
        job: &Job,
        layout: &Layout,
        set: &ParitySet,
        stop: &Stopped,
    ) -> Result<()> {
        self.withdraw_spare(job, set, stop)?;
        let name = format!("ez-rescue-{}", stop.view);
        require(
            stop.view.len() == 32 && stop.view.bytes().all(|b| b.is_ascii_hexdigit()),
            "invalid recovery identity",
        )?;
        let mut job = job.clone();
        if stop.mounted(self.pool, set)? {
            // A restart may have interrupted the mount before deferred removal.
            if !stop.scanned {
                guard::verified_dm_remove_deferred(&name, "ez-rescue-", None)?;
            }
        } else {
            self.store()?
                .withdraw_home(self.pool, layout, &set.fs_uuid)?;
            session::end_copy(self.pool, &set.home_id);
            // An unmounted mapping can still pin the array after a restart.
            guard::verified_dm_remove(&name, "ez-rescue-", None)?;
            self.stop(set, &job.target)?;
            self.assemble(&mut job, layout, set)?;
            self.read_around(set, stop)?;
        }
        if !stop.scanned {
            let (mut found, broken) = self.inspect(layout, set, true)?;
            found.tied = None;
            self.keep_findings(&job, layout, set, found)?;
            let h = self.home(&mut job)?;
            h.broken = broken;
            h.stopped
                .as_mut()
                .ok_or_else(|| invalid("missing repair stop"))?
                .scanned = true;
            job.failed = None;
            job.save(&self.journal, self.pool)?;
        }
        super::super::writers::settled(stop.key(self.pool), false);
        Ok(())
    }

    fn fill_live(&self, job: &mut Job, layout: &Layout, set: &ParitySet) -> Result<bool> {
        let tier = &tiers(self.pool, set)[0];
        let target = layout
            .members
            .iter()
            .find(|m| m.records_guid == job.target)
            .ok_or_else(|| invalid("the new disk is missing"))?;
        let new = self.slice(job, layout, set, tier, target)?;
        let dev = self.device(set, 0, &new.member_guid);
        require(blank_header(&dev)?, "the spare already has an array header")?;
        let places = self.places(set, tier, None)?;
        require(
            places.len() + 1 == set.members.len() && away(&places, &set.members, &job.source) == 0,
            "the survivors changed",
        )?;
        let _limits = RecoveryLimits::set(&tier.md, "16384")?;
        super::super::failpoint("parity-rebuild-before-add")?;
        session::change_spare(&self.journal, self.pool, set, &new, "--add", &dev)?;
        let name = std::fs::canonicalize(&dev).map_err(unavailable)?;
        let name = name
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| invalid("invalid md member"))?;
        if let Err(e) = self.wait_for_copy(job, set, tier, 0, name) {
            if job.stopped().is_some() {
                return Err(e);
            }
            // A disconnected spare cannot be resumed after more saves. Leave
            // only the original survivors and forget its recovery offset.
            let state = reshape::sys(&tier.md, &format!("dev-{name}/state"));
            if !state.is_ok_and(|s| s.split(',').any(|v| v == "faulty"))
                || !crate::storage::silent::gone(format!("/dev/disk/by-partuuid/{}", job.target))
            {
                return Err(e);
            }
            session::change_spare(&self.journal, self.pool, set, &new, "--remove", &dev)?;
            let s = self.store()?;
            session::require_in_use(&s.journal, self.pool, set)?;
            let places = self.places(set, tier, None)?;
            require(
                places.len() + 1 == set.members.len()
                    && away(&places, &set.members, &job.source) == 0,
                "the survivors changed",
            )?;
            recovering(self.pool, set, None, false)?;
            self.clear(&s)?;
            session::publish_copy(&s.journal, self.pool, set, set)?;
            tracing::warn!(pool = self.pool, %e, "the failed spare was removed, saving continues on the remaining disks");
            return Ok(false);
        }
        Ok(true)
    }

    fn ordinary(&self, s: &Store, job: &Job, set: &ParitySet) -> Result<bool> {
        Ok(!job.in_place() && !job.accept_damage && open_set(s, self.pool, set)?)
    }

    /// Leaves the current folder as it is if it lost too many disks meanwhile, so
    /// that the others get their turn. Only its unfinished new part is removed:
    /// everything in there was computed from the disks that had the folder.
    fn let_go(&self, job: &mut Job, layout: &Layout) -> Result<bool> {
        let Some(home) = &job.home else {
            return Ok(false);
        };
        let Some(set) = layout.parity_sets.iter().find(|p| p.home_id == home.id) else {
            return Ok(false);
        };
        if !job.lets_go(layout, set, || self.full(job, layout, set))? {
            return Ok(false);
        }
        tracing::warn!(pool = self.pool, home = %set.home_id, "a folder lost too many disks during its repair");
        self.stop(set, &job.target)?;
        if !home.committed && !self.full(job, layout, set)? {
            let disk = (layout.members.iter())
                .find(|m| m.records_guid == job.target)
                .ok_or_else(|| invalid("the new disk is missing"))?;
            // Nobody may look for a part that is already gone.
            self.home(job)?.slices.clear();
            job.save(&self.journal, self.pool)?;
            for (tier, _) in slices(set, &job.source) {
                reshape::remove_incoming_slice(self.pool, layout, disk, set, tier, None, None)?;
            }
        }
        job.home = None;
        job.save(&self.journal, self.pool)?;
        Ok(true)
    }

    /// Whether the new part of this set is complete, as md recorded it.
    fn full(&self, job: &Job, layout: &Layout, set: &ParitySet) -> Result<bool> {
        for (tier, _) in slices(set, &job.source) {
            let slice = job.home.as_ref().and_then(|h| h.slices.get(&tier));
            let Some(new) = slice.and_then(|s| s.added.as_ref()) else {
                return Ok(false);
            };
            let dev = open(self.pool, layout, set, tier, new)?;
            if blank_header(&dev)? {
                return Ok(false);
            }
            let head = command("mdadm", &["--examine", &dev])?;
            if head.contains("Device Role : spare") || head.contains("Recovery Offset") {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn clear(&self, s: &Store) -> Result<()> {
        s.journal.replace(&path(self.pool), &None::<Job>)?;
        super::super::store::set_cached_pool_pending_job(self.pool, s.has_active_job(self.pool)?);
        Ok(())
    }

    fn home<'a>(&self, job: &'a mut Job) -> Result<&'a mut Home> {
        job.home
            .as_mut()
            .ok_or_else(|| invalid("missing parity repair"))
    }

    /// Lets the owner open the files again after a restart.
    fn reopen(&self, job: &mut Job, layout: &Layout, set: &ParitySet) -> Result<()> {
        let home = self.home(job)?;
        if home.committed {
            // A damaged log keeps the normal activation from mounting it.
            if !home.broken
                || assemble_readonly(&self.journal, self.pool, set, &layout.members).is_ok()
            {
                return Ok(());
            }
        } else {
            self.assemble(job, layout, set)?;
        }
        let dir = mount_path(self.pool, &set.home_id);
        self.mount(set, &dir).map(drop)
    }

    /// Mounts for reading. Returns true when the newest saves are missing,
    /// because their log is damaged and can't be replayed.
    fn mount(&self, set: &ParitySet, dir: &str) -> Result<bool> {
        if !mounted(dir, &set.fs_uuid, 5)? {
            let md = md_device_path(self.pool, &set.home_id);
            if let Err(e) = mount_root(&md, dir, "ro") {
                tracing::warn!(pool = self.pool, %e, "mounting without the newest saves");
                mount_older(&md, dir).map_err(|_| e)?;
            }
        }
        let options = command("findmnt", &["-rn", "-o", "OPTIONS", "--mountpoint", dir])?;
        Ok(options.contains("nologreplay"))
    }

    /// Whether the files can be read while the new disk is filled. Any doubt
    /// about them keeps the folder closed.
    fn readable(&self, s: &Store, job: &Job, layout: &Layout, set: &ParitySet) -> Result<bool> {
        Ok(!job.accept_damage
            && sound(s, self.pool, set)?
            && !damage::recorded(&s.journal, self.pool)?.contains(&set.fs_uuid)
            && candidate(s, self.pool, layout, set, &job.source)?)
    }

    fn open_reading(&self, set: &ParitySet, md: &str) {
        let dir = mount_path(self.pool, &set.home_id);
        let opened =
            before_readers(md, true).and_then(|()| mount_root(md, &dir, "ro,rescue=nologreplay"));
        if let Err(e) = opened {
            tracing::warn!(pool = self.pool, %e, "folder stays closed during the repair");
            let _ = before_readers(md, false);
            return;
        }
        note_reading(self.pool, &set.fs_uuid, Some(Reading::Open));
        super::super::readiness::refresh_soon(self.mount);
    }

    /// Takes the folder away from readers. The array can only be changed once
    /// nobody uses it any more, so with `wait` this asks again until then. A
    /// program can also hold it since before a restart.
    fn end_reading(&self, layout: &Layout, set: &ParitySet, wait: bool) -> Result<()> {
        use super::super::readiness;
        let (area, dir) = (&set.fs_uuid, mount_path(self.pool, &set.home_id));
        let arrays = tiers(self.pool, set);
        if reading(self.pool, area) == Some(Reading::Open) {
            note_reading(self.pool, area, Some(Reading::Ending(None)));
        }
        let mut waits = false;
        loop {
            // Whoever is sharing the folder right now finishes first. Samba can
            // wait for Store itself, so it is closed without holding that.
            drop(self.store()?);
            let left = readiness::stop_area_folders(self.pool, area)
                .and_then(|()| readiness::detach_area_folders(layout, area))
                .and_then(|()| guard::verified_unmount_opt(&dir, Some(area), None))
                .or_else(|e| self.detach_reading(layout, set, e));
            for tier in &arrays {
                let _ = before_readers(&tier.md, false);
            }
            if !wait {
                return left;
            }
            let free = arrays
                .iter()
                .try_fold(true, |all, t| Ok(all && unused(&t.md)?))?;
            if left.is_ok() && free {
                note_reading(self.pool, area, None);
                return Ok(());
            }
            if !waits {
                tracing::warn!(pool = self.pool, home = %set.home_id, ?left, "the repair waits for open files");
                if !matches!(reading(self.pool, area), Some(Reading::Ending(Some(_)))) {
                    note_reading(self.pool, area, Some(Reading::Ending(Some(String::new()))));
                }
            }
            waits = true;
            std::thread::sleep(Duration::from_secs(3));
        }
    }

    /// Nothing can be saved through this mount, so a program that keeps a file
    /// open can go on reading it. `end_reading` waits for the last one.
    fn detach_reading(
        &self,
        layout: &Layout,
        set: &ParitySet,
        e: crate::operation::Refusal,
    ) -> Result<()> {
        use super::super::{activation::option, readiness};
        let dir = mount_path(self.pool, &set.home_id);
        if !mounted(&dir, &set.fs_uuid, 5)?
            || !option(&dir, "ro")?
            || !option(&dir, "rescue=nologreplay")?
        {
            return Err(e);
        }
        let users = readiness::users_of_home(self.pool, layout, &set.fs_uuid)?;
        let users = users.into_iter().collect::<Vec<_>>().join(", ");
        note_reading(self.pool, &set.fs_uuid, Some(Reading::Ending(Some(users))));
        readiness::detach_readers(layout, &set.fs_uuid)?;
        command("umount", &["-l", &dir]).map(drop)
    }

    fn rebuild(
        &self,
        job: &mut Job,
        layout: &Layout,
        set: &ParitySet,
        readable: bool,
    ) -> Result<bool> {
        let dir = mount_path(self.pool, &set.home_id);
        guard::verified_unmount_opt(&dir, Some(&set.fs_uuid), None)
            .or_else(|e| self.detach_reading(layout, set, e))?;
        let target = layout
            .members
            .iter()
            .find(|m| m.records_guid == job.target)
            .ok_or_else(|| invalid("the new disk is missing"))?
            .clone();
        if job.in_place() && (!self.begun(job) || self.parted(job, layout, set)?) {
            // It may run with the old part, or without one of the others.
            self.stop(set, &job.target)?;
        }
        self.assemble(job, layout, set)?;
        if job.in_place() && !self.begun(job) {
            // The old part is only given up when the others can do without it.
            self.mount(set, &dir)?;
            guard::verified_unmount_opt(&dir, Some(&set.fs_uuid), None)?;
        }
        let forced = forced(&self.journal, self.pool, &set.home_id)?;
        if forced && !self.home(job)?.checked {
            let (mut found, broken) = self.inspect(layout, set, true)?;
            // Only the check at the end can tell with all disks.
            found.tied = None;
            let home = self.home(job)?;
            home.checked = true;
            home.broken = broken;
            home.found = broken || found.worth_a_look();
            self.keep_findings(job, layout, set, found)?;
            job.save(&self.journal, self.pool)?;
            if job.needs_review() {
                return Ok(false);
            }
            guard::verified_unmount_opt(&dir, Some(&set.fs_uuid), None)?;
        }
        let mut lost = 0;
        for tier in tiers(self.pool, set) {
            let Some(slot) = tier
                .members
                .iter()
                .position(|m| m.member_guid == job.source)
            else {
                continue;
            };
            let new = self.slice(job, layout, set, &tier, &target)?;
            let dev = self.device(set, tier.index, &new.member_guid);
            // An array stays read-only after assembly until its first write.
            if reshape::sys(&tier.md, "array_state")?.starts_with("read") {
                command("mdadm", &["--readwrite", &tier.md])?;
            }
            // md leaves out members that stopped before the others.
            let places = self.places(set, &tier, Some(&new))?;
            let away = away(&places, tier.members, &job.source);
            if tier.index == 0 {
                lost = away;
                self.home(job)?.outdated =
                    away.saturating_sub(missing(layout, tier.members, &job.source));
                job.save(&self.journal, self.pool)?;
            }
            let place = places.get(&new.member_guid).copied();
            // md would put the new disk in the first empty place.
            let choose = away > 0 && !matches!(place, Some(Some(_)));
            if choose {
                std::fs::write(sysfs(&tier.md, "sync_action")?, "frozen").map_err(unavailable)?;
            }
            if place.is_none() {
                // md may skip blocks of a device that carries an old header of
                // the same array.
                if !blank_header(&dev)? {
                    command("mdadm", &["--zero-superblock", &dev])?;
                }
                super::super::failpoint("parity-rebuild-before-add")?;
                session::manage_spare(self.pool, &tier.md, vec!["--add".into(), dev.clone()])
                    .ok_or_else(unknown_spare)??;
            }
            let name = std::fs::canonicalize(&dev).map_err(unavailable)?;
            let name = name.file_name().and_then(|n| n.to_str());
            let name = name.ok_or_else(|| invalid("invalid md member"))?;
            if choose {
                std::fs::write(
                    sysfs(&tier.md, &format!("dev-{name}/slot"))?,
                    slot.to_string(),
                )
                .map_err(unavailable)?;
            }
            if reshape::sys(&tier.md, "sync_action")? == "frozen" {
                std::fs::write(sysfs(&tier.md, "sync_action")?, "idle").map_err(unavailable)?;
            }
            if readable && away == 0 {
                self.open_reading(set, &tier.md);
            }
            let filled = self.wait_for_copy(job, set, &tier, away, name);
            if job.stopped().is_none()
                && filled.is_err()
                && reading(self.pool, &set.fs_uuid).is_some()
            {
                let _ = self.end_reading(layout, set, false);
            }
            filled?;
            require(
                self.places(set, &tier, Some(&new))?.get(&new.member_guid) == Some(&Some(slot)),
                "the new disk is not in the expected place",
            )?;
        }
        self.end_reading(layout, set, true)?;
        if forced {
            // The check bits of a stripe that was being written can be stale.
            // The files were read and reviewed, so derive them again.
            self.derive_parity(set, lost)?;
        }
        Ok(true)
    }

    /// Puts a disk that only missed saves back into its arrays, so that md writes
    /// no more than what it marked meanwhile. False if all of it is needed.
    fn rejoin(&self, job: &mut Job, layout: &Layout, set: &ParitySet) -> Result<bool> {
        let target = job.target.clone();
        let disk = target.as_str();
        let dir = mount_path(self.pool, &set.home_id);
        guard::verified_unmount_opt(&dir, Some(&set.fs_uuid), None)
            .or_else(|e| self.detach_reading(layout, set, e))?;
        self.stop(set, disk)?;
        let certain = !session::marked(&self.journal, self.pool, set)
            && !forced(&self.journal, self.pool, &set.home_id)?;
        let arrays = require(certain, "the set was cut off")
            .and_then(|()| missed(self.pool, layout, set, disk));
        let arrays = match arrays {
            Ok(arrays) => arrays,
            Err(e) => {
                tracing::warn!(pool = self.pool, home = %set.home_id, %e, "md can't just update the disk");
                return Ok(false);
            }
        };
        for (tier, others, parts, sectors, chunk) in &arrays {
            let uuid = format!("--uuid={}", tier.uuid);
            let mut args = vec!["--assemble", "--run", &tier.md, &uuid];
            args.extend(others.iter().map(String::as_str));
            missed::before_assembly(
                &self.journal,
                self.pool,
                &set.home_id,
                tier.index,
                tier.members,
                &args,
            );
            command("mdadm", &args)?;
            if reshape::sys(&tier.md, "array_state")?.starts_with("read") {
                command("mdadm", &["--readwrite", &tier.md])?;
            }
            let dev = self.device(set, tier.index, disk);
            let added = missed::mark(&tier.md, others, parts, *sectors, *chunk).and_then(|()| {
                let added = session::manage_spare(
                    self.pool,
                    &tier.md,
                    vec!["--re-add".into(), dev.clone()],
                );
                added.ok_or_else(unknown_spare)?
            });
            if let Err(e) = added {
                if e.0 == UNKNOWN_SPARE {
                    return Err(e);
                }
                tracing::warn!(pool = self.pool, home = %set.home_id, %e, "md does not take the disk back as it is");
                self.stop(set, disk)?;
                return Ok(false);
            }
            let name = std::fs::canonicalize(&dev).map_err(unavailable)?;
            let name = name.file_name().and_then(|n| n.to_str());
            let name = name.ok_or_else(|| invalid("invalid md member"))?;
            let away = tier.members.len() - others.len() - 1;
            if let Err(e) = self.wait_for_copy(job, set, tier, away, name) {
                if job.stopped().is_some() {
                    return Err(e);
                }
                tracing::warn!(pool = self.pool, home = %set.home_id, %e, "a disk did not get all that it missed");
                self.stop(set, disk)?;
                self.store()?.check_loss(self.pool)?;
                return Ok(false);
            }
        }
        self.stop(set, disk)?;
        let clean = arrays.iter().all(|(tier, ..)| {
            tier.members.iter().all(|m| {
                let dev = self.device(set, tier.index, &m.member_guid);
                Marks::read(&dev).is_ok_and(|map| !map.filling && map.parts.is_empty())
            })
        });
        super::same_age(self.pool, set, &layout.members)?;
        if !clean {
            return Ok(false);
        }
        tracing::info!(pool = self.pool, home = %set.home_id, arrays = arrays.len(), "a disk got the saves that it missed");
        Ok(true)
    }

    /// Whether a running array lost one of the disks that it is filled from.
    fn parted(&self, job: &Job, layout: &Layout, set: &ParitySet) -> Result<bool> {
        for tier in tiers(self.pool, set) {
            if Path::new(&tier.md).try_exists().map_err(unavailable)?
                && away(&self.places(set, &tier, None)?, tier.members, &job.source)
                    > missing(layout, tier.members, &job.source)
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn begun(&self, job: &Job) -> bool {
        (job.home.iter()).any(|h| h.slices.values().any(|s| s.added.is_some()))
    }

    fn derive_parity(&self, set: &ParitySet, lost: usize) -> Result<()> {
        derive(self.pool, set, lost)?;
        session::prove(&self.journal, self.pool, &set.home_id)?;
        self.journal
            .replace(&forced_path(self.pool, &set.home_id), &false)
    }

    fn outdated(&self, layout: &Layout, set: &ParitySet) -> Result<usize> {
        let mut most = session::left_behind(self.pool, &set.home_id)?.len();
        for tier in tiers(self.pool, set) {
            if Path::new(&tier.md).try_exists().map_err(unavailable)? {
                let away = away(&self.places(set, &tier, None)?, tier.members, "");
                most = most.max(away.saturating_sub(missing(layout, tier.members, "")));
            }
        }
        Ok(most)
    }

    fn close(&self, s: &Store, job: &Job) -> Result<()> {
        let held = |h: &&Home| job.holds(&h.id) && self.begun(job);
        let Some(home) = job.home.as_ref().filter(held) else {
            return Ok(());
        };
        let layout = s.verified_layout(self.pool)?;
        let set = layout.parity_sets.iter().find(|p| p.home_id == home.id);
        set.map_or(Ok(()), |set| self.stop(set, &job.target))
    }

    fn stop(&self, set: &ParitySet, target: &str) -> Result<()> {
        let dir = mount_path(self.pool, &set.home_id);
        guard::verified_unmount_opt(&dir, Some(&set.fs_uuid), None)?;
        for tier in tiers(self.pool, set) {
            if !Path::new(&tier.md).try_exists().map_err(unavailable)? {
                continue;
            }
            let own = tier.members.iter().map(|m| m.member_guid.as_str());
            let own = own
                .chain([target])
                .map(|m| span::tier_dm_name(self.pool, m, &set.home_id, tier.index));
            guard::verified_md_stop(&tier.md, Some(tier.uuid), &own.collect())?;
        }
        Ok(())
    }

    fn device(&self, set: &ParitySet, tier: u32, member: &str) -> String {
        format!(
            "/dev/mapper/{}",
            span::tier_dm_name(self.pool, member, &set.home_id, tier)
        )
    }

    fn slice(
        &self,
        job: &mut Job,
        layout: &Layout,
        set: &ParitySet,
        tier: &Tier,
        target: &Member,
    ) -> Result<ParityMember> {
        let slice = self
            .home(job)?
            .slices
            .get(&tier.index)
            .cloned()
            .unwrap_or_default();
        if let Some(new) = slice.added {
            return Ok(new);
        }
        if job.in_place() {
            let own = |m: &&ParityMember| m.member_guid == job.source;
            let own =
                (tier.members.iter().find(own)).ok_or_else(|| invalid("missing parity disk"))?;
            let dev = open(self.pool, layout, set, tier.index, own)?;
            if !blank_header(&dev)? {
                command("mdadm", &["--zero-superblock", &dev])?;
            }
            self.home(job)?.slices.entry(tier.index).or_default().added = Some(own.clone());
            job.save(&self.journal, self.pool)?;
            return Ok(own.clone());
        }
        let front = |bytes| {
            let front = super::super::ready::replacement_front(set, bytes);
            require(
                front.is_none_or(|n| tier.offset * 512 < n),
                "the header of the parity array is too large",
            )?;
            Ok::<_, crate::operation::Refusal>(front)
        };
        let mut job_copy = job.clone();
        let mut save = |p: Option<&ZeroProofProgress>| {
            self.home(&mut job_copy)?
                .slices
                .entry(tier.index)
                .or_default()
                .progress = p.cloned();
            job_copy.save(&self.journal, self.pool)
        };
        let journal_bytes = tier.members[0].journal_size;
        let new = if tier.index == 0 {
            reshape::prepare_slice(
                self.pool,
                layout,
                target,
                set,
                front(set.member_bytes)?,
                slice.progress,
                &mut save,
            )?
        } else {
            let bytes = set
                .extra_tiers
                .iter()
                .find(|t| t.tier_index == tier.index)
                .ok_or_else(|| invalid("missing parity tier"))?
                .member_bytes;
            let front = front(bytes)?;
            let mut prove = |progress: Option<ZeroProofProgress>| {
                span::provision_and_prove_tier_member(
                    self.pool,
                    target,
                    &set.home_id,
                    tier.index,
                    bytes,
                    journal_bytes,
                    set.marks.as_ref(),
                    span::Preparation::Replacement(front),
                    progress,
                    |p| save(Some(p)),
                )
            };
            let resumed = slice.progress.is_some();
            match prove(slice.progress) {
                // An interrupted format can report success. Start again.
                Err(e) if resumed && !super::super::writers::cohort::ended_by_stop() => {
                    tracing::warn!(pool = self.pool, %e, "formatting the new disk again");
                    prove(None)?
                }
                proven => proven?,
            }
        };
        require(
            new.provided_data_sectors >= tier.members[0].provided_data_sectors,
            "the new slice is too small",
        )?;
        *job = job_copy;
        self.home(job)?.slices.entry(tier.index).or_default().added = Some(new.clone());
        job.save(&self.journal, self.pool)?;
        Ok(new)
    }

    fn places(
        &self,
        set: &ParitySet,
        tier: &Tier,
        new: Option<&ParityMember>,
    ) -> Result<BTreeMap<String, Option<usize>>> {
        let detail = command("mdadm", &["--detail", &tier.md])?;
        let names: BTreeMap<String, &str> = tier
            .members
            .iter()
            .chain(new)
            .map(|m| m.member_guid.as_str())
            .map(|m| {
                (
                    span::tier_dm_name(self.pool, m, &set.home_id, tier.index),
                    m,
                )
            })
            .collect();
        let allowed = names.keys().cloned().collect();
        guard::validate_md_components(&tier.md, &detail, Some(tier.uuid), &allowed)?;
        let mut places = BTreeMap::new();
        for (slot, dev) in guard::parse_md_detail_components(&detail)? {
            if let Some(m) = names.get(&guard::resolve_md_component_dm_name(&dev)?) {
                places.insert((*m).to_owned(), slot);
            }
        }
        Ok(places)
    }

    /// Starts all arrays of a set. If one only starts by force, that is tried on
    /// copies first, which needs all of them closed.
    fn assemble(&self, job: &mut Job, layout: &Layout, set: &ParitySet) -> Result<()> {
        let tiers = tiers(self.pool, set);
        let find = |job: &Job| -> Result<Vec<Option<Start>>> {
            let one = |tier| self.closed_array(job, layout, set, tier);
            tiers.iter().map(one).collect()
        };
        let mut found = find(job)?;
        if job.stopped().is_some() {
            require(
                !found.iter().flatten().any(|s| s.force || s.parted),
                CUT_OFF,
            )?;
        }
        if found.iter().flatten().any(|s| s.force) {
            if found.iter().any(Option::is_none) {
                self.stop(set, &job.target)?;
                found = find(job)?;
            }
            require(job.accept_damage, CUT_OFF)?;
            if !dual(set) && try_out(self.pool, layout, set)? {
                self.home(job)?.spare_superblock = true;
                job.save(&self.journal, self.pool)?;
            }
        }
        // md calls the parity clean even if a disk dropped out before the
        // marked areas were repaired.
        let striped = found.iter().flatten().any(|s| s.striped);
        if found.iter().flatten().any(|s| s.force)
            || striped && session::marked(&self.journal, self.pool, set)
        {
            require(job.accept_damage, CUT_OFF)?;
            note_forced(&self.journal, self.pool, &set.home_id)?;
        }
        for (tier, start) in tiers.iter().zip(&found) {
            let Some(start) = start else { continue };
            let uuid = format!("--uuid={}", tier.uuid);
            let mut args = vec!["--assemble", "--run", &tier.md, &uuid];
            if job.stopped().is_some() {
                args.push("--readonly");
            }
            if start.force || start.parted {
                require(job.accept_damage, CUT_OFF)?;
                args.push("--force");
            }
            args.extend(start.devices.iter().map(String::as_str));
            missed::before_assembly(
                &self.journal,
                self.pool,
                &set.home_id,
                tier.index,
                tier.members,
                &args,
            );
            command("mdadm", &args)?;
            if tier.index > 0 {
                command("btrfs", &["device", "scan", &tier.md])?;
            }
        }
        if self.home(job)?.spare_superblock {
            recover_superblock(&md_device_path(self.pool, &set.home_id))?;
            self.home(job)?.spare_superblock = false;
            job.save(&self.journal, self.pool)?;
        }
        note_dirty(self.pool, &set.home_id, false);
        Ok(())
    }

    /// How to start an array from the surviving members and a new one that md
    /// already knows. None if it runs.
    fn closed_array(
        &self,
        job: &Job,
        layout: &Layout,
        set: &ParitySet,
        tier: &Tier,
    ) -> Result<Option<Start>> {
        if Path::new(&tier.md).try_exists().map_err(unavailable)? {
            return Ok(None);
        }
        let mut devices = vec![];
        let mut roles = BTreeSet::new();
        let (mut dirty, mut logged) = (false, true);
        let mut counts = BTreeSet::new();
        for pm in present(layout, tier.members) {
            let dev = open(self.pool, layout, set, tier.index, pm)?;
            let out = command("mdadm", &["--examine", &dev])?;
            let head = match tier.kind {
                Some(kind) => span::parse_tier_member_examine(&out, kind)?,
                None => parse_member_header(&out)?,
            };
            require(
                head.array_uuid == tier.uuid
                    && (tier.kind.is_some() || head.dual == dual(set))
                    && head.data_offset_sectors == tier.offset
                    && head.raid_devices as usize == tier.members.len()
                    && roles.insert(head.device_role)
                    && tier
                        .members
                        .get(head.device_role as usize)
                        .is_some_and(|m| m.member_guid == pm.member_guid),
                "a surviving parity disk doesn't match the pool's records",
            )?;
            dirty |= head.state_dirty;
            logged &= head.has_ppl;
            counts.insert(head.events);
            devices.push(dev);
        }
        // One of them dropped out while the part was filled. Nothing was saved
        // meanwhile, so it still fits the others, but the part starts again.
        let parted = job.in_place() && counts.len() > 1;
        require(!parted || job.accept_damage, CUT_OFF)?;
        let added = (job.home.as_ref())
            .and_then(|home| home.slices.get(&tier.index))
            .and_then(|s| s.added.clone());
        if job.stopped().is_none()
            && let Some(new) = &added
        {
            let dev = open(self.pool, layout, set, tier.index, new)?;
            // As a spare it has no place yet, and md would choose one.
            if parted && !blank_header(&dev)? {
                command("mdadm", &["--zero-superblock", &dev])?;
            }
            if !blank_header(&dev)?
                && command("mdadm", &["--examine", &dev]).is_ok_and(|out| {
                    out.contains(tier.uuid) && !out.contains("Device Role : spare")
                })
            {
                devices.push(dev);
            }
        }
        let striped = tier.kind != Some(TierKind::Raid1Mirror);
        Ok(Some(Start {
            devices,
            striped,
            force: striped && dirty && !logged,
            parted,
        }))
    }

    // Reads all files through filesystem checksums; also lists unchecksummed files when damaged or forced.
    fn inspect(&self, layout: &Layout, set: &ParitySet, forced: bool) -> Result<(Findings, bool)> {
        let dir = mount_path(self.pool, &set.home_id);
        let unsaved = self.mount(set, &dir)?;
        let status = super::super::linux::scrub_status(&dir, true)?;
        let clean = readable(&status);
        let bad = if clean {
            None
        } else {
            match damaged::find(&dir, Some(&status), 1) {
                Ok(damaged::Damage::Files(files, _)) => Some(files),
                Ok(damaged::Damage::Untied(why)) => {
                    tracing::warn!(pool = self.pool, why, "damage not tied to files");
                    None
                }
                Err(e) => {
                    tracing::warn!(pool = self.pool, %e, "damaged files looked for by reading only");
                    None
                }
            }
        };
        let mut found = Damage {
            root: format!("{dir}/"),
            layout,
            read: !clean,
            unchecked: true,
            broken: unsaved,
            list: Findings {
                unsaved,
                ..Default::default()
            },
            room: [MAX_LIST / 2; 2],
            bad,
            met: BTreeSet::new(),
            striped: false,
            wanted: 0,
            blocks: BTreeSet::new(),
        };
        if !clean || forced {
            found.walk(Path::new(&dir), 0)?;
        }
        if found.accounted() {
            found.list.tied = Some(set.fs_uuid.clone());
            // New damage can also have hit files that have no checksums.
            let known = all_findings(&self.journal, self.pool)?
                .get(&set.home_id)
                .is_some_and(|f| f.tied.is_some() || !f.damaged.is_empty());
            if found.list.damaged.is_empty() && known && !forced {
                found.list = Findings {
                    tied: found.list.tied,
                    ..Default::default()
                };
            }
        } else if !clean && found.list.damaged.is_empty() && found.list.unlisted == 0 {
            // Damage without a readable name: nothing the owner could restore.
            found.broken = true;
            found.list.damaged.push("storage records".into());
        }
        Ok((found.list, found.broken))
    }

    fn commit(&self, job: &mut Job, set: &ParitySet, live: bool) -> Result<ParitySet> {
        let mut s = self.store()?;
        let base = s
            .history(self.pool)?
            .tip()
            .cloned()
            .ok_or_else(|| invalid("missing pool head"))?;
        let source = job.source.clone();
        let target = job.target.clone();
        let home = self.home(job)?;
        let added = |tier: u32| -> Result<ParityMember> {
            home.slices
                .get(&tier)
                .and_then(|s| s.added.clone())
                .ok_or_else(|| invalid("missing rebuilt slice"))
        };
        // Other folders can have changed since the repair began.
        let mut next = (*s.verified_layout(self.pool)?).clone();
        let slot = next
            .parity_sets
            .iter_mut()
            .find(|p| *p == set)
            .ok_or_else(|| invalid("parity storage changed during the repair"))?;
        for m in slot.members.iter_mut().filter(|m| m.member_guid == source) {
            *m = added(0)?;
        }
        for tier in &mut slot.extra_tiers {
            let index = tier.tier_index;
            for m in tier.members.iter_mut().filter(|m| m.member_guid == source) {
                *m = added(index)?;
            }
        }
        if let DiskScope::Exact { members } = &mut slot.policy.scope
            && members.remove(&source)
        {
            members.insert(target);
        }
        let before = set;
        let set = slot.clone();
        if live {
            require(
                session::copying(self.pool, before, &job.digest, &job.target),
                "the open repair was interrupted",
            )?;
            session::require_in_use(&s.journal, self.pool, before)?;
            self.whole(&set)?;
        }
        super::super::policy::check_record_budget(&next, true)?;
        super::super::failpoint("parity-rebuild-before-commit")?;
        next.validate(s.installation())?;
        s.check_loss(self.pool)?;
        let disks = next
            .members
            .iter()
            .cloned()
            .map(RecordDisk::open)
            .collect::<Result<Vec<_>>>()?;
        let head = s.commit(
            self.pool,
            Some(&base),
            SmartOperation::SmartPoolDiskReplace,
            &job.digest,
            &next,
            &disks,
        )?;
        use super::super::writers::cohort::Cohort;
        if !Cohort::lookup_all(self.pool).is_empty() {
            super::super::readiness::advance_writers(&base, &head, &next)?;
            Cohort::advance_pool_heads(self.pool, &head);
        }
        self.home(job)?.committed = true;
        if live {
            // Keep the log through the online check. The next offline start
            // can switch back to a bitmap without breaking open handles.
            session::publish_copy(&s.journal, self.pool, before, &set)?;
            self.home(job)?.protected = true;
        }
        job.save(&s.journal, self.pool)?;
        Ok(set)
    }

    /// md can report a completed copy with unreadable sectors. Check before
    /// switching protection (which can stop md), and again before admitting it.
    fn whole(&self, set: &ParitySet) -> Result<()> {
        healthy(self.pool, set, true, false)?;
        let md = md_dir(&md_device_path(self.pool, &set.home_id))?;
        for slot in 0..set.members.len() {
            let device = md_slot(&md, slot)?;
            for list in ["bad_blocks", "unacknowledged_bad_blocks"] {
                require(
                    md_field(&md, &format!("{device}/{list}"))?.is_empty(),
                    "the rebuilt set has unreadable blocks",
                )?;
            }
        }
        Ok(())
    }

    // Checks the rebuilt set online; if any error occurs, closes it for a full offline inspection.
    pub(super) fn check_in_use(&self, layout: &Layout, set: &ParitySet) -> Result<bool> {
        use super::super::{pool_check, readiness, writers::cohort};
        let clean = (|| {
            require(
                pool_check::begin_in_use(self.mount, self.pool, &set.home_id)?.is_some(),
                "the set is not open for saving",
            )?;
            let checked = session::check(&self.journal, self.pool, set, None, false);
            session::settle(self.mount, self.pool, set)?;
            let proof = checked?;
            verify_scrub_completion(&proof)?;
            let repaired = proof.repaired.into_iter();
            let repaired = repaired.map(|(member, blocks)| (member, (blocks, 0)));
            pool_check::keep_errors(&self.journal, self.pool, repaired.collect(), &[])?;
            check_source(self.pool, set, None)?;
            let status =
                super::super::linux::scrub_status(&mount_path(self.pool, &set.home_id), true)?;
            require(
                super::super::linux::clean_scrub(&status),
                "the file system has damaged blocks",
            )?;
            session::require_in_use(&self.journal, self.pool, set)?;
            forget_damage(&self.journal, self.pool, set)
        })();
        let Err(e) = clean else {
            return Ok(true);
        };
        if cohort::ended_by_stop() {
            return Err(e);
        }
        tracing::warn!(pool = self.pool, home = %set.home_id, %e, "the rebuilt set is checked again while it is closed");
        session::fence_for_check(&self.journal, self.pool, set)?;
        self.store()?
            .withdraw_home(self.pool, layout, &set.fs_uuid)?;
        readiness::refresh_soon(self.mount);
        Ok(false)
    }

    // Requires a full check before resuming writes when no prior proof exists.
    fn verify(
        &self,
        job: &mut Job,
        layout: &Layout,
        set: &ParitySet,
        proof: Option<u64>,
    ) -> Result<Option<bool>> {
        let proof = proof.filter(|_| {
            self.whole(set)
                .inspect_err(|e| tracing::warn!(pool = self.pool, %e, "checking the copy offline"))
                .is_ok()
        });
        self.home(job)?.committed = true;
        reshape::restore_protection(&self.journal, self.pool, layout, set)?;
        self.home(job)?.protected = true;
        job.save(&self.journal, self.pool)?;
        let mut generation = session::begin(&self.journal, self.pool, set)?;
        if let Err(e) = assemble_readonly(&self.journal, self.pool, set, &layout.members) {
            // Without the newest saves the files can at least be copied.
            if !self
                .mount(set, &mount_path(self.pool, &set.home_id))
                .unwrap_or(false)
            {
                return Err(e);
            }
            let home = self.home(job)?;
            (home.found, home.broken) = (true, true);
            self.keep_findings(
                job,
                layout,
                set,
                Findings {
                    unsaved: true,
                    ..Default::default()
                },
            )?;
            job.save(&self.journal, self.pool)?;
            return Ok(Some(false));
        }
        check_source(self.pool, set, None)?;
        // A restart can leave the assembled set waiting for its last save
        // to be read. The repair owns the pool, so it must do that here.
        if session::unread(self.pool, &set.home_id) {
            super::super::pool_check::read_newest(self.mount, self.pool, layout, set)?;
        }
        let dir = mount_path(self.pool, &set.home_id);
        let home = damage::Home {
            pool: self.pool,
            area: &set.fs_uuid,
            layout,
            root: &dir,
        };
        let earlier = damage::EarlierReport::begin(&self.journal, &home, || errors_of(&dir))
            .unwrap_or_else(|e| {
                tracing::warn!(pool = self.pool, %e, "earlier disk errors left for a separate check");
                None
            });
        if let Some(before) = proof
            && before.checked_add(1) == Some(generation)
            && !may_be_damaged(&self.journal, self.pool, set)?
            && self.whole(set).inspect_err(|e| tracing::warn!(pool = self.pool, %e, "checking the reassembled copy offline")).is_ok()
        {
            {
                let s = self.store()?;
                s.check_loss(self.pool)?;
                require(
                    s.verified_layout(self.pool)?.parity_sets.contains(set),
                    "rebuilt storage changed",
                )?;
                session::resume_copy(&self.journal, self.pool, set, generation)?;
            }
            super::super::readiness::refresh_soon(self.mount);
            if self.check_in_use(layout, set)? {
                if let Some(report) = earlier
                    && let Err(e) = self.settle_report(set, report, true)
                {
                    tracing::warn!(pool = self.pool, %e, "earlier disk errors left for a separate check");
                }
                return Ok(Some(true));
            }
            return Ok(None);
        }
        let proof = session::check(&self.journal, self.pool, set, None, false)?;
        // Which files a wrong stripe belongs to is only known for those with
        // checksums, so the others are named as well.
        let wrong = proof.mismatch_cnt > 0 || forced(&self.journal, self.pool, &set.home_id)?;
        if proof.mismatch_cnt == 0 {
            verify_scrub_completion(&proof)?;
        }
        let (found, broken) = self.inspect(layout, set, wrong)?;
        let known = all_findings(&self.journal, self.pool)?
            .remove(&set.home_id)
            .unwrap_or_default();
        let unchecked = if wrong || !found.damaged.is_empty() || !found.unchecked.is_empty() {
            found.unchecked.clone()
        } else {
            known.unchecked
        };
        let home = self.home(job)?;
        let news = found.damaged.iter().any(|f| !known.damaged.contains(f));
        if broken || found.worth_a_look() && (news || !home.accepted) {
            home.accepted = false;
            home.broken = broken;
            home.found = true;
            self.keep_findings(job, layout, set, Findings { unchecked, ..found })?;
            job.save(&self.journal, self.pool)?;
            return Ok(Some(false));
        }
        let clean = found.damaged.is_empty() && found.tied.is_none() && !found.unsaved;
        if found.damaged.is_empty() {
            match found.tied {
                Some(area) => {
                    let home = (&set.home_id[..], &set.fs_uuid[..]);
                    clear_damage(&self.journal, self.pool, home, Some(area))?;
                }
                None => forget_damage(&self.journal, self.pool, set)?,
            }
        } else {
            let tied = found.tied.is_some();
            self.keep_findings(job, layout, set, Findings { unchecked, ..found })?;
            if tied {
                super::super::damage::settle_checksums(
                    &self.journal,
                    self.pool,
                    &set.fs_uuid,
                    &dir,
                )?;
            }
        }
        if wrong {
            // The files are what the owner saw. Derive the parity from them,
            // and prove it with another check.
            self.derive_parity(set, 0)?;
            let proof = session::check(&self.journal, self.pool, set, None, false)?;
            require(
                proof.mismatch_cnt == 0,
                "The disks keep returning different data. Shut the server down, disconnect the disk that reports errors, and start again. Then go on without it and repair the pool with a new disk.",
            )?;
            verify_scrub_completion(&proof)?;
            // This check proves the set anew.
            generation = session::begin(&self.journal, self.pool, set)?;
        }
        session::finish(&self.journal, self.pool, set, generation, None, || {
            restore(self.pool, set)
        })?;
        // Rewrites single bad copies of records that have a second one.
        let scrubbed = scrub(&dir, false)?;
        if let Some(report) = earlier
            && clean
            && let Err(e) = self.settle_report(set, report, scrubbed)
        {
            tracing::warn!(pool = self.pool, %e, "earlier disk errors left for a separate check");
        }
        Ok(Some(true))
    }

    fn settle_report(
        &self,
        set: &ParitySet,
        report: damage::EarlierReport,
        scrubbed: bool,
    ) -> Result<()> {
        let s = self.store()?;
        let current = s.verified_layout(self.pool)?;
        s.check_home_loss(self.pool, &current, &set.fs_uuid)?;
        let md = md_device_path(self.pool, &set.home_id);
        if current.parity_sets.contains(set)
            && session::healthy_open(&self.journal, self.pool, set)?
            && !super::super::activation::unreplayed(&[md])
        {
            check_source(self.pool, set, None)?;
            let dir = mount_path(self.pool, &set.home_id);
            report.finish(&self.journal, scrubbed, errors_of(&dir)?)?;
        }
        Ok(())
    }

    fn keep_findings(
        &self,
        job: &Job,
        layout: &Layout,
        set: &ParitySet,
        mut found: Findings,
    ) -> Result<()> {
        let mut all = all_findings(&self.journal, self.pool)?;
        found.without = gone(layout, set).into_iter().collect();
        if !job.in_place() {
            found.without.insert(job.source.clone());
        }
        if let Some(before) = all.remove(&set.home_id) {
            found.removed = before.names_damage();
            found.without.extend(before.without);
        }
        if !found.damaged.is_empty() {
            super::super::activation::look_ahead(self.pool, &set.fs_uuid, 1);
        }
        all.insert(set.home_id.clone(), found);
        save_findings(&self.journal, self.pool, &all)
    }
}

fn scrub(dir: &str, readonly: bool) -> Result<bool> {
    Ok(readable(&super::super::linux::scrub_status(dir, readonly)?))
}

fn readable(status: &str) -> bool {
    super::super::linux::clean_scrub(status) || super::super::linux::every_block_has_a_copy(status)
}

struct Damage<'a> {
    root: String,
    layout: &'a Layout,
    read: bool,
    unchecked: bool,
    broken: bool,
    list: Findings,
    /// What is left for unchecked and for damaged names. Neither may crowd out
    /// the other.
    room: [usize; 2],
    /// The files that own damaged blocks, if a check could tell, and those of
    /// them that have a name.
    bad: Option<BTreeSet<damaged::File>>,
    met: BTreeSet<damaged::File>,
    striped: bool,
    /// How many damaged blocks to look for, and those that were found.
    /// Snapshots and hard links share them.
    wanted: u64,
    blocks: BTreeSet<(u64, u64)>,
}

impl Damage<'_> {
    /// Whether every damaged block belongs to files on the list, or to none.
    fn accounted(&self) -> bool {
        !self.broken && self.bad.as_ref().is_some_and(|bad| *bad == self.met)
    }
    fn add(&mut self, path: &Path, damaged: bool) {
        let path = path.to_string_lossy();
        let path = path.strip_prefix(&self.root).unwrap_or(&path);
        let (top, rest) = path.split_once('/').unwrap_or((path, ""));
        let folder = self.layout.folders.iter().find_map(|f| {
            if top == format!("f{}", f.id) {
                return Some(f.name.clone());
            }
            let old = |s: &&Snapshot| top == format!(".history-{}", s.id);
            let at = f.snapshots.iter().find(old)?.created;
            let at = jiff::Timestamp::from_second(at).ok()?;
            let at = at.to_zoned(jiff::tz::TimeZone::system());
            Some(format!("{} ({})", f.name, at.strftime("%Y-%m-%d %H:%M")))
        });
        let folder = folder.as_deref().unwrap_or(top);
        let name = format!("{folder}/{rest}");
        let room = &mut self.room[usize::from(damaged)];
        let Some(left) = room.checked_sub(name.len() + 3) else {
            self.list.unlisted += 1;
            return;
        };
        *room = left;
        if damaged {
            self.list.damaged.push(name);
        } else {
            self.list.unchecked.push(name);
        }
    }
    /// `subvolume` is the one that the parent folder is in.
    fn walk(&mut self, dir: &Path, mut subvolume: u64) -> Result<()> {
        if self.bad.is_some() && std::fs::metadata(dir).is_ok_and(|m| m.ino() == 256) {
            subvolume = damaged::subvolume(dir)?;
        }
        let Ok(entries) = std::fs::read_dir(dir) else {
            self.broken = true;
            self.add(dir, true);
            return Ok(());
        };
        for entry in entries {
            let Ok(entry) = entry else {
                self.broken = true;
                self.add(dir, true);
                break;
            };
            let path = entry.path();
            match entry.metadata() {
                Err(_) => {
                    self.broken = true;
                    self.add(&path, true);
                }
                Ok(m) if m.is_dir() => self.walk(&path, subvolume)?,
                Ok(m) if m.is_file() => {
                    let file = (subvolume, m.ino());
                    let known = self.bad.as_ref().is_some_and(|b| b.contains(&file));
                    if known {
                        self.met.insert(file);
                    }
                    let left = self.wanted.saturating_sub(self.blocks.len() as u64);
                    let unread = match self.read && !known {
                        true => unreadable(&path, self.striped, left.max(1)),
                        false => vec![],
                    };
                    if known || !unread.is_empty() {
                        self.blocks
                            .extend(unread.into_iter().map(|at| (m.ino(), at)));
                        self.add(&path, true);
                    } else if self.unchecked && m.len() > 0 && !has_checksums(&path) {
                        self.add(&path, false);
                    }
                }
                Ok(_) => {}
            }
        }
        Ok(())
    }
}

/// How many copies of a block Btrfs keeps in this home.
fn copies(layout: &Layout, area: &str) -> u64 {
    let area = layout.areas.iter().find(|a| a.fs_uuid == area);
    let copies = area.map_or(1, |a| match a.preset {
        SmartPreset::Fast => 1,
        SmartPreset::Safe => a.legs.len().min(2),
        SmartPreset::SuperSafe => a.legs.len().min(3),
    });
    copies.max(1) as u64
}

pub(in super::super) fn unreadable_files(
    root: &str,
    layout: &Layout,
    area: &str,
    uncorrectable: u64,
) -> (Vec<String>, usize, bool) {
    let copies = copies(layout, area);
    let area = layout.areas.iter().find(|a| a.fs_uuid == area);
    let mut damage = Damage {
        root: format!("{root}/"),
        layout,
        read: true,
        unchecked: false,
        broken: false,
        list: Findings::default(),
        room: [1 << 16; 2],
        bad: None,
        met: BTreeSet::new(),
        striped: area.is_some_and(|a| a.preset == SmartPreset::Fast && a.legs.len() > 1),
        wanted: uncorrectable.div_ceil(copies),
        blocks: BTreeSet::new(),
    };
    if damage.walk(Path::new(root), 0).is_err() {
        return Default::default();
    }
    let mut names = damage.list.damaged;
    // One of each folder first, so that all of these are on the list.
    let mut folders = BTreeSet::new();
    let (mut first, rest): (Vec<_>, Vec<_>) = names
        .into_iter()
        .partition(|name| folders.insert(name.split('/').next().map(str::to_owned)));
    let shown = first.len().max(5);
    first.extend(rest);
    names = first;
    let more = names.len().saturating_sub(shown) + damage.list.unlisted as usize;
    names.truncate(shown);
    let complete =
        !damage.broken && damage.list.unlisted == 0 && damage.blocks.len() as u64 >= damage.wanted;
    (names, more, complete)
}

/// The files whose copies can't be proven equal by reading them.
pub(in super::super) fn unchecked_files(root: &str, layout: &Layout) -> Result<Vec<String>> {
    let mut damage = Damage {
        root: format!("{root}/"),
        layout,
        read: false,
        unchecked: true,
        broken: false,
        list: Findings::default(),
        room: [1 << 12; 2],
        bad: None,
        met: BTreeSet::new(),
        striped: false,
        wanted: 0,
        blocks: BTreeSet::new(),
    };
    damage.walk(Path::new(root), 0)?;
    let list = damage.list;
    let mut names = list.unchecked;
    if list.unlisted > 0 {
        names.push(format!("{} more files", list.unlisted));
    }
    Ok(names)
}

fn has_checksums(path: &Path) -> bool {
    std::fs::File::open(path)
        .map_err(unavailable)
        .and_then(|f| rustix::fs::ioctl_getflags(&f).map_err(unavailable))
        .is_ok_and(|flags| !flags.contains(rustix::fs::IFlags::NOCOW))
}

fn unreadable(path: &Path, striped: bool, limit: u64) -> Vec<u64> {
    const BLOCK: u64 = 4096;
    let Ok(file) = std::fs::File::open(path) else {
        return vec![0];
    };
    let mut stripes = striped.then(|| Stripes::new(&file));
    let mut buf = vec![0u8; 1 << 20];
    let (mut at, mut bad) = (0, vec![]);
    while (bad.len() as u64) < limit {
        let read = match &mut stripes {
            Some(stripes) => stripes.read_at(&mut buf, at),
            None => file.read_at(&mut buf, at),
        };
        match read {
            Ok(0) => break,
            Ok(n) => at += n as u64,
            // A read ends early before a damaged block, so this is one.
            Err(_) => {
                bad.push(at);
                at = (at / BLOCK + 1) * BLOCK;
            }
        }
    }
    bad
}

pub(super) fn derive(pool: &str, set: &ParitySet, lost: usize) -> Result<()> {
    for tier in tiers(pool, set)
        .iter()
        .filter(|t| t.kind != Some(TierKind::Raid1Mirror))
    {
        std::fs::write(sysfs(&tier.md, "sync_action")?, "repair").map_err(unavailable)?;
        settle(&tier.md, lost, None)?;
    }
    Ok(())
}

/// Derives the parity of a closed set from its files again if they are all
/// right, and returns the check and the scrub that prove it.
pub(in super::super) fn match_parity(
    j: &Journal,
    pool: &str,
    layout: &Layout,
    set: &ParitySet,
    cache: Option<&super::Cache>,
) -> Result<Option<(super::ScrubProof, String)>> {
    // A scrub reads what the SSD has, not what is on the disks below it, and
    // the mismatch may be in an added tier, whose parity isn't derived here.
    if cache.is_some() || set.is_spanned() {
        return Ok(None);
    }
    let dir = mount_path(pool, &set.home_id);
    check_source(pool, set, cache)?;
    let status = super::super::damage::read_closed(j, pool, &set.fs_uuid, &dir)?;
    if !super::super::linux::clean_scrub(&status) || !damaged::sound(&dir)? {
        return Ok(None);
    }
    // For a file without checksums the parity may be what is right.
    if !unchecked_files(&dir, layout)?.is_empty() {
        return Ok(None);
    }
    tracing::warn!(pool, home = %set.home_id, "deriving the parity from the files again");
    derive(pool, set, 0)?;
    session::check(j, pool, set, cache, false).map(|proof| Some((proof, status)))
}

/// Only change arrays that still use both system defaults.
pub(super) struct RecoveryLimits(PathBuf);
impl RecoveryLimits {
    /// Saves go first while a repair is faster than `least`.
    pub(super) fn set(md: &str, least: &str) -> Result<Self> {
        let path = md_dir(md)?;
        for key in ["sync_speed_min", "sync_speed_max"] {
            require(
                md_field(&path, key)?.ends_with("(system)"),
                "custom recovery limits",
            )?;
        }
        let limits = Self(path);
        for (key, value) in [("sync_speed_max", "131072"), ("sync_speed_min", least)] {
            std::fs::write(limits.0.join(key), value).map_err(unavailable)?;
        }
        Ok(limits)
    }
}
impl Drop for RecoveryLimits {
    fn drop(&mut self) {
        for key in ["sync_speed_min", "sync_speed_max"] {
            if let Err(e) = std::fs::write(self.0.join(key), "system") {
                tracing::warn!(%e, key, "could not restore the recovery speed");
            }
        }
    }
}

const STOPPED: &str = "smart-repair-unreadable";

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Stopped {
    view: String,
    tier: u32,
    slot: usize,
    survivor: String,
    sector: u64,
    #[serde(default)]
    scanned: bool,
}

impl Stopped {
    fn key(&self, pool: &str) -> (String, String) {
        (pool.into(), format!("rescue-{}", self.view))
    }

    fn mounted(&self, pool: &str, set: &ParitySet) -> Result<bool> {
        let dir = mount_path(pool, &set.home_id);
        let view = format!("/dev/mapper/ez-rescue-{}", self.view);
        Ok(mounted(&dir, &set.fs_uuid, 5)?
            && super::super::activation::option(&dir, "ro")?
            && super::super::readiness::verify_mount_backing_device_in_set(&dir, &[&view])?)
    }
}

/// Only fresh reports from this recovery count. A slow disk or an increasing
/// error count alone says nothing about whether md is retrying one block.
struct Watch {
    log: std::fs::File,
    prefix: String,
    first: Option<(String, u64, Instant)>,
}

impl Watch {
    fn start(md: &str) -> Option<Self> {
        let path = std::fs::canonicalize(md).ok()?;
        let name = path.file_name()?.to_str()?;
        let log = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NONBLOCK)
            .open("/dev/kmsg")
            .ok()?;
        Some(Self {
            log,
            prefix: format!("md/raid:{name}: read error not correctable (sector "),
            first: None,
        })
    }

    fn reset(&mut self) {
        use std::io::{Seek, SeekFrom};
        self.first = None;
        let _ = self.log.seek(SeekFrom::End(0));
    }

    fn repeated(&mut self) -> Option<(String, u64)> {
        let mut buf = [0; 8192];
        for _ in 0..2048 {
            let n = self.log.read(&mut buf).ok()?;
            let line = String::from_utf8_lossy(&buf[..n]);
            let Some((sector, dev)) = parse_kmsg_line(&line).and_then(|(_, msg)| {
                msg.lines()
                    .next()?
                    .strip_prefix(&self.prefix)?
                    .strip_suffix(").")?
                    .split_once(" on ")
            }) else {
                continue;
            };
            let sector = sector.parse().ok()?;
            match &self.first {
                Some((disk, at, since))
                    if disk == dev
                        && *at == sector
                        && since.elapsed() >= Duration::from_secs(5) =>
                {
                    return Some((dev.into(), sector));
                }
                None => self.first = Some((dev.into(), sector, Instant::now())),
                _ => {}
            }
        }
        None
    }
}

fn settle(md: &str, lost: usize, new: Option<(&str, bool)>) -> Result<Option<(String, u64)>> {
    let mut watch = new.and_then(|_| Watch::start(md));
    let mut previous = String::new();
    let mut updated = Instant::now();
    loop {
        let action = reshape::sys(md, "sync_action")?;
        if action == "idle" && reshape::sys(md, "degraded")? == lost.to_string() {
            return Ok(None);
        }
        if let Some((new, own)) = new {
            let state = reshape::sys(md, &format!("dev-{new}/state"));
            require(
                state.is_ok_and(|s| !s.split(',').any(|s| s == "faulty")),
                if own {
                    "The disk failed while its part was being rebuilt. Check its cable and power. Don't erase it, because it can hold the only copy of other files."
                } else {
                    "The new disk failed while it was being filled. Shut the server down, check its connection and start again. If it fails again, use another disk."
                },
            )?;
            let gone = reshape::sys(md, "degraded")?.parse::<usize>();
            require(
                !own || gone.is_ok_and(|n| n <= lost + 1),
                "Another disk disconnected during the rebuild. Check its cable and power.",
            )?;
        }
        let progress = reshape::sys(md, "sync_completed")?;
        if progress != previous {
            previous = progress;
            updated = Instant::now();
            if let Some(w) = &mut watch {
                w.reset();
            }
        } else if action == "recover"
            && let Some(w) = &mut watch
            && let Some(bad) = w.repeated()
        {
            return Ok(Some(bad));
        }
        require(
            updated.elapsed() < STALL_TIMEOUT,
            "The rebuild makes no progress. Check that all disks are connected.",
        )?;
        std::thread::sleep(Duration::from_millis(500));
    }
}

pub(super) fn blank_header(dev: &str) -> Result<bool> {
    let mut header = [0u8; 4096];
    std::fs::File::open(dev)
        .and_then(|f| f.read_exact_at(&mut header, 4096))
        .map_err(unavailable)?;
    Ok(header.iter().all(|b| *b == 0))
}

pub(in super::super) fn sysfs(md: &str, key: &str) -> Result<std::path::PathBuf> {
    let real = std::fs::canonicalize(md).map_err(unavailable)?;
    let name = real
        .file_name()
        .ok_or_else(|| invalid("invalid md device"))?;
    Ok(Path::new("/sys/block").join(name).join("md").join(key))
}

pub(in super::super) fn status(pool: &str, layout: &Layout, job: &Job) -> Value {
    let set = job.home.as_ref().map_or_else(
        || layout.parity_sets.iter().find(|set| job.fills(set)),
        |h| layout.parity_sets.iter().find(|s| s.home_id == h.id),
    );
    let folders: Vec<&str> = layout
        .folders
        .iter()
        .filter(|f| f.retained_until.is_none() && set.is_some_and(|s| s.fs_uuid == f.area))
        .map(|f| f.name.as_str())
        .collect();
    let home = job.home.as_ref();
    let reading = set.and_then(|s| reading(pool, &s.fs_uuid));
    // The storage can be mounted long before a folder on it is shared.
    let readable: Vec<&str> = (layout.folders.iter())
        .filter(|f| reading == Some(Reading::Open) && set.is_some_and(|s| s.fs_uuid == f.area))
        .filter(|f| super::super::readiness::open_folder(&f.id).is_ok_and(|open| open.is_some()))
        .map(|f| f.name.as_str())
        .collect();
    let mut percent = None;
    let mut eta = None;
    let stage = if home.is_some_and(|h| h.committed) {
        "check"
    } else if let Some(running) = set.and_then(|set| {
        tiers(pool, set).into_iter().find_map(|t| {
            let dir = super::super::telemetry::md_dir(&t.md);
            let sample = super::super::telemetry::sample(dir.as_deref(), t.uuid);
            sample.rebuilding.then_some(sample)
        })
    }) {
        (percent, eta) = running.progress();
        "rebuild"
    } else if home.is_some_and(|h| h.slices.values().all(|s| s.added.is_some())) {
        "check"
    } else {
        percent = home
            .and_then(|h| {
                h.slices
                    .values()
                    .find(|s| s.added.is_none())?
                    .progress
                    .as_ref()
            })
            .filter(|p| p.end() > 0)
            .map(|p| p.next_offset * 100 / p.end());
        "prepare"
    };
    serde_json::json!({
        "folders": folders,
        // Without a lost disk this is the check after a change of the disks.
        "changed": job.source.is_empty(),
        "again": job.in_place(),
        "stage": stage,
        "readable": readable,
        "usedBy": if let Some(Reading::Ending(by)) = &reading { by.as_deref() } else { None },
        "closedForRepair": home.is_some_and(|h| !h.protected)
            && (reading != Some(Reading::Open) || readable.len() < folders.len())
            && set.is_some_and(|s| !session::copying(pool, s, &job.digest, &job.target)),
        "percent": percent,
        "etaSeconds": eta,
        "failed": job.failed,
        "review": job.needs_review(),
        "unreadable": job.stopped().is_some(),
        "retryingRead": job.stopped().is_some_and(|stop| super::super::writers::failed(&stop.key(pool))),
        "broken": home.is_some_and(|h| h.broken),
        "unattended": job.unattended(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_cache_of_copies_can_be_bypassed_for_a_return() {
        use super::super::super::{policy::CacheMode, ssd_tier::tests::sample_record};
        let mut layout = super::super::reshape::tests::fixture(8);
        let set = &layout.parity_sets[0];
        let homes = [set.home_id.clone()];
        let mode = CacheMode::WriteThrough;
        let mut cache = sample_record(
            mode,
            CacheOwnership::Attached {
                attachment_generation: 7,
                mode,
                exclusively_writethrough: false,
            },
        );
        cache.home_id = set.home_id.clone();
        cache.origin_uuid = set.fs_uuid.clone();
        layout.cache_attachments.push(cache);
        assert!(bypass_caches(&mut layout, &homes).is_err());
        let cache = &mut layout.cache_attachments[0];
        cache.ownership = CacheOwnership::Attached {
            attachment_generation: cache.attachment_generation,
            mode,
            exclusively_writethrough: true,
        };
        bypass_caches(&mut layout, &homes).unwrap();
        bypass_caches(&mut layout, &homes).unwrap();
        assert!(matches!(
            layout.cache_attachments[0].ownership,
            CacheOwnership::Bypassed { .. }
        ));
    }

    #[test]
    fn a_part_that_is_filled_again_keeps_only_its_homes_closed() {
        let dir = tempfile::tempdir().unwrap();
        let j = Journal::fixture(dir.path());
        j.initialize().unwrap();
        std::fs::create_dir_all(dir.path().join("pools/p")).unwrap();
        let layout = super::super::reshape::tests::fixture(8);
        let set = layout.parity_sets[0].clone();
        let disk = &set.members[0].member_guid;
        fill_again(&j, "p", disk, vec!["other".into()], "", false).unwrap();
        let job = pending(&j, "p").unwrap().unwrap();
        assert!(!job.accept_damage);
        let returning = BTreeSet::from([disk.clone()]);
        assert!(job.decision_homes(&layout, &returning, "").is_some());
        assert!(job.decision_homes(&layout, &returning, "another").is_none());
        assert!(job.decision_homes(&layout, &BTreeSet::new(), "").is_none());
        assert!(job.unattended() && job.holds("other") && !job.holds(&set.home_id));
        assert!(!blocks(&j, "p", &layout, &set.fs_uuid).unwrap());
        fill_again(&j, "p", disk, vec![set.home_id.clone()], "", false).unwrap();
        assert!(blocks(&j, "p", &layout, &set.fs_uuid).unwrap());
        // Until its part is full, the set can't do without the others.
        let mut layout = layout;
        let other = set.members[1].member_guid.clone();
        let local = |j: &Journal| super::super::super::records::Local {
            filling: filling(j, "p").unwrap(),
            ..Default::default()
        };
        layout.complete(local(&j));
        assert!(!layout.home_stored_on(&set.fs_uuid, |m| m == *disk));
        assert!(!layout.home_readable(&set.fs_uuid, |m| m == other));
        let mut job = pending(&j, "p").unwrap().unwrap();
        job.home = Some(Home {
            id: set.home_id.clone(),
            slices: BTreeMap::new(),
            checked: false,
            found: false,
            broken: false,
            accepted: false,
            committed: true,
            protected: false,
            outdated: 0,
            spare_superblock: false,
            stopped: None,
        });
        job.save(&j, "p").unwrap();
        layout.complete(local(&j));
        assert!(layout.home_readable(&set.fs_uuid, |m| m == other));
    }

    #[test]
    fn only_a_waiting_replacement_can_keep_its_old_admission() {
        let dir = tempfile::tempdir().unwrap();
        let j = Journal::fixture(dir.path());
        j.initialize().unwrap();
        std::fs::create_dir_all(dir.path().join("pools/p")).unwrap();
        let l = super::super::reshape::tests::fixture(8);
        let set = &l.parity_sets[0];
        check_all(&j, "p", &l, set, "").unwrap();
        let mut job = pending(&j, "p").unwrap().unwrap();
        job.source = set.members[1].member_guid.clone();
        job.target = "spare".into();
        job.accept_damage = false;
        let home = job.home.as_mut().unwrap();
        home.id = "other".into();
        job.save(&j, "p").unwrap();
        assert!(!blocks(&j, "p", &l, &set.fs_uuid).unwrap());
        let home = job.home.as_mut().unwrap();
        home.id = set.home_id.clone();
        home.committed = false;
        home.protected = false;
        job.save(&j, "p").unwrap();
        assert!(blocks(&j, "p", &l, &set.fs_uuid).unwrap());
        assert_eq!(status("p", &l, &job)["closedForRepair"], true);
        // It can be read now, but the folder on it isn't shared yet.
        note_reading("p", &set.fs_uuid, Some(Reading::Open));
        let open = status("p", &l, &job);
        assert_eq!(open["readable"], serde_json::json!([]));
        assert_eq!(
            open["closedForRepair"],
            !open["folders"].as_array().unwrap().is_empty()
        );
        assert!(blocks(&j, "p", &l, &set.fs_uuid).unwrap());
        note_reading(
            "p",
            &set.fs_uuid,
            Some(Reading::Ending(Some("bash".into()))),
        );
        let held = status("p", &l, &job);
        assert_eq!(
            (&held["usedBy"], &held["closedForRepair"]),
            (&"bash".into(), &true.into())
        );
        let home = job.home.as_mut().unwrap();
        home.committed = true;
        home.protected = true;
        job.save(&j, "p").unwrap();
        // After a power cut the same job has no live proof.
        assert!(blocks(&j, "p", &l, &set.fs_uuid).unwrap());
    }

    #[test]
    fn a_repair_waits_for_the_owner_when_files_are_damaged() {
        let mut job = Job {
            source: "a".into(),
            target: "b".into(),
            digest: String::new(),
            accept_damage: true,
            home: Some(Home {
                id: "h".into(),
                slices: BTreeMap::new(),
                checked: true,
                found: false,
                broken: false,
                accepted: false,
                committed: false,
                protected: false,
                outdated: 0,
                spare_superblock: false,
                stopped: None,
            }),
            failed: None,
            again: vec![],
        };
        assert!(job.unattended() && job.holds("h") && !job.holds("other"));
        job.home.as_mut().unwrap().found = true;
        // The owner has to be able to open the files while deciding.
        assert!(!job.unattended() && !job.holds("h"));
        let dir = tempfile::tempdir().unwrap();
        let j = Journal::fixture(dir.path());
        j.initialize().unwrap();
        std::fs::create_dir_all(dir.path().join("pools/p")).unwrap();
        job.resume(&j, "p").unwrap();
        assert!(job.unattended() && job.holds("h"));
        job.home.as_mut().unwrap().broken = true;
        assert!(job.resume(&j, "p").is_err());
        let home = job.home.as_mut().unwrap();
        home.broken = false;
        home.stopped = Some(Stopped {
            scanned: false,
            view: "view".into(),
            tier: 0,
            slot: 1,
            survivor: "c".into(),
            sector: 256,
        });
        job.source.clone_from(&job.target);
        job.retry(&j, "p").unwrap();
        fill_again(&j, "p", &job.target, vec!["h".into()], "later", false).unwrap();
        let mut saved = pending(&j, "p").unwrap().unwrap();
        assert!(!saved.unattended() && saved.holds("h"));
        assert!(saved.resume(&j, "p").is_err());
    }

    /// Home x is on disks 1 to 3 and home y on 1, 4 and 5. Disk 6 is new.
    fn two_homes() -> (Layout, impl Fn(usize) -> String) {
        use super::super::super as sp;
        let fixture = || super::super::reshape::tests::fixture(8);
        let id = |n| sp::tests::member(n).records_guid;
        let mut l = fixture();
        l.members = (1..=6).map(sp::tests::member).collect();
        l.parity_sets.clear();
        for (home, disks) in [("x", [1, 2, 3]), ("y", [1, 4, 5])] {
            let mut set = fixture().parity_sets.remove(0);
            (set.home_id, set.fs_uuid) = (home.into(), home.into());
            for (m, n) in set.members.iter_mut().zip(disks) {
                m.member_guid = id(n);
            }
            l.parity_sets.push(set);
        }
        (l, id)
    }

    fn job(source: String, target: String, again: &[&str]) -> Job {
        Job {
            source,
            target,
            digest: String::new(),
            accept_damage: false,
            home: None,
            failed: None,
            again: again.iter().map(|h| h.to_string()).collect(),
        }
    }

    #[test]
    fn a_folder_that_loses_a_second_disk_during_its_repair_makes_way() {
        let (mut l, id) = two_homes();
        let job = job(id(1), id(6), &[]);
        l.retired = vec![l.members.remove(0)];
        let x = l.parity_sets[0].clone();
        assert_eq!(job.next(&l).unwrap().home_id, "x");
        assert!(!job.lets_go(&l, &x, || Ok(false)).unwrap());
        l.retired.push(l.members.remove(0));
        assert!(job.lets_go(&l, &x, || Ok(false)).unwrap());
        assert!(!job.lets_go(&l, &x, || Ok(true)).unwrap());
        assert_eq!(job.next(&l).unwrap().home_id, "y");
        // With a third disk gone, the new part alone is not enough.
        l.retired.push(l.members.remove(0));
        assert!(job.lets_go(&l, &x, || Ok(true)).unwrap());
    }

    #[test]
    fn a_lost_folder_alone_needs_no_repair() {
        let (mut l, id) = two_homes();
        l.retired = vec![l.members.remove(1), l.members.remove(1)];
        assert!(l.home_given_up("x") && l.home_degraded("x"));
        assert!(!l.needs_repair() && !l.lacks_disk());
        // A disk that is only missing can still come back with its part.
        l.local.missing.insert(id(1));
        assert!(l.needs_repair());
        l.local.missing.clear();
        l.local.filling.insert("x".into(), id(2));
        assert!(l.needs_repair());
        l.local.filling.clear();
        l.retired.push(l.members.remove(1));
        assert!(l.needs_repair() && l.lacks_disk());
    }

    #[test]
    fn a_lost_folder_is_left_alone_when_the_others_change() {
        use super::super::super::{backend::aims_at_lost, preview, ready};
        let (mut l, _) = two_homes();
        l.retired = vec![l.members.remove(1), l.members.remove(1)];
        let free = |m: &Member| (m.records_guid.clone(), (preview::MediaKind::Hdd, 1 << 40));
        let free = l.members.iter().map(free).collect();
        let host = super::super::super::ledger::AdmissionLedger::default().budget();
        // The smallest home comes first, and both are as large.
        let plan = preview::plan_autogrow_for_new_disk(&l, &free, &host, l.needs_repair(), false);
        assert!(
            matches!(&plan, preview::AutoGrowPlan::ExpandParity { home_id, .. } if home_id == "y"),
            "{plan:?}"
        );
        for (params, lost) in [
            (serde_json::json!({"homeId": "x"}), true),
            (serde_json::json!({"area": "x"}), true),
            (serde_json::json!({"homeId": "y"}), false),
            (serde_json::json!({"pool": "p"}), false),
        ] {
            assert_eq!(aims_at_lost(&l, &params), lost, "{params}");
        }
        l.parity_sets[0].ready = Some(ready::Ready::new(1 << 30));
        assert!(ready::require_done(&l).is_ok());
        l.parity_sets[1].ready = l.parity_sets[0].ready.clone();
        assert!(ready::require_done(&l).is_err());
    }

    #[test]
    fn an_old_part_stays_on_record_until_it_is_filled_again() {
        let (mut l, id) = two_homes();
        let job = job(id(1), id(1), &["x"]);
        l.local.filling.insert("x".into(), id(1));
        l.retired = vec![l.members.remove(1)];
        assert!(l.home_given_up("x"));
        assert_eq!(job.next(&l).unwrap().home_id, "x");
        assert!(!job.lets_go(&l, &l.parity_sets[0], || Ok(false)).unwrap());
    }

    #[test]
    fn a_clean_check_opens_the_set_without_a_wait() {
        use super::super::super::writers;
        let dir = tempfile::tempdir().unwrap();
        let j = Journal::fixture(dir.path());
        j.initialize().unwrap();
        let set = super::super::reshape::tests::fixture(8)
            .parity_sets
            .remove(0);
        let key = ("checked".to_owned(), set.fs_uuid.clone());
        writers::settled(key.clone(), true);
        assert!(!writers::due(&key));
        let _ = forget_damage(&j, "checked", &set);
        assert!(writers::due(&key));
    }

    #[test]
    fn a_scrub_with_one_bad_copy_is_not_damage() {
        let status = |bad: u32| {
            format!(
                "Status:           finished\nError summary:    csum=2\n  Corrected:      2\n  Uncorrectable:  {bad}\n  Unverified:     0\n"
            )
        };
        assert!(super::super::super::linux::every_block_has_a_copy(&status(
            0
        )));
        assert!(!super::super::super::linux::every_block_has_a_copy(
            &status(1)
        ));
    }
}
