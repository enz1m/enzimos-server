//! Makes a new Protected home. Its volumes are erased and read back first.
//! That can take days, so everything else stays usable and an interrupted run
//! goes on where it was.
use super::backend::PendingJobCacheGuard;
use super::expand::{self, Running, State};
use super::parity::{self, NewFolder, ParityCreateJob, ParityCreatePhase};
use super::records::{Folder, Layout, ParityMember, ParitySet, Revision};
use super::store::Away;
use super::writers::cohort::{ended_by_stop, stopping};
use super::{IntentMount, Result, Store, activation, invalid, policy, require};
use crate::operation::Refusal;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

fn record(pool: &str) -> String {
    format!("pools/{pool}/parity-create-job")
}

fn reservation(job: &ParityCreateJob) -> String {
    format!("{}:{}:steady", job.pool, job.home_id)
}

pub(super) fn pending(s: &Store, pool: &str) -> Result<Option<ParityCreateJob>> {
    let path = record(pool);
    if s.journal.exists(&path)? {
        s.journal.single(&path)
    } else {
        Ok(None)
    }
}

/// Every disk is erased and read back, and then the new array is checked.
pub(super) fn percent(job: &ParityCreateJob) -> u64 {
    if job.phase == ParityCreatePhase::Committing {
        let checked = parity::checked(&job.pool, &job.home_id).unwrap_or(0);
        return 66 + checked * 33 / 100;
    }
    let done: u64 = job.progress.values().map(|p| p.wiped + p.next_offset).sum();
    let bytes = super::ready::front(job.member_bytes).unwrap_or(job.member_bytes);
    let all = (bytes * job.members.len() as u64 * 3).max(1);
    (done.saturating_mul(100) / all).min(66)
}

pub(super) fn can_stop(job: &ParityCreateJob) -> bool {
    expand::creating(&job.pool) && job.phase == ParityCreatePhase::Provisioning
}

pub(super) struct New {
    pub(super) members: Vec<String>,
    pub(super) member_bytes: u64,
    pub(super) journal_mib: u32,
    /// The name of its first folder.
    pub(super) folder: Option<String>,
}

pub(super) struct Made {
    pub(super) set: ParitySet,
    pub(super) folder: Option<Folder>,
    pub(super) revision: Revision,
}

/// The caller holds the pool's lease and has checked the plan.
pub(super) fn start(
    s: &mut Store,
    mount: &IntentMount,
    pool: &str,
    new: New,
    digest: &str,
    guard: &mut PendingJobCacheGuard,
) -> Result<Made> {
    let folder = match new.folder {
        Some(name) => Some(NewFolder {
            id: super::nonce()?,
            name,
        }),
        None => None,
    };
    let mut job = ParityCreateJob {
        pool: pool.to_owned(),
        home_id: super::nonce()?,
        members: new.members,
        member_bytes: new.member_bytes,
        journal_mib: new.journal_mib,
        phase: ParityCreatePhase::Provisioning,
        progress: Default::default(),
        proved_members: Vec::new(),
        md_uuid: None,
        fs_uuid: None,
        folder,
    };
    let entry = super::ledger::MappingEntry {
        pool: pool.to_owned(),
        home_id: job.home_id.clone(),
        role: super::ledger::MappingRole::Initialising,
        journal_mib: job.journal_mib,
        count: job.members.len(),
    };
    let mut ledger = s.admission_ledger()?;
    // Disks that are open for a rescue need their part of the memory too.
    let mut all = ledger.clone();
    for (key, rescue) in super::ledger::reconcile_host_rescue_ledger()? {
        all.mappings.entry(key).or_insert(rescue);
    }
    all.admit_slices(reservation(&job), entry.clone())?;
    ledger.admit_slices(reservation(&job), entry)?;
    s.save_admission_ledger(&ledger)?;
    s.journal.replace(&record(pool), &Some(&job))?;
    guard.arm(pool);
    let made = run(s, mount, &mut job, digest);
    guard.refresh_with(s);
    made
}

/// Goes on with every home whose creation was interrupted. Returns whether one
/// is left.
pub(super) fn resume(mount: &IntentMount) -> bool {
    let Ok(s) = Store::open_wait(mount.clone(), Duration::from_secs(5)) else {
        return true;
    };
    let Ok(pools) = s.enrolled_pools() else {
        return true;
    };
    let mut left = false;
    for pool in pools {
        left |= expand::resume(&s, mount, &pool);
        if matches!(pending(&s, &pool), Ok(None)) {
            continue;
        }
        left = true;
        if super::pool_busy(&pool) || stopping() {
            continue;
        }
        let mount = mount.clone();
        // It can take days, and other pools have to go on too.
        std::thread::spawn(move || {
            if let Err(e) = resume_one(&mount, &pool) {
                tracing::warn!(pool, %e, "a new Protected home isn't finished");
            }
        });
    }
    left
}

fn resume_one(mount: &IntentMount, pool: &str) -> Result<()> {
    let _lease = super::acquire_pool_lease(pool, "smart-parity-folder-create")?;
    let mut s = Store::open_wait(mount.clone(), super::pool_check::STORE_WAIT)?;
    let Some(mut job) = pending(&s, pool)? else {
        return Ok(());
    };
    s.check_pool_admitted(pool)?;
    let layout = *s.verified_layout(pool)?;
    if layout.parity_sets.iter().any(|p| p.home_id == job.home_id) {
        // Opening the pool puts the record away.
        return s.activate(pool, false).map(drop);
    }
    if job.phase == ParityCreatePhase::Removing {
        discard(&mut s, &mut job)?;
    } else {
        // A disk can come late after a start. One that stays away has to be
        // replaced, and nobody can do that while this waits for it.
        static STARTED: std::sync::LazyLock<Instant> = std::sync::LazyLock::new(Instant::now);
        if let Err(e) = expand::go_on(pool, &layout, 0)
            && STARTED.elapsed() < Duration::from_secs(600)
        {
            return Err(e);
        }
        let digest = super::records::digest(format!("resume-create:{}", job.home_id).as_bytes());
        run(&mut s, mount, &mut job, &digest)?;
        super::readiness::refresh_soon(mount);
    }
    super::store::set_cached_pool_pending_job(pool, s.has_active_job(pool)?);
    Ok(())
}

/// Removes everything that was prepared. The record stays until that has worked.
fn discard(s: &mut Store, job: &mut ParityCreateJob) -> Result<()> {
    let path = record(&job.pool);
    job.phase = ParityCreatePhase::Removing;
    s.journal.replace(&path, &Some(&*job))?;
    let layout = s.verified_layout(&job.pool)?;
    parity::teardown_aborted_parity_set(&job.pool, job, &layout.members)?;
    s.journal.replace(&path, &None::<ParityCreateJob>)?;
    let mut ledger = s.admission_ledger()?;
    if ledger.release_slices(&reservation(job)) {
        s.save_admission_ledger(&ledger)?;
    }
    Ok(())
}

fn run(
    s: &mut Store,
    mount: &IntentMount,
    job: &mut ParityCreateJob,
    digest: &str,
) -> Result<Made> {
    let pool = job.pool.clone();
    let running = Running::begin(&pool, State::creating(job));
    let layout = *s.verified_layout(&pool)?;
    let ready = build(s, mount, &layout, job).and_then(|(set, folder)| {
        expand::go_on(&pool, &*s.verified_layout(&pool)?, 0)?;
        let next = with_home(&*s.verified_layout(&pool)?, &set, folder)?;
        Ok((set, next))
    });
    let (set, (next, folder)) = match ready {
        Ok(ready) => ready,
        Err(e) if ended_by_stop() => {
            parity::close_unfinished_set(&pool, job, &layout.members)?;
            return Err(e);
        }
        Err(e) => {
            drop(running);
            if let Err(e) = discard(s, job) {
                tracing::warn!(pool, %e, "unused new storage not removed yet");
                activation::resume_later();
            }
            return Err(e);
        }
    };
    let base = s
        .history(&pool)?
        .tip()
        .cloned()
        .ok_or_else(|| invalid("missing pool head"))?;
    let disks = next
        .members
        .iter()
        .cloned()
        .map(super::media::RecordDisk::open)
        .collect::<Result<Vec<_>>>()?;
    // An interruption from here on is settled when the pool is opened.
    activation::resume_later();
    let revision = s.commit(
        &pool,
        Some(&base),
        enzimos_server_protocol::SmartOperation::SmartPoolAreaCreate,
        digest,
        &next,
        &disks,
    )?;
    drop(disks);
    s.advance_live(&base)?;
    super::failpoint("parity-create-after-commit")?;
    s.journal
        .replace(&record(&pool), &None::<ParityCreateJob>)?;
    let mut ledger = s.admission_ledger()?;
    if let Some(entry) = ledger.mappings.get_mut(&reservation(job)) {
        entry.role = super::ledger::MappingRole::Open;
    }
    s.save_admission_ledger(&ledger)?;
    Ok(Made {
        set,
        folder,
        revision,
    })
}

/// Others can have changed the pool meanwhile, so this adds to what it is now.
fn with_home(
    now: &Layout,
    set: &ParitySet,
    folder: Option<Folder>,
) -> Result<(Layout, Option<Folder>)> {
    let mut next = now.clone();
    next.parity_sets.push(set.clone());
    let folder = folder.map(|mut folder| {
        let wanted = folder.name.clone();
        let taken = |name: &str| {
            let mut kept = now.folders.iter().filter(|f| f.retained_until.is_none());
            kept.any(|f| f.name == name)
        };
        let mut n = 2;
        while taken(&folder.name) {
            folder.name = format!("{wanted} {n}");
            n += 1;
        }
        folder
    });
    next.folders.extend(folder.clone());
    policy::check_record_budget(&next, true)?;
    Ok((next, folder))
}

/// The long part.
fn build(
    s: &mut Store,
    mount: &IntentMount,
    layout: &Layout,
    job: &mut ParityCreateJob,
) -> Result<(ParitySet, Option<Folder>)> {
    let pool = job.pool.clone();
    // The service can have ended without closing anything.
    parity::close_unfinished_set(&pool, job, &layout.members)?;
    if job.phase == ParityCreatePhase::ArrayCreating {
        // The new array may have been written to without a record of it.
        parity::teardown_aborted_parity_set(&pool, job, &layout.members)?;
        job.progress.clear();
        job.proved_members.clear();
        job.phase = ParityCreatePhase::Provisioning;
        s.journal.replace(&record(&pool), &Some(&*job))?;
    }
    // Folders can grow while the lock is given up, so the space on all the
    // disks is taken first.
    for m in layout.members.iter().filter(|m| {
        job.members.contains(&m.records_guid) && !job.progress.contains_key(&m.records_guid)
    }) {
        let volume = parity::parity_lv_path(&pool, m, &job.home_id);
        if !std::path::Path::new(&volume)
            .try_exists()
            .map_err(super::unavailable)?
        {
            parity::create_volume(&pool, m, &job.home_id, job.member_bytes)?;
        }
    }
    let path = record(&pool);
    s.unlocked(|away| {
        let made = job.md_uuid.clone().zip(job.fs_uuid.clone());
        let proved = prepare(away, layout, job)?;
        super::failpoint("parity-create-after-lv")?;
        expand::finishing(&pool)?;
        if made.is_none() {
            job.phase = ParityCreatePhase::ArrayCreating;
            away.record(&path, &Some(&*job))?;
        }
        let journal = super::journal::Journal::pin(mount.clone(), false)?;
        let home = job.home_id.clone();
        let set = parity::create_parity_set_on_linux(
            &pool,
            &home,
            job.member_bytes,
            proved,
            made,
            &journal,
            &mut |md_uuid, fs_uuid| {
                job.md_uuid = Some(md_uuid.to_owned());
                job.fs_uuid = Some(fs_uuid.to_owned());
                job.phase = ParityCreatePhase::Committing;
                away.record(&path, &Some(&*job))
            },
        )?;
        let folder = job
            .folder
            .as_ref()
            .map(|new| first_folder(&pool, &set, new))
            .transpose()?;
        super::failpoint("parity-create-before-commit")?;
        Ok((set, folder))
    })
}

fn first_folder(pool: &str, set: &ParitySet, new: &NewFolder) -> Result<Folder> {
    let dir = parity::mount_path(pool, &set.home_id);
    let path = format!("{dir}/f{}", new.id);
    if super::folders::identity(&path)?.is_none() {
        super::linux::command("btrfs", &["subvolume", "create", &path])?;
        super::linux::command("btrfs", &["filesystem", "sync", &dir])?;
    }
    let (subvolume_id, subvolume_uuid) = super::folders::identity(&path)?
        .ok_or_else(|| invalid("unreadable new parity folder subvolume"))?;
    Ok(Folder {
        id: new.id.clone(),
        name: new.name.clone(),
        area: set.fs_uuid.clone(),
        subvolume_id,
        subvolume_uuid,
        retained_until: None,
        retained_from: None,
        previous_versions: None,
        snapshots: Vec::new(),
        grants: Vec::new(),
    })
}

/// Erases and reads back all disks at the same time.
fn prepare(
    away: &mut Away,
    layout: &Layout,
    job: &mut ParityCreateJob,
) -> Result<Vec<ParityMember>> {
    let (pool, home) = (job.pool.clone(), job.home_id.clone());
    let (bytes, journal_bytes) = (job.member_bytes, u64::from(job.journal_mib) << 20);
    let path = record(&pool);
    let members = job
        .members
        .iter()
        .map(|g| layout.members.iter().find(|m| m.records_guid == *g))
        .collect::<Option<Vec<_>>>()
        .ok_or_else(|| invalid("missing pool member"))?;
    let progress = job.progress.clone();
    let failed = AtomicBool::new(false);
    let shared = Mutex::new((away, &mut *job));
    let done: Vec<Result<ParityMember>> = std::thread::scope(|scope| {
        let disks: Vec<_> = members
            .iter()
            .map(|member| {
                let guid = &member.records_guid;
                let saved = progress.get(guid).cloned();
                let (pool, home, path) = (&pool, &home, &path);
                let (failed, shared) = (&failed, &shared);
                scope.spawn(move || {
                    parity::provision_and_prove_member(
                        pool,
                        member,
                        home,
                        bytes,
                        journal_bytes,
                        super::checksums::chosen().as_ref(),
                        super::ready::front(bytes),
                        saved,
                        |progress| {
                            require(!failed.load(Ordering::Acquire), OTHER_DISK)?;
                            expand::go_on(pool, layout, 0)?;
                            let mut shared = shared.lock().map_err(super::unavailable)?;
                            let (away, job) = &mut *shared;
                            job.progress.insert(guid.clone(), progress.clone());
                            away.record(path, &Some(&**job))
                        },
                    )
                    .inspect_err(|_| failed.store(true, Ordering::Release))
                })
            })
            .collect();
        disks
            .into_iter()
            .map(|disk| {
                disk.join()
                    .unwrap_or_else(|_| Err(super::unavailable("preparing a disk ended badly")))
            })
            .collect()
    });
    let mut proved = Vec::new();
    let mut failure: Option<Refusal> = None;
    for disk in done {
        match disk {
            Ok(member) => proved.push(member),
            // The disk that failed says why, not those that stopped because of it.
            Err(e) if failure.as_ref().is_none_or(|e| e.1 == OTHER_DISK) => failure = Some(e),
            Err(_) => {}
        }
    }
    if let Some(e) = failure {
        return Err(e);
    }
    job.proved_members.clone_from(&proved);
    Ok(proved)
}

const OTHER_DISK: &str = "another disk failed";
