//! Folders that come back onto a Smart Pool. The pool makes them, and files are
//! written straight into where they stay.
use super::bring::{NO_ROOM, fill_sized, mark_folder, marked, published, size, stage_name};
use super::*;
use storage::smart_pools::bring::{Found, Kind, Target, pools, unfinished_name};

pub(super) const BUSY: &str =
    "The Smart Pool can't take files right now. This goes on by itself when it can.";
const NOT_MADE: &str = "The Smart Pool couldn't make the folder. Look at the pool on the Storage page first, then try again.";

fn log(e: impl std::fmt::Display) {
    tracing::error!(%e, "bringing back to a Smart Pool");
}

pub(super) fn named(name: &str) -> Result<Option<Target>> {
    let pools = pools(Some(name)).map_err(|e| {
        log(e);
        BUSY
    })?;
    Ok(pools.into_iter().next())
}

pub(super) fn places() -> Vec<Value> {
    let pools = pools(None).unwrap_or_else(|e| {
        log(e);
        Vec::new()
    });
    let place = |p: &Target| {
        let kinds = p.kinds().map_err(log).ok()?;
        let free = kinds.values().copied().max().unwrap_or(0);
        Some(
            json!({"path":format!("smart:{}",p.id()),"name":p.name,"disk":false,"total":free,"free":free,"smart":kinds}),
        )
    };
    pools.iter().filter_map(place).collect()
}

pub(super) fn bring(
    job: &Job,
    r: &Request,
    dir: &Path,
    pool: &Target,
    name: &str,
) -> Result<Value> {
    let hidden = stage_name(&r.run, &r.item);
    let waits = |e: crate::operation::Refusal| {
        let passes = pool.passes(&e);
        log(e);
        if passes { BUSY } else { NOT_MADE }
    };
    if r.kind.is_empty() {
        return Err("Choose a pool for this folder before restoring it.");
    }
    if !storage::valid_name(name) {
        return Err(INVALID);
    }
    let mut result = match pool.named(name).map_err(waits)? {
        Some(there) => marked(Path::new(&there.path), &hidden)
            .filter(complete)
            .ok_or(EXISTS)?,
        None => {
            let need = size(job, r, dir)?;
            let before = pool.unfinished(&hidden, false).map_err(waits)?;
            let new = before.is_none();
            let folder = match before {
                Some(folder) => folder,
                None => {
                    *job.phase.lock().unwrap() = "making".into();
                    let made = unfinished_name(name, &hidden);
                    let made = pool.make(&made, &hidden, Kind::of(&r.kind), need, r.others);
                    made.map_err(waits)?.map_err(|missing| {
                        job.missing.store(missing, Relaxed);
                        NO_ROOM
                    })?
                }
            };
            let done = write(job, r, dir, pool, &folder, &hidden, need);
            let done = done.inspect_err(|e| {
                if new && *e == NO_ROOM {
                    let _ = pool.discard(&folder).map_err(log);
                }
            })?;
            job.check()?;
            if !complete(&done) {
                return Ok(done);
            }
            pool.finish(&folder.id, name).map_err(waits)?;
            done
        }
    };
    let found = pool.named(name).map_err(waits)?.ok_or(BUSY)?;
    let path = Path::new(&found.path);
    marked(path, &hidden).filter(complete).ok_or(EXISTS)?;
    published(path)?;
    let folder = found.id;
    result["shared"] = json!(pool.shared(&folder).map_err(waits)?);
    result["kind"] = json!(pool.kind_of(&folder).map_err(waits)?);
    result["opens"] = json!({"pool":pool.id(),"folder":folder});
    Ok(result)
}

/// The API checks the accounts again after the copy. Only this run's completed
/// folder may receive those grants.
pub(super) fn share(r: &Request) -> Result<Value> {
    let (home, name) = r.destination.split_once('/').ok_or(INVALID)?;
    let pool = named(home)?.ok_or(BUSY)?;
    let folder = pool.named(name).map_err(|_| BUSY)?.ok_or(EXISTS)?;
    let mut result = marked(Path::new(&folder.path), &stage_name(&r.run, &r.item))
        .filter(complete)
        .ok_or(EXISTS)?;
    let shared = pool.shared(&folder.id).map_err(|_| BUSY)?
        || (!r.people.is_empty()
            && pool
                .share(&folder.id, &r.people, r.previous_versions)
                .map_err(log)
                .is_ok());
    (result["shared"], result["absent"]) = (json!(shared), json!(r.absent));
    result["kind"] = json!(pool.kind_of(&folder.id).map_err(|_| BUSY)?);
    result["opens"] = json!({"pool":pool.id(),"folder":folder.id});
    Ok(result)
}

fn complete(result: &Value) -> bool {
    result["badCount"] == 0
}

/// Fills the folder and marks it when every file is on the disks.
fn write(
    job: &Job,
    r: &Request,
    dir: &Path,
    pool: &Target,
    folder: &Found,
    hidden: &str,
    need: u64,
) -> Result<Value> {
    let path = Path::new(&folder.path);
    if let Some(done) = marked(path, hidden).filter(complete) {
        return Ok(done);
    }
    let mut open = pool.fill(&folder.id, hidden).map_err(|e| {
        log(e);
        BUSY
    })?;
    job.readings.lock().unwrap().extend(open.reading());
    let done = open.during(path, || {
        let write = || {
            let mut done = fill_sized(job, r, dir, path, false, need)?;
            if !complete(&done) {
                done["needsChoice"] = json!(true);
                return Ok(done);
            }
            done["stage"] = json!(hidden);
            done["was"] = json!(r.item);
            mark_folder(path, &done, true)?;
            job.check()?;
            Ok(done)
        };
        let done = write();
        job.readings.lock().unwrap().clear();
        done
    });
    match done {
        Err(GAVE_WAY | NO_ROOM) if open.full() => {
            let missing = need.saturating_sub(job.bytes.load(Relaxed));
            job.missing.store(missing, Relaxed);
            Err(NO_ROOM)
        }
        // The storage grows while it is filled, so this was only too early.
        Err(GAVE_WAY | NO_ROOM) => Err(BUSY),
        Ok(_) if !open.whole() => Err(BUSY),
        done => done,
    }
}

pub(super) fn forget(pool: &Target, run: &str, item: &str) -> bool {
    let gone = || {
        let Some(folder) = pool.unfinished(&stage_name(run, item), true)? else {
            return Ok(());
        };
        pool.discard(&folder)
    };
    gone().map_err(log).is_ok()
}
