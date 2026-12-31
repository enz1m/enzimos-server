//! Takes a disk back that the pool went on without. It is erased, added again
//! and filled from the other disks, one change after the other. The pool keeps
//! a record of it until nothing is left to do, so the filling goes on after a
//! restart. The disk is only ever erased right after the owner asked for it.
use super::backend::{self, Operation};
use super::journal::Journal;
use super::parity::rebuild;
use super::{
    IntentMount, Layout, Member, RecordDisk, Result, Store, invalid, require, unavailable,
};
use crate::storage::pools::PlannedDisk;
use crate::storage::state::StateFiles;
use enzimos_server_protocol::{DiskHealth, SmartOperation, StorageDisk};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::Mutex;
use std::time::Duration;

pub(super) const KIND: &str = "smart-pool-disk-reuse";
const UNSURE: &str = "The server can't use this disk again by itself. Nothing was erased. Follow the steps on the page of the pool instead.";
/// How often a change that fails is tried before the owner has to go on.
const TRIES: u32 = 4;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Again {
    disk: String,
    serial: String,
}

impl Again {
    fn is(&self, disk: &PlannedDisk) -> bool {
        self.disk == disk.id && self.serial == disk.serial && !self.serial.is_empty()
    }
}

fn path(pool: &str) -> String {
    format!("pools/{pool}/disk-again")
}

fn on_record(j: &Journal, pool: &str) -> Result<Option<Again>> {
    let path = path(pool);
    if j.exists(&path)? {
        j.single(&path)
    } else {
        Ok(None)
    }
}

/// Whether the server goes on with a disk of this pool by itself.
pub(super) fn waits(j: &Journal, pool: &str) -> bool {
    matches!(on_record(j, pool), Ok(Some(_)))
}

/// Nothing on record speaks against these disks, and nothing says that they may
/// have files that the pool lacks.
fn clear(s: &Store, pool: &str, l: &Layout, lost: &[&Member]) -> Result<()> {
    let j = &s.journal;
    let mut told = super::absence::stopped(j, pool)?;
    told.extend(s.unreliable(pool)?);
    told.extend(super::failing::left(j, pool)?);
    told.extend(
        rebuild::worth_keeping(j, pool, l)?
            .into_iter()
            .map(|m| m.records_guid.clone()),
    );
    require(
        !lost.iter().any(|m| told.contains(&m.records_guid))
            && !super::pool_check::doubts(j, pool, lost)?
            && l.local.missing.is_empty()
            && l.local.damaged.is_empty()
            && l.local.outdated.is_empty()
            && !super::damage::waits_for_owner(j, pool, l)?,
        UNSURE,
    )
}

/// The room that everything from this lost disk needs on it again.
fn parts(s: &Store, pool: &str, l: &Layout, lost: &Member) -> Result<Vec<u64>> {
    let id = &lost.records_guid;
    let mut parts = Vec::new();
    if l.areas
        .iter()
        .any(|a| a.legs.contains(id) && !l.home_given_up(&a.fs_uuid))
        || !rebuild::affected(l, id).is_empty()
    {
        parts = super::topology::replacement_legs(pool, l, id)?;
    }
    let journal_mib = s.admission_ledger()?.default_journal_mib;
    for (f, side) in halves(l, |m| m == lost) {
        super::ssd_tier::verify_degraded_fast_mirror_for_replace(pool, f, side, false)?;
        parts.push(super::ssd_tier::replacement_side_bytes(
            pool,
            f,
            side,
            journal_mib,
            &l.members,
        )?);
    }
    require(!parts.is_empty(), UNSURE)?;
    Ok(parts)
}

/// The Fast mirror halves that were on one of these lost disks alone.
fn halves(
    l: &Layout,
    lost: impl Fn(&Member) -> bool,
) -> impl Iterator<Item = (&super::ssd_tier::FastMirrorRecord, &'static str)> {
    let open = |f: &&super::ssd_tier::FastMirrorRecord| !l.home_given_up(&f.fs_uuid);
    (l.fast_mirrors.iter().filter(open))
        .flat_map(|f| [(f, "ssd"), (f, "hdd")])
        .filter(move |(f, side)| {
            let disks = f.side(side);
            let old = |id: &String| l.retired.iter().any(|m| m.records_guid == *id && lost(m));
            disks.len() == 1 && disks.iter().all(old)
        })
}

/// The disk that the page offers to use again, if it can be erased and take its
/// old place without any doubt. `choice` is what the pool needs next, and
/// `returned` the disk that can be erased.
pub(super) fn offer(
    s: &Store,
    state: &StateFiles,
    pool: &str,
    l: &Layout,
    choice: &Value,
    returned: Option<&str>,
) -> Result<StorageDisk> {
    let id = returned.ok_or_else(|| invalid(UNSURE))?;
    // Without an action only a Fast mirror waits for a disk.
    require(
        choice["action"].is_null() || choice["action"] == "add" && choice["returned"] == id,
        UNSURE,
    )?;
    let durable = state.durable_checked()?;
    let disks = crate::storage::inventory::gather_with(&durable, Some(s))?;
    let healthy = |m: &Member| {
        (disks.iter().find(|d| d.disk.id == m.disk.id))
            .is_some_and(|d| !d.silent && d.disk.health != DiskHealth::Failing)
    };
    require(l.members.iter().all(healthy), UNSURE)?;
    let sound = |d: &&StorageDisk| {
        d.disk.id == id
            && !d.silent
            && !matches!(d.disk.health, DiskHealth::Failing | DiskHealth::Attention)
    };
    let disk = disks.iter().find(sound).ok_or_else(|| invalid(UNSURE))?;
    let lost: Vec<&Member> = (l.retired.iter())
        .filter(|m| m.disk.id == id && m.disk.serial == disk.disk.serial)
        .filter(|m| super::topology::member_in_use(l, &m.records_guid))
        .collect();
    clear(s, pool, l, &lost)?;
    let mut need = Vec::new();
    for m in &lost {
        let id = &m.records_guid;
        require(
            rebuild::refusal(l, id).is_none()
                && !super::topology::single_survivor(l, id)
                && !l
                    .cache_attachments
                    .iter()
                    .any(|c| c.cache_members.contains(id)),
            UNSURE,
        )?;
        need.extend(parts(s, pool, l, m)?);
    }
    let room = lost.first().map(|m| super::provision::blank_space(m));
    super::topology::fits(&room.ok_or_else(|| invalid(UNSURE))?, need.into_iter())?;
    stale(s, pool, l, id, &disk.by_id)?;
    Ok(disk.clone())
}

/// The disk may have been opened on another server since the pool went on.
pub(super) fn stale(s: &Store, pool: &str, l: &Layout, id: &str, path: &str) -> Result<()> {
    let now = super::returned::listed(path).ok_or_else(|| invalid(UNSURE))?;
    let m = l
        .retired
        .iter()
        .find(|m| m.disk.id == id && super::returned::holds_member(pool, &now, m))
        .ok_or_else(|| invalid(UNSURE))?;
    let part = format!("/dev/disk/by-partuuid/{}", m.records_guid);
    crate::storage::erase::verify_partition(&part, path, 1)?;
    crate::storage::erase::verify_partition(&super::crypto::raw(m), path, 2)?;
    let records = RecordDisk::in_time(
        m.clone(),
        Some(s.journal.patience()),
        false,
        !s.journal.looks(),
    )?;
    require(
        super::assembly::inspect(&s.history(pool)?, &records)?.state == super::MemberState::Stale,
        UNSURE,
    )
}

fn add(pool: &str, disk: &str, serial: &str) -> Value {
    json!({"pool":pool,"disk":disk,"confirm":serial,"autoGrow":false,"keepAsSpare":true,"reuse":true})
}

pub(super) fn review(s: &Store, state: &StateFiles, pool: &str, params: &Value) -> Result<Value> {
    require(
        !super::pool_busy(pool)
            && !s.has_other_job(pool)?
            && !s.fast_mirror_fills(pool)?
            && !waits(&s.journal, pool),
        super::BUSY,
    )?;
    let l = s.verified_layout(pool)?;
    let choice = backend::repair_choice(s, state, pool, &l)?;
    let returned = backend::returned_disk(s, state, pool, &l)?;
    let disk = offer(s, state, pool, &l, &choice, returned.as_deref())?.disk;
    require(params["disk"] == disk.id, super::PLAN_CHANGED)?;
    // Copies in a folder that an app or VM has open can't be made again.
    for a in l.areas.iter().filter(|a| !l.home_given_up(&a.fs_uuid)) {
        let lost = |m: &Member| m.disk.id == disk.id && a.legs.contains(&m.records_guid);
        require(
            !l.retired.iter().any(lost)
                || !super::writers::cohort::Cohort::lookup_home(pool, &a.fs_uuid)
                    .is_some_and(|c| c.hosts_workloads()),
            backend::WRITERS_ACTIVE_REFUSAL,
        )?;
    }
    let request = add(pool, &disk.id, &disk.serial);
    let reservation =
        super::provision::reserve(s, state, pool, &l, &request, "smart-pool-disk-add")?;
    require(reservation["mayHoldCopies"] == false, UNSURE)?;
    Ok(json!({"params":params,"revision":s.history(pool)?.tip(),"reservation":reservation}))
}

/// Erases the disk as it was reviewed and adds it. What follows takes hours and
/// goes on by itself.
pub(super) fn begin(
    s: Store,
    mount: &IntentMount,
    state: &StateFiles,
    pool: &str,
    plan: &Value,
) -> Result<Value> {
    let disk: PlannedDisk =
        serde_json::from_value(plan["reservation"]["disk"].clone()).map_err(invalid)?;
    let again = Again {
        disk: disk.id,
        serial: disk.serial,
    };
    let change = Operation::new("smart-pool-disk-add", mount, state);
    let reviewed = change.review(&s, &add(pool, &again.disk, &again.serial))?;
    require(
        reviewed["reservation"] == plan["reservation"],
        super::PLAN_CHANGED,
    )?;
    s.journal.replace(&path(pool), &Some(&again))?;
    drop(s);
    if let Some(all) = waiting().as_mut() {
        all.insert(pool.to_owned(), 0);
    }
    let added = change.perform_reviewed(&reviewed);
    if added.is_err() && !super::writers::cohort::stopping() {
        give_up(mount, pool);
    }
    added?;
    start(mount, pool);
    Ok(json!({"pool":pool}))
}

/// The pools with a disk to go on with, and how often that failed. None until
/// the records were read after a start.
static WAITING: Mutex<Option<BTreeMap<String, u32>>> = Mutex::new(None);
fn waiting() -> std::sync::MutexGuard<'static, Option<BTreeMap<String, u32>>> {
    WAITING.lock().unwrap_or_else(|e| e.into_inner())
}

static WORKING: Mutex<Vec<String>> = Mutex::new(Vec::new());

struct Working(String);
impl Drop for Working {
    fn drop(&mut self) {
        let mut all = WORKING.lock().unwrap_or_else(|e| e.into_inner());
        all.retain(|pool| *pool != self.0);
    }
}

fn recorded(s: &Store) -> Result<BTreeMap<String, u32>> {
    let mut all = BTreeMap::new();
    for pool in s.enrolled_pools()? {
        if on_record(&s.journal, &pool)?.is_some() {
            all.insert(pool, 0);
        }
    }
    Ok(all)
}

/// Goes on with the disks that are on record. Called again and again.
pub(super) fn resume(mount: &IntentMount) {
    let mut all = waiting();
    if all.is_none() {
        *all = Store::open_wait(mount.clone(), Duration::from_secs(5))
            .and_then(|s| recorded(&s))
            .ok();
    }
    let pools: Vec<String> = all.iter().flat_map(BTreeMap::keys).cloned().collect();
    drop(all);
    for pool in pools {
        start(mount, &pool);
    }
}

fn start(mount: &IntentMount, pool: &str) {
    let Ok(runtime) = tokio::runtime::Handle::try_current() else {
        return;
    };
    {
        let mut all = WORKING.lock().unwrap_or_else(|e| e.into_inner());
        if all.iter().any(|working| working == pool) {
            return;
        }
        all.push(pool.to_owned());
    }
    let working = Working(pool.to_owned());
    let mount = mount.clone();
    let started = std::thread::Builder::new()
        .name("disk-again".into())
        .spawn(move || {
            let _runtime = runtime.enter();
            let pool = &working.0;
            while go_on(&mount, pool) {}
            super::readiness::refresh_soon(&mount);
        });
    if let Err(e) = started {
        tracing::warn!(pool, %e, "could not go on with the returned disk");
    }
}

/// Does the next change. `false` if there is none, or none for now.
fn go_on(mount: &IntentMount, pool: &str) -> bool {
    let state = StateFiles::system();
    match step(mount, &state, pool) {
        Ok(Some(true)) => true,
        Ok(Some(false)) => false,
        Ok(None) => {
            give_up(mount, pool);
            false
        }
        Err(e) if super::writers::cohort::stopping() || e.1 == super::BUSY => false,
        Err(e) => {
            tracing::warn!(pool, %e, "the returned disk is not in use again yet");
            let tried = waiting().as_mut().map_or(0, |all| {
                let tried = all.entry(pool.to_owned()).or_default();
                *tried += 1;
                *tried
            });
            if tried >= TRIES {
                give_up(mount, pool);
            }
            false
        }
    }
}

/// What is left to do then is up to the owner.
fn give_up(mount: &IntentMount, pool: &str) {
    let forgotten = Store::open_wait(mount.clone(), Duration::from_secs(20))
        .and_then(|s| s.journal.replace(&path(pool), &None::<Again>));
    if let Err(e) = forgotten {
        tracing::warn!(pool, %e, "the returned disk stays on record");
        return;
    }
    if let Some(all) = waiting().as_mut() {
        all.remove(pool);
    }
}

/// `None` once nothing is left to do for this disk.
fn step(mount: &IntentMount, state: &StateFiles, pool: &str) -> Result<Option<bool>> {
    if !crate::update::automation_ready() || super::pool_busy(pool) {
        return Ok(Some(false));
    }
    let queue = tokio::runtime::Handle::current();
    let turn = async {
        tokio::time::timeout(Duration::from_secs(10), crate::apps::backup::CHANGE.lock()).await
    };
    let Ok(turn) = queue.block_on(turn) else {
        return Ok(Some(false));
    };
    let mut s = Store::open_wait(mount.clone(), Duration::from_secs(10))?;
    s.check_pool_admitted(pool)?;
    let Some(again) = on_record(&s.journal, pool)? else {
        return Ok(None);
    };
    if s.history(pool)?.destroyed {
        return Ok(None);
    }
    let (kind, params) = match next(&mut s, state, pool, &again)? {
        Next::Wait => return Ok(Some(false)),
        Next::Done => return Ok(None),
        Next::Run(kind, params) => (kind, params),
    };
    drop(s);
    // A replacement waits for its own turn, because it can take hours.
    let turn = (kind != "smart-pool-disk-replace").then_some(turn);
    Operation::new(kind, mount, state).run_in_turn(&params, turn)?;
    Ok(Some(true))
}

enum Next {
    Wait,
    Done,
    Run(&'static str, Value),
}

fn next(s: &mut Store, state: &StateFiles, pool: &str, again: &Again) -> Result<Next> {
    if let Some(job) = s.pending_job(pool)? {
        let new = |step: &super::jobs::Step| matches!(step, super::jobs::Step::NewDisk { member } if again.is(&member.disk));
        if job.operation != SmartOperation::SmartPoolDiskAdd || !job.steps.iter().any(new) {
            return Ok(Next::Wait);
        }
        match s.stopped_action(&job)? {
            "cancel" => s.rollback_enrollment(pool)?,
            "resume" => s.resume_linux(pool)?,
            _ => return Ok(Next::Wait),
        }
        s.activate_at_start(pool)?;
    }
    if s.has_other_job(pool)? || s.fast_mirror_fills(pool)? {
        return Ok(Next::Wait);
    }
    let l = s.verified_layout(pool)?;
    if !l.local.missing.is_empty() {
        return Ok(Next::Wait);
    }
    let choice = backend::repair_choice(s, state, pool, &l)?;
    if choice["action"] == "repairing" {
        return Ok(Next::Wait);
    }
    let Some(new) = l.members.iter().find(|m| again.is(&m.disk)) else {
        // Adding it did not finish. The owner has to ask again.
        return Ok(Next::Done);
    };
    let new = &new.records_guid;
    if matches!(choice["action"].as_str(), Some("replace" | "rejoin"))
        && (choice["targets"].as_array()).is_some_and(|all| all.contains(&json!(new)))
    {
        // Only the owner may risk the last copy.
        if choice["single"] != false {
            return Ok(Next::Done);
        }
        let lost = l
            .retired
            .iter()
            .find(|m| choice["member"] == m.records_guid);
        let lost = lost.ok_or_else(|| unavailable("the lost disk is not on record"))?;
        let request = json!({"pool":pool,"member":lost.records_guid,"target":new,
            "confirm":lost.disk.serial});
        return Ok(Next::Run("smart-pool-disk-replace", request));
    }
    Ok(match halves(&l, |m| again.is(&m.disk)).next() {
        Some((f, side)) => Next::Run(
            "smart-fast-mirror-replace",
            json!({"pool":pool,"homeId":f.home_id,"side":side,"replacementMembers":[new]}),
        ),
        None => Next::Done,
    })
}

#[test]
fn a_disk_with_anything_on_record_against_it_is_never_erased_by_itself() {
    let (_dir, s, pool, mut l, _d, _f) = super::tests::setup();
    let old = l.members.remove(0);
    let id = old.records_guid.clone();
    l.retired = vec![old.clone()];
    let is_clear = |l: &Layout| clear(&s, &pool, l, &[&old]).is_ok();
    assert!(is_clear(&l));

    let none: [&str; 0] = [];
    let errors = |key: &str| json!({"problems": {}, "repaired": {(key): 1}});
    for (name, against, other) in [
        ("stopped-disks", json!([id]), json!(none)),
        ("unreliable-disks", json!([id]), json!(["other"])),
        ("failed-disks", json!({(&id): none}), json!({"other": none})),
        ("check-findings", errors(&id), errors("other")),
    ] {
        let path = format!("pools/{pool}/{name}");
        s.journal.replace(&path, &against).unwrap();
        assert!(!is_clear(&l), "{name}");
        s.journal.replace(&path, &other).unwrap();
        assert!(is_clear(&l), "{name}");
    }
    let damaged = json!({"problems": {"area": "checksum errors"}, "repaired": {}});
    let path = format!("pools/{pool}/check-findings");
    s.journal.replace(&path, &damaged).unwrap();
    assert!(!is_clear(&l));
    s.journal.replace(&path, &errors("other")).unwrap();
    l.local.outdated = [l.areas[0].fs_uuid.clone()].into();
    assert!(!is_clear(&l));
}

#[test]
fn an_unreadable_request_is_not_an_empty_list() {
    let (_dir, mut s, pool, l, disks, _files) = super::tests::setup();
    super::tests::create(&mut s, &pool, &l, &disks).unwrap();
    let path = path(&pool);
    s.journal.replace(&path, &true).unwrap();
    assert!(recorded(&s).is_err());
    let disk = Again {
        disk: "disk".into(),
        serial: "serial".into(),
    };
    s.journal.replace(&path, &Some(disk)).unwrap();
    assert_eq!(recorded(&s).unwrap().get(&pool), Some(&0));
}
