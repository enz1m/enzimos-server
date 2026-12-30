//! Smart Pools on connected disks that this server does not know. Everything
//! read here is untrusted until the disks and their records agree, and nothing
//! is written.
use super::linux::{command, expected_member_lvs, pv};
use super::media::{Claim, Header, claim, commit};
use super::provision::vg;
use super::store::{IntentMount, Store};
use super::{
    Layout, Member, RecordDisk, Result, Revision, crypto, invalid, newer, require, unavailable,
};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::OpenOptions;
use std::os::unix::fs::OpenOptionsExt;

const RECORDS: &str = "9c3f4b8e-5a1d-4e7b-9b2a-7d3c1e5f6a10";
/// More disks than any pool of this server has, with room for old ones.
const MAX_DISKS: usize = 256;

pub(super) struct Slot {
    pub header: Header,
    pub layout: Option<Layout>,
}

/// A disk with records.
pub(super) struct Seen {
    pub records_guid: String,
    model: String,
    serial: String,
    size: u64,
    pub slots: Vec<Slot>,
    /// It is the disk its records name.
    pub genuine: bool,
    damaged: bool,
    newer: Option<Option<String>>,
}

impl Seen {
    fn newest(&self) -> Option<&Slot> {
        self.slots
            .iter()
            .filter(|s| s.header.decided)
            .max_by_key(|s| s.header.revision.generation)
    }

    fn holds(&self, r: &Revision) -> bool {
        self.slots
            .iter()
            .any(|s| s.header.revision == *r && s.layout.is_some())
    }

    fn shown(&self) -> Value {
        json!({"model": self.model, "serial": self.serial, "sizeBytes": self.size})
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Problem {
    /// Saved by a newer version of the server.
    Newer,
    /// Two disks carry the same identity.
    Copies,
    /// The disks went on separately.
    Conflict,
    /// A disk of the pool isn't connected.
    Missing,
    /// A disk of the pool has older records than the others.
    Behind,
    /// A disk of the pool can't be used as it is connected now.
    Unusable,
    /// The pool went on without a lost disk and still needs its repair.
    Degraded,
    /// The old server stopped while it changed the disks of the pool.
    Unfinished,
}

impl Problem {
    pub(super) fn code(self) -> &'static str {
        match self {
            Self::Newer => "newer",
            Self::Copies => "copies",
            Self::Conflict => "conflict",
            Self::Missing => "missing",
            Self::Behind => "behind",
            Self::Unusable => "unusable",
            Self::Degraded => "degraded",
            Self::Unfinished => "unfinished",
        }
    }

    fn refusal(self) -> crate::operation::Refusal {
        invalid(match self {
            Self::Newer => return newer(),
            Self::Copies => "Two connected disks carry the same identity. Unplug the copy",
            Self::Conflict => "The disks of this pool don't belong to the same state",
            Self::Missing => "A disk of this pool is missing",
            Self::Behind => "A disk of this pool was not up to date with the others",
            Self::Unusable => "A disk of this pool can't be used the way it is connected now",
            Self::Degraded => {
                "No folder can open with the disks that are left. Keep all disks safe."
            }
            Self::Unfinished => {
                "A change to this pool was interrupted. Finish it on the old server if you can. If that server no longer works and you were replacing a disk, turn this server off, disconnect the replacement disk and look again. Keep the disk safe."
            }
        })
    }
}

/// The state the connected disks agree on.
pub(super) struct Choice {
    pub revision: Revision,
    pub layout: Layout,
    pub members: Vec<(Member, &'static str)>,
    /// Disks the pool no longer uses.
    pub left: Vec<usize>,
    pub problem: Option<Problem>,
    pub changing: bool,
}

/// Takes the newest revision that was decided on any disk. A power cut during a
/// change can leave it prepared on the other disks, and can leave a later one
/// prepared that was never decided.
pub(super) fn choose(disks: &[Seen]) -> Option<Choice> {
    let best = disks
        .iter()
        .filter_map(Seen::newest)
        .max_by_key(|s| s.header.revision.generation)?;
    let revision = best.header.revision.clone();
    let layout = disks
        .iter()
        .flat_map(|d| &d.slots)
        .find(|s| s.header.revision == revision && s.layout.is_some())?
        .layout
        .clone()?;
    let mut problems = BTreeSet::new();
    let mut used = BTreeSet::new();
    let mut members = Vec::new();
    for m in &layout.members {
        let here = disks
            .iter()
            .enumerate()
            .filter(|(_, d)| d.records_guid == m.records_guid)
            .collect::<Vec<_>>();
        used.extend(here.iter().map(|(i, _)| *i));
        let state = match here.as_slice() {
            [] => {
                problems.insert(Problem::Missing);
                "missing"
            }
            [(_, d)] if !d.genuine => {
                problems.insert(Problem::Unusable);
                "unusable"
            }
            [(_, d)] if d.holds(&revision) && d.slots.iter().all(|s| s.header.disk == *m) => {
                "ready"
            }
            [_] => {
                problems.insert(Problem::Behind);
                "behind"
            }
            _ => {
                problems.insert(Problem::Copies);
                "copy"
            }
        };
        members.push((m.clone(), state));
    }
    let left = (0..disks.len())
        .filter(|i| !used.contains(i))
        .collect::<Vec<_>>();
    let newest_snapshot = snapshot(&layout);
    let mut identities = BTreeSet::new();
    for d in left.iter().map(|i| &disks[*i]) {
        if !identities.insert(&d.records_guid) {
            problems.insert(Problem::Copies);
        }
        let Some(old) = d.newest() else { continue };
        let r = &old.header.revision;
        // Retirement is permanent for a records GUID. A disk that retired a
        // current member cannot be an ancestor, even with fewer decisions.
        if !layout.retired.contains(&old.header.disk)
            || old.layout.as_ref().is_none_or(|prior| {
                layout.members.iter().any(|m| {
                    prior
                        .retired
                        .iter()
                        .any(|d| d.records_guid == m.records_guid)
                })
            })
            || r.generation >= revision.generation
            || r.installation != revision.installation
                && old.layout.as_ref().and_then(snapshot) > newest_snapshot
        {
            problems.insert(Problem::Conflict);
        }
    }
    let missing = problems.remove(&Problem::Missing);
    let incomplete = missing || layout.released().len() != layout.retired.len();
    // A surviving member may have only the current slot, or a preparation
    // may have overwritten the previous one. Reject a visible broken link.
    if incomplete {
        for d in disks.iter().filter(|d| d.holds(&revision)) {
            for slot in &d.slots {
                let r = &slot.header.revision;
                if r.pool != revision.pool
                    || r.generation == revision.generation
                        && (*r != revision || slot.layout.is_none())
                    || r.generation < revision.generation
                        && (r.generation + 1 != revision.generation
                            || revision.parent.as_ref() != Some(&r.digest))
                {
                    problems.insert(Problem::Conflict);
                }
            }
        }
    }
    let mut changing = false;
    let mut child = None;
    for s in disks.iter().flat_map(|d| &d.slots) {
        let r = &s.header.revision;
        let prepared = !s.header.decided
            && r.generation == revision.generation + 1
            && r.parent.as_ref() == Some(&revision.digest);
        if prepared {
            changing = true;
            if incomplete
                && (child.replace(r).is_some_and(|prior| prior != r)
                    // Prepare writes the body before its header. A retry can
                    // find the previous server's undecided child header over
                    // a torn body. Never take membership from that slot.
                    || match &s.layout {
                        Some(next) => next.members != layout.members || next.retired != layout.retired,
                        None => r.installation != revision.installation,
                    })
            {
                problems.insert(Problem::Conflict);
            }
        }
        if r.generation > revision.generation && !prepared
            || r.generation == revision.generation && s.header.decided && *r != revision
        {
            problems.insert(Problem::Conflict);
        }
    }
    let mut problem = problems.first().copied();
    if problem.is_none() && incomplete {
        let present = members
            .iter()
            .filter(|(_, state)| *state == "ready")
            .map(|(m, _)| m.clone())
            .collect::<Vec<_>>();
        if project(&layout, &present).is_err() {
            problem = Some(if missing {
                Problem::Missing
            } else {
                Problem::Degraded
            });
        }
    }
    Some(Choice {
        changing,
        problem,
        revision,
        layout,
        members,
        left,
    })
}

/// Keep the bindings of lost parts so a replacement can reconstruct them.
pub(super) fn project(original: &Layout, present: &[Member]) -> Result<Layout> {
    let mut next = original.clone();
    for f in &mut next.folders {
        f.grants.clear();
    }
    next.members.retain(|m| {
        if present.contains(m) {
            true
        } else {
            next.retired.push(m.clone());
            false
        }
    });
    require(
        !present.is_empty() && next.members == present,
        "invalid import members",
    )?;
    if next.members != original.members || next.released().len() != next.retired.len() {
        require(
            !folders(&next).0.is_empty(),
            "No folder can open without these disks",
        )?;
    }
    Ok(next)
}

fn folders(layout: &Layout) -> (Vec<&str>, Vec<&str>) {
    let (mut open, mut closed) = (vec![], vec![]);
    for f in layout.folders.iter().filter(|f| f.retained_until.is_none()) {
        if !layout.home_given_up(&f.area)
            && !layout.caches(&f.area).any(|c| {
                !c.exclusively_write_through() && c.cache_members.iter().any(|g| layout.lost(g))
            })
        {
            open.push(f.name.as_str())
        } else {
            closed.push(f.name.as_str())
        }
    }
    (open, closed)
}

pub(super) fn disconnected(m: &Member) -> bool {
    [&m.disk.by_id, &crypto::raw(m), &format!("/dev/disk/by-partuuid/{}",m.records_guid)]
        .iter().all(|p| matches!(std::fs::symlink_metadata(p), Err(e) if e.kind()==std::io::ErrorKind::NotFound))
}

impl Choice {
    fn lost(&self) -> impl Iterator<Item = &Member> {
        self.layout.retired.iter().filter(|m| {
            !self.members.iter().any(|(active, _)| active == *m)
                && super::topology::member_in_use(&self.layout, &m.records_guid)
        })
    }

    fn select(&mut self) -> Result<()> {
        if let Some(p) = self.problem {
            return Err(p.refusal());
        }
        let mut present = Vec::new();
        for (m, state) in &self.members {
            if *state == "missing" {
                require(
                    disconnected(m),
                    "A disk with unreadable records is connected",
                )?;
            } else {
                present.push(m.clone());
            }
        }
        if present.len() != self.members.len() {
            self.layout = project(&self.layout, &present)?;
        }
        Ok(())
    }

    pub(super) fn review(&self) -> Value {
        let missing: Vec<_> = self
            .members
            .iter()
            .filter(|(_, state)| *state == "missing")
            .map(|(m, _)| m)
            .chain(self.lost())
            .map(|m| &m.records_guid)
            .collect();
        if missing.is_empty() && !self.changing {
            return Value::Null;
        }
        let (open, closed) = folders(&self.layout);
        let older: Vec<_> = self
            .layout
            .folders
            .iter()
            .filter(|f| {
                open.contains(&f.name.as_str())
                    && self.layout.fast_mirrors.iter().any(|fm| {
                        fm.fs_uuid == f.area
                            && self.layout.home_stored_on(&f.area, |g| self.layout.lost(g))
                    })
            })
            .map(|f| &f.name)
            .collect();
        json!({"missing":missing,"open":open,"closed":closed,"older":older,"changing":self.changing})
    }
}

fn snapshot(l: &Layout) -> Option<i64> {
    l.folders
        .iter()
        .flat_map(|f| &f.snapshots)
        .map(|s| s.created)
        .max()
}

/// Reads the records of every connected disk that has some.
fn scan() -> Result<Vec<Seen>> {
    let listing: Value = serde_json::from_str(&command(
        "lsblk",
        &[
            "--json",
            "--bytes",
            "--list",
            "-o",
            "NAME,TYPE,PARTTYPE,PARTUUID,PKNAME,MODEL,SERIAL,SIZE",
        ],
    )?)
    .map_err(invalid)?;
    let rows = listing["blockdevices"]
        .as_array()
        .ok_or_else(|| unavailable("no block devices listed"))?;
    let text = |row: &Value, key: &str| row[key].as_str().unwrap_or_default().trim().to_owned();
    let mut seen = Vec::new();
    let mut parts = BTreeSet::new();
    for row in rows {
        let name = text(row, "name");
        if row["type"] != "part"
            || !text(row, "parttype").eq_ignore_ascii_case(RECORDS)
            || name.contains('/')
            || !parts.insert(name.clone())
        {
            continue;
        }
        require(seen.len() < MAX_DISKS, "too many disks with records")?;
        let disk = rows
            .iter()
            .find(|d| d["type"] == "disk" && d["name"] == row["pkname"])
            .unwrap_or(&Value::Null);
        let mut found = Seen {
            records_guid: text(row, "partuuid").to_ascii_lowercase(),
            model: text(disk, "model"),
            serial: text(disk, "serial"),
            size: disk["size"].as_u64().unwrap_or(0),
            slots: Vec::new(),
            damaged: false,
            genuine: false,
            newer: None,
        };
        if let Err(e) = read(&format!("/dev/{name}"), &mut found) {
            found.damaged = true;
            tracing::warn!(disk = found.serial, %e, "pool records unreadable");
        }
        seen.push(found);
    }
    Ok(seen)
}

fn read(path: &str, disk: &mut Seen) -> Result<()> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_CLOEXEC | libc::O_DIRECT)
        .open(path)
        .map_err(unavailable)?;
    let mut damaged = Ok(());
    for index in 0..2 {
        match claim(&file, index) {
            Ok(Claim::Nothing) => (),
            Ok(Claim::Newer(pool)) => disk.newer = Some(pool),
            Ok(Claim::Record { header, layout }) => {
                if header.disk.records_guid == disk.records_guid {
                    disk.slots.push(Slot {
                        header: *header,
                        layout: layout.map(|l| *l),
                    });
                }
            }
            Err(e) => damaged = Err(e),
        }
    }
    damaged
}

fn pool_of(d: &Seen) -> Option<&str> {
    d.slots.first().map(|s| s.header.revision.pool.as_str())
}

/// Whether this server has no decision of its own for the pool yet.
pub(super) fn unknown(s: &Store, pool: &str) -> Result<bool> {
    if !s.enrolled_pools()?.iter().any(|id| id == pool) {
        return Ok(true);
    }
    let h = s.history(pool)?;
    Ok(!h.destroyed && h.origin.is_some() && h.tip().is_none())
}

/// The disks named by a record are compared with the real ones here, before
/// anything else uses what the record says.
fn verify(s: &Store, pool: &str, disks: &mut [Seen]) -> Result<()> {
    let history = s
        .enrolled_pools()?
        .iter()
        .any(|id| id == pool)
        .then(|| s.history(pool))
        .transpose()?;
    for d in disks {
        if let Some(h) = &history {
            d.slots
                .retain(|slot| slot.header.decided || !h.aborted(&slot.header.revision));
        }
        let Some(member) = d.slots.first().map(|s| s.header.disk.clone()) else {
            continue;
        };
        if d.damaged {
            continue;
        }
        match RecordDisk::preview(member) {
            Ok(_) => d.genuine = true,
            Err(e) => tracing::warn!(disk = d.serial, %e, "pool disk not accepted"),
        }
    }
    Ok(())
}

/// What the volumes on the disks say beyond the records.
enum Volumes {
    AsRecorded,
    /// The old server stopped while it moved files or changed sizes.
    Changed,
    /// These members missed saves. A pool goes on without a lost disk, and the
    /// records don't tell when it is attached again.
    Behind(BTreeSet<String>),
}

fn volumes(pool: &str, layout: &Layout) -> Result<Volumes> {
    let mut commits = BTreeMap::<&str, Vec<(&str, (u64, u64))>>::new();
    let mut owner = None;
    let degraded = layout.retired.len() != layout.released().len();
    for m in &layout.members {
        let current = super::adoption::group_owner(pool, m)?;
        if degraded {
            require(
                owner.replace(current.clone()).is_none_or(|o| o == current),
                "The disks have different volume group owners",
            )?;
        }
        let dev = pv(m);
        let show = |program: &str, fields: &str, of: &str| {
            command(
                program,
                &[
                    "--devices",
                    &dev,
                    "--foreign",
                    "--readonly",
                    "--all",
                    "--noheadings",
                    "--units",
                    "b",
                    "--nosuffix",
                    "--separator",
                    "|",
                    "-o",
                    fields,
                    of,
                ],
            )
        };
        let out = show(
            "lvs",
            "lv_name,lv_size,vg_uuid,vg_extent_size,seg_start_pe,seg_pe_ranges,lv_tags,lv_uuid,segtype",
            &vg(pool, m),
        )?;
        let expected = expected_member_lvs(layout, &m.records_guid);
        let mut found = BTreeMap::new();
        for row in out.lines().filter(|l| !l.trim().is_empty()) {
            let f = row.split('|').map(str::trim).collect::<Vec<_>>();
            require(f.len() == 9 && f[2] == m.vg_uuid, "volume group changed")?;
            if !expected.contains(f[0]) {
                // In read-only mode lvs reports every open count as unknown.
                // Only accept an extra part with no live mapping at all.
                let uuid = format!(
                    "LVM-{}{}",
                    m.vg_uuid.replace('-', ""),
                    f[7].replace('-', "")
                );
                let maps = command("dmsetup", &["info", "-c", "--noheadings", "-o", "uuid"])?;
                let closed =
                    !f[7].is_empty() && !maps.lines().any(|line| line.trim().starts_with(&uuid));
                if layout.fast_mirrors.iter().any(|fm| {
                    super::linux::unused_mirror_part(&fm.home_id, f[0], f[6], closed, f[8], f[7])
                        == Some(super::linux::MirrorPart::Superseded)
                }) {
                    continue;
                }
                return Ok(Volumes::Changed);
            }
            let first = found
                .entry(f[0].to_owned())
                .or_insert((f[1].parse::<u64>().map_err(invalid)?, None));
            if f[4] == "0" {
                let extent = f[3].parse::<u64>().map_err(invalid)?;
                first.1 = f[5]
                    .rsplit_once(':')
                    .and_then(|(_, range)| range.split('-').next()?.parse::<u64>().ok())
                    .and_then(|pe| pe.checked_mul(extent));
            }
        }
        let names: BTreeSet<String> = found.keys().cloned().collect();
        if names != expected {
            return Ok(Volumes::Changed);
        }
        let start = show("pvs", "pe_start", &dev)?;
        let start = start.trim().parse::<u64>().map_err(invalid)?;
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_CLOEXEC | libc::O_DIRECT)
            .open(&dev)
            .map_err(unavailable)?;
        for a in &layout.areas {
            let Some(d) = a.devices.get(&m.records_guid) else {
                continue;
            };
            let (size, first) = found
                .get(&format!("a{}", a.fs_uuid))
                .ok_or_else(|| invalid("missing volume"))?;
            if *size != d.bytes {
                return Ok(Volumes::Changed);
            }
            let at = first
                .and_then(|n| n.checked_add(start))
                .ok_or_else(|| invalid("volume without a place"))?;
            commits
                .entry(&a.fs_uuid)
                .or_default()
                .push((&m.records_guid, commit(&file, at, &a.fs_uuid)?));
        }
    }
    let late: BTreeSet<String> = commits.values().flat_map(|c| missed(c)).collect();
    Ok(if late.is_empty() {
        Volumes::AsRecorded
    } else {
        Volumes::Behind(late)
    })
}

/// A power cut can leave the last commit marked on some of the copies only.
/// Parity sets and Fast mirrors compare their members when they are assembled.
/// Copies that were used apart can reach the same number with other contents.
fn missed(commits: &[(&str, (u64, u64))]) -> Vec<String> {
    let newest = commits.iter().map(|(_, c)| *c).max().unwrap_or_default();
    commits
        .iter()
        .filter(|(_, c)| newest.0 - c.0 > 1 || newest.0 == c.0 && newest.1 != c.1)
        .map(|(m, _)| (*m).to_owned())
        .collect()
}

fn unlocked(s: &Store, pool: &str, layout: &Layout) -> bool {
    crypto::ready(&s.journal, pool, &layout.members)
}

/// Recheck the surviving members before unlock or import.
pub(super) fn complete(s: &Store, pool: &str) -> Result<Choice> {
    require(unknown(s, pool)?, "pool already local")?;
    let mut disks = scan()?;
    if disks.iter().any(|d| {
        d.newer
            .as_ref()
            .is_some_and(|p| p.as_deref() == Some(pool) || pool_of(d) == Some(pool))
    }) {
        return Err(newer());
    }
    disks.retain(|d| pool_of(d) == Some(pool));
    verify(s, pool, &mut disks)?;
    let mut choice = choose(&disks).ok_or_else(|| invalid("This pool is not connected"))?;
    choice.select()?;
    Ok(choice)
}

/// Opens an encrypted pool that is about to be imported.
pub(super) fn unlock(s: &Store, pool: &str, secret: &str) -> Result<u64> {
    let choice = complete(s, pool)?;
    super::activation::check_inventory(&choice.layout.members)?;
    crypto::unlock_found(pool, &choice.layout.members, secret)
}

pub(super) fn settled(pool: &str, layout: &Layout) -> Result<()> {
    match volumes(pool, layout)? {
        Volumes::AsRecorded => Ok(()),
        Volumes::Changed => Err(Problem::Unfinished.refusal()),
        Volumes::Behind(_) => Err(Problem::Behind.refusal()),
    }
}

fn describe(s: &Store, pool: &str, disks: &[Seen]) -> Result<Option<Value>> {
    let newer = disks.iter().any(|d| d.newer.is_some());
    let Some(mut c) = choose(disks) else {
        return Ok(newer.then(|| {
            json!({"pool": pool, "problem": Problem::Newer.code(),
                "disks": disks.iter().map(Seen::shown).collect::<Vec<_>>()})
        }));
    };
    if c.problem.is_none() && c.select().is_err() {
        c.problem = Some(Problem::Unusable);
    }
    let encrypted = c.layout.members.iter().any(|m| m.luks.is_some());
    let open = !encrypted || unlocked(s, pool, &c.layout);
    let mut problem = c.problem;
    if newer {
        problem = Some(Problem::Newer);
    } else if problem.is_none() && open {
        problem = match volumes(pool, &c.layout) {
            Ok(Volumes::AsRecorded) => None,
            Ok(Volumes::Changed) => Some(Problem::Unfinished),
            Ok(Volumes::Behind(late)) => {
                for (m, state) in &mut c.members {
                    if late.contains(&m.records_guid) {
                        *state = "behind";
                    }
                }
                Some(Problem::Behind)
            }
            Err(e) => {
                tracing::warn!(pool, %e, "pool volumes unreadable");
                Some(Problem::Unusable)
            }
        };
    }
    let mut states = BTreeMap::<(u64, &str), Vec<&Seen>>::new();
    for d in disks {
        if let Some(slot) = d.newest() {
            let r = &slot.header.revision;
            states.entry((r.generation, &r.digest)).or_default().push(d);
        }
    }
    let states = states
        .into_values()
        .rev()
        .map(|group| {
            json!({
                "newest": group.iter().filter_map(|d| d.newest()?.layout.as_ref().and_then(snapshot)).max(),
                "disks": group.iter().map(|d| d.shown()).collect::<Vec<_>>(),
            })
        })
        .collect::<Vec<_>>();
    let absent = c.lost().filter(|m| {
        !c.left
            .iter()
            .any(|i| disks[*i].records_guid == m.records_guid)
    });
    let show = |m: &Member, state: &str| json!({"model": m.disk.model, "serial": m.disk.serial, "sizeBytes": m.disk.size_bytes, "state": state});
    let mut folders = c
        .layout
        .folders
        .iter()
        .filter(|f| f.retained_until.is_none())
        .map(|f| f.name.as_str())
        .collect::<Vec<_>>();
    folders.sort_unstable();
    // Display only. The reviewed import parameters remain unchanged.
    let mut needed = Vec::new();
    let mut beyond_repair = Vec::new();
    for f in c
        .layout
        .folders
        .iter()
        .filter(|f| f.retained_until.is_none())
    {
        if problem == Some(Problem::Missing) {
            for (m, state) in &c.members {
                if *state == "missing"
                    && c.layout.home_uses(&f.area, |g| g == m.records_guid)
                    && !needed.contains(&m.disk.serial)
                {
                    needed.push(m.disk.serial.clone());
                }
            }
        } else if problem.is_none() && c.layout.home_given_up(&f.area) {
            beyond_repair.push(&f.name);
        }
    }
    Ok(Some(json!({
        "needed": needed,
        "beyondRepair": beyond_repair,
        "pool": pool,
        "name": c.layout.name,
        "revision": c.revision,
        "recovery": c.review(),
        "encrypted": encrypted,
        "locked": !open,
        "problem": problem.map(Problem::code),
        "disks": c.members.iter().map(|(m, state)| show(m, state)).chain(absent.map(|m| show(m, "retired"))).collect::<Vec<_>>(),
        "left": c.left.iter().map(|i| disks[*i].shown()).collect::<Vec<_>>(),
        "states": if matches!(problem, Some(Problem::Conflict | Problem::Behind)) && states.len() > 1 { states } else { vec![] },
        "folders": folders,
        "identities": c.layout.folders.iter().filter(|f| f.retained_until.is_none()).map(super::backup::identity).collect::<Vec<_>>(),
        "fresh": unknown(s,pool)?,
    })))
}

pub(super) struct Found(pub IntentMount);

impl crate::query::Query for Found {
    fn name(&self) -> &'static str {
        "smart-pool-found"
    }

    fn run(&self, _: &Value) -> Result<Value> {
        let s = Store::review(self.0.clone())?;
        let mut pools = BTreeMap::<String, Vec<Seen>>::new();
        let mut unnamed = Vec::new();
        for d in scan()? {
            let newer = d.newer.clone().flatten();
            match pool_of(&d).map(str::to_owned).or(newer) {
                Some(pool) => pools.entry(pool).or_default().push(d),
                None if d.newer.is_some() => unnamed.push(d.shown()),
                None => (),
            }
        }
        let mut found = Vec::new();
        for (pool, mut disks) in pools {
            if !unknown(&s, &pool)? {
                continue;
            }
            verify(&s, &pool, &mut disks)?;
            found.extend(describe(&s, &pool, &disks)?);
        }
        if !unnamed.is_empty() {
            found.push(json!({"pool": null, "problem": Problem::Newer.code(), "disks": unnamed}));
        }
        Ok(json!({ "pools": found }))
    }
}

#[cfg(test)]
mod tests {
    use super::super::records::{digest, encode};
    use super::super::tests::member;
    use super::*;

    fn layout(members: &[usize], retired: &[usize]) -> Layout {
        Layout {
            local: Default::default(),
            writers_active: None,
            active_writer_homes: Default::default(),
            name: "pool".into(),
            members: members.iter().map(|i| member(*i)).collect(),
            retired: retired.iter().map(|i| member(*i)).collect(),
            areas: vec![],
            parity_sets: vec![],
            fast_mirrors: vec![],
            cache_attachments: vec![],
            folders: vec![],
        }
    }

    fn revision(l: &Layout, parent: Option<&Revision>) -> Revision {
        let generation = parent.map_or(1, |p| p.generation + 1);
        Revision {
            pool: "a".repeat(32),
            installation: "b".repeat(32),
            generation,
            writer_epoch: generation,
            grant_epoch: 0,
            txid: format!("{generation:032x}"),
            parent: parent.map(|p| p.digest.clone()),
            digest: digest(&encode(&(l, generation)).unwrap()),
            min_reader: 4,
            min_writer: 4,
        }
    }

    fn disk(i: usize, slots: &[(&Revision, &Layout, bool)]) -> Seen {
        let disk = member(i);
        Seen {
            records_guid: disk.records_guid.clone(),
            model: String::new(),
            serial: String::new(),
            size: 0,
            slots: slots
                .iter()
                .map(|(r, l, decided)| Slot {
                    header: Header {
                        revision: (*r).clone(),
                        disk: disk.clone(),
                        decided: *decided,
                        length: 1,
                    },
                    layout: Some((*l).clone()),
                })
                .collect(),
            damaged: false,
            genuine: true,
            newer: None,
        }
    }

    fn add_folder(l: &mut Layout) {
        use super::super::records::Folder;
        l.folders.push(Folder {
            previous_versions: None,
            snapshots: vec![],
            id: "c".repeat(32),
            name: "docs".into(),
            area: l.areas[0].fs_uuid.clone(),
            subvolume_id: 257,
            subvolume_uuid: "30000000-0000-0000-0000-000000000033".into(),
            grants: vec![],
            retained_until: None,
            retained_from: None,
        });
    }

    #[test]
    fn import_reviews_a_previously_lost_disk_and_a_missing_spare() {
        let (_, _, _, mut l, _, _) = super::super::tests::setup();
        let lost = l.members.pop().unwrap();
        l.retired.push(lost.clone());
        let choose_one = |l: &Layout| choose(&[disk(1, &[(&revision(l, None), l, true)])]).unwrap();
        assert_eq!(choose_one(&l).problem, Some(Problem::Degraded));
        add_folder(&mut l);
        let mut c = choose_one(&l);
        c.select().unwrap();
        assert_eq!(c.review()["missing"], json!([lost.records_guid]));
        assert_eq!(c.review()["open"], json!(["docs"]));

        let original = layout(&[1, 2], &[]);
        let base = revision(&original, None);
        let head = revision(&l, Some(&base));
        let current = || disk(1, &[(&head, &l, true)]);
        let old = || disk(2, &[(&base, &original, true)]);
        let left = choose(&[current(), old()]).unwrap();
        assert_eq!((left.problem, left.left), (None, vec![1]));
        let mut copies = choose(&[current(), old(), old()]).unwrap();
        assert_eq!(copies.problem, Some(Problem::Copies));
        assert!(copies.select().is_err());

        let apart = layout(&[2], &[1]);
        let mut other = revision(&apart, None);
        other.installation = "d".repeat(32);
        let split = choose(&[current(), disk(2, &[(&other, &apart, true)])]).unwrap();
        assert_eq!(split.problem, Some(Problem::Conflict));

        let spare = member(3);
        l.members.push(spare.clone());
        let mut c = choose_one(&l);
        c.select().unwrap();
        assert_eq!(
            c.review()["missing"],
            json!([spare.records_guid, lost.records_guid])
        );
        assert_eq!(c.layout.released(), [spare.records_guid]);
    }

    #[test]
    fn retry_after_overwriting_part_of_the_alternate_body() {
        use super::super::{store::Decision, tests::setup};
        use enzimos_server_protocol::SmartOperation::SmartPoolImport;
        use std::os::unix::fs::FileExt;
        let (_dir, _store, _, mut l, devices, files) = setup();
        add_folder(&mut l);
        let body = encode(&l).unwrap();
        let mut first = revision(&l, None);
        first.digest = digest(&body);
        let mut head = revision(&l, Some(&first));
        head.digest = digest(&body);
        let mut child = revision(&l, Some(&head));
        child.digest = digest(&body);
        let d = &devices[0];
        d.prepare(1, &head, &body).unwrap();
        d.finish(1, &head).unwrap();
        for r in [&first, &child] {
            d.prepare(0, r, &body).unwrap();
            if r == &first {
                d.finish(0, r).unwrap();
            }
            files[0].write_all_at(&[0; 512], (1 << 20) + 4096).unwrap();
            let mut seen = disk(1, &[]);
            for index in 0..2 {
                let Claim::Record { header, layout } = claim(&files[0], index).unwrap() else {
                    panic!("missing header")
                };
                seen.slots.push(Slot {
                    header: *header,
                    layout: layout.map(|l| *l),
                });
            }
            assert!(seen.slots[0].layout.is_none());
            let mut choice = choose(std::slice::from_ref(&seen)).unwrap();
            choice.select().unwrap();
            assert_eq!(choice.revision, head);
            assert_eq!(choice.changing, r == &child);
            let dir = tempfile::tempdir().unwrap();
            let mut local = Store::fixture(dir.path(), true).unwrap();
            local
                .enroll_import(
                    &Decision {
                        revision: head.clone(),
                        required: l.members.clone(),
                        retired: vec![],
                        released: vec![],
                    },
                    &l.name,
                )
                .unwrap();
            let imported = local
                .commit(
                    &head.pool,
                    None,
                    SmartPoolImport,
                    &digest(b"retry"),
                    &choice.layout,
                    &devices[..1],
                )
                .unwrap();
            assert_eq!(imported.parent.as_ref(), Some(&head.digest));
            seen.slots[0].header.decided = true;
            seen.slots[0].header.revision = child.clone();
            assert!(choose(&[seen]).is_none());
        }
    }

    #[test]
    fn only_a_state_that_every_disk_holds_is_taken() {
        let (old, now) = (layout(&[1, 2, 3], &[]), layout(&[1, 2], &[3]));
        let r1 = revision(&old, None);
        let r2 = revision(&now, Some(&r1));
        let r3 = revision(&now, Some(&r2));
        let removed = || disk(3, &[(&r1, &old, true)]);

        // The power went while revision 2 was being marked as decided.
        let cut = [
            disk(1, &[(&r1, &old, true), (&r2, &now, true)]),
            disk(2, &[(&r1, &old, true), (&r2, &now, false)]),
            removed(),
        ];
        let c = choose(&cut).unwrap();
        assert_eq!((c.revision, c.problem), (r2.clone(), None));
        assert_eq!(c.left, [2]);

        // Revision 3 was never decided.
        let undecided = [
            disk(1, &[(&r3, &now, false), (&r2, &now, true)]),
            disk(2, &[(&r1, &old, true), (&r2, &now, true)]),
        ];
        let c = choose(&undecided).unwrap();
        assert_eq!((c.revision, c.problem), (r2.clone(), None));

        let problem = |disks: &[Seen]| choose(disks).unwrap().problem;
        let current = |i| disk(i, &[(&r3, &now, true), (&r2, &now, true)]);
        assert_eq!(problem(&[current(1)]), Some(Problem::Missing));
        assert_eq!(
            problem(&[current(1), current(2), current(2)]),
            Some(Problem::Copies)
        );
        let behind = disk(2, &[(&r1, &old, true), (&r2, &now, true)]);
        assert_eq!(problem(&[current(1), behind]), Some(Problem::Behind));

        // Both hold the same records, but one missed saves.
        assert!(missed(&[("a", (7, 40)), ("b", (6, 30))]).is_empty());
        assert_eq!(missed(&[("a", (7, 40)), ("b", (5, 20))]), ["b"]);
        assert_eq!(missed(&[("a", (7, 40)), ("b", (7, 30))]), ["b"]);

        // The removed disk went on by itself in another server.
        let alone = layout(&[3], &[1, 2]);
        let mut other = revision(&alone, Some(&r2));
        other.installation = "c".repeat(32);
        let apart = disk(3, &[(&other, &alone, true)]);
        assert_eq!(
            problem(&[current(1), current(2), apart]),
            Some(Problem::Conflict)
        );
    }
}
