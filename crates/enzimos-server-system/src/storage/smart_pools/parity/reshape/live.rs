//! Replaces a disk that still works while its folders stay in use. md copies to
//! the new disk with the old one still in the array.
use super::super::super::{IntentMount, absence, backend, checksums, failing};
use super::super::super::{linux, writers::cohort};
use super::super::partner;
use super::super::{header, rebuild};
use super::*;
use crate::storage::state::StateFiles;

pub(in super::super::super) const BUSY: &str =
    "A disk of this pool is being replaced. Wait until the copy is done, or cancel it.";
const CANCELLED: &str = "the replacement was cancelled";
/// The page has its own words for these.
const NEW_DISK: &str = "newDisk";
const STALLED: &str = "stalled";
const UNKNOWN: &str = "it can't be read which disk has the last data";
const PAUSED: &str = "paused";
/// A scheduled update waits this long for a copy, as it does for a backup.
const UPDATE_PATIENCE: i64 = 4 * 60 * 60;

/// What the owner asked for, until the old disk has left the pool. The change of
/// each array has its own record, which earlier versions can finish.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(in super::super::super) struct Plan {
    source: String,
    target: String,
    confirm: String,
    digest: String,
    /// The set whose part of the new disk is being prepared.
    home: Option<String>,
    progress: Option<ZeroProofProgress>,
    cancelling: bool,
    failed: Option<String>,
    started: i64,
}

fn plan_path(pool: &str) -> String {
    format!("pools/{pool}/disk-swap")
}

pub(in super::super::super) fn planned(j: &Journal, pool: &str) -> Result<Option<Plan>> {
    let path = plan_path(pool);
    if j.exists(&path)? {
        j.single(&path)
    } else {
        Ok(None)
    }
}

/// The owner can cancel while the copy saves its progress.
fn change(j: &Journal, pool: &str, edit: impl FnOnce(&mut Plan)) -> Result<Plan> {
    static TURN: Mutex<()> = Mutex::new(());
    let _turn = TURN.lock().map_err(unavailable)?;
    let mut plan = planned(j, pool)?.ok_or_else(|| invalid("no disk is being replaced"))?;
    edit(&mut plan);
    j.replace(&plan_path(pool), &Some(&plan))?;
    Ok(plan)
}

impl Plan {
    pub(in super::super::super) fn new(params: &Value, digest: &str) -> Result<Self> {
        let text = |key: &str| {
            let text = params[key].as_str().map(str::to_owned);
            text.ok_or_else(|| invalid("missing disk"))
        };
        Ok(Self {
            source: text("member")?,
            target: text("target")?,
            confirm: text("confirm")?,
            digest: digest.to_owned(),
            home: None,
            progress: None,
            cancelling: false,
            failed: None,
            started: crate::storage::now(),
        })
    }

    pub(in super::super::super) fn start(&self, j: &Journal, pool: &str) -> Result<()> {
        require(planned(j, pool)?.is_none(), BUSY)?;
        j.replace(&plan_path(pool), &Some(self))
    }

    /// Whether a request belongs to this plan and not to the owner.
    pub(in super::super::super) fn asked_for(&self, params: &Value) -> bool {
        params["member"] == self.source
            && params["target"] == self.target
            && params["confirm"] == self.confirm
    }

    pub(in super::super::super) fn stopped(&self) -> bool {
        self.failed.is_some()
    }

    /// The owner wants the copy to end, for now or for good.
    fn ending(&self) -> bool {
        self.cancelling || self.failed.as_deref() == Some(PAUSED)
    }

    /// Whether the new disk already has parts that the old one gave up.
    fn split(&self, l: &Layout) -> bool {
        l.parity_sets.iter().any(|set| set.has_member(&self.target))
    }

    /// A disk of the plan is gone. The owner decides about it as usual.
    pub(in super::super::super) fn waiting(&self, l: &Layout) -> bool {
        self.next(l) == Next::Wait
    }

    fn next<'a>(&self, l: &'a Layout) -> Next<'a> {
        let member = |id: &str| l.members.iter().any(|m| m.records_guid == id);
        let missing = &l.local.missing;
        if !member(&self.target) && !missing.contains(&self.target) {
            return Next::Done;
        }
        let mut sets = l.parity_sets.iter();
        if l.retired.iter().any(|m| m.records_guid == self.source) {
            let stored = l.homes().any(|h| l.home_uses(h, |m| m == self.source));
            return if stored { Next::Rest } else { Next::Done };
        }
        if missing.contains(&self.source) || missing.contains(&self.target) {
            return Next::Wait;
        }
        if !member(&self.source) {
            return Next::Done;
        }
        if let Some(set) = sets.find(|set| set.has_member(&self.source)) {
            return Next::Swap(set);
        }
        Next::Rest
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Next<'a> {
    Swap(&'a ParitySet),
    /// The ordinary replacement takes over what is left, also when that is
    /// only to let the old disk go.
    Rest,
    Wait,
    Done,
}

/// Pauses the copy. Linux saves sector 3 as the place to go on from if a copy
/// ends before its first block, and every read from there fails.
pub(in super::super) fn freeze(md: &str) -> Result<()> {
    let end = Instant::now() + Duration::from_secs(20);
    while sys(md, "sync_action")? == "recover" && !moving(md)? {
        require(Instant::now() < end, "the copy to the new disk hangs")?;
        std::thread::sleep(Duration::from_millis(20));
    }
    halt(md)
}

/// Also for a copy that nobody goes on with.
fn halt(md: &str) -> Result<()> {
    let end = Instant::now() + Duration::from_secs(20);
    while sys(md, "sync_action")? != "frozen" {
        require(Instant::now() < end, "the copy to the new disk goes on")?;
        let _ = std::fs::write(rebuild::sysfs(md, "sync_action")?, "frozen");
        std::thread::sleep(Duration::from_millis(50));
    }
    Ok(())
}

fn moving(md: &str) -> Result<bool> {
    let name = std::fs::canonicalize(md).map_err(unavailable)?;
    let name = name.file_name().and_then(|n| n.to_str());
    let name = name.ok_or_else(|| invalid("invalid array"))?;
    let all = std::fs::read_to_string("/proc/mdstat").map_err(unavailable)?;
    Ok(copied_kib(&all, name).is_some_and(|kib| kib >= 4))
}

fn copied_kib(mdstat: &str, name: &str) -> Option<u64> {
    let mut lines = mdstat.lines();
    lines.find(|line| line.split(' ').next() == Some(name))?;
    let mut own = lines.take_while(|line| line.starts_with(' '));
    let line = own.find(|line| line.contains("recovery ="))?;
    line.split_once('(')?.1.split_once('/')?.0.parse().ok()
}

/// "idle" would also interrupt a copy that runs already.
pub(in super::super) fn thaw(md: &str) -> Result<()> {
    if sys(md, "sync_action")? == "frozen" {
        std::fs::write(rebuild::sysfs(md, "sync_action")?, "idle").map_err(unavailable)?;
    }
    Ok(())
}

/// Whether md can go on with the copy on this volume after a restart.
pub(in super::super) fn resumable(dev: &str) -> Result<bool> {
    if rebuild::blank_header(dev)? {
        return Ok(false);
    }
    let head = linux::command("mdadm", &["--examine", dev])?;
    let at = head
        .lines()
        .find_map(|l| l.trim().strip_prefix("Recovery Offset : "));
    let at = at.and_then(|at| at.split(' ').next()?.parse::<u64>().ok());
    if at.is_some_and(|at| at % 8 != 0) {
        linux::command("mdadm", &["--zero-superblock", dev])?;
        return Ok(false);
    }
    Ok(true)
}

/// Whether this change runs beside its folders and leaves them open.
pub(in super::super::super) fn active(job: &Job) -> bool {
    job.swap.is_some() && partner::of(&job.before.home_id).is_some()
}

/// Whether this change can still open its folders and go on beside them. A plan
/// comes with every change that this version began. The array of an ended service
/// can still have the new disk that the copy was given up for.
fn adoptable(j: &Journal, pool: &str, job: &Job) -> Result<bool> {
    let id = &job.before.home_id;
    let runs = || Path::new(&md_device_path(pool, id)).try_exists();
    Ok(job.swap.is_some()
        && !(job.failed || job.promoted())
        && (!job.abandoned || runs().map_err(unavailable)?)
        && partner::of(id).is_none()
        && !partner::refused(id)
        && planned(j, pool)?.is_some())
}

/// Whether the change is up to `drive`, and not to the repair of closed sets.
pub(super) fn owns(j: &Journal, pool: &str, job: &Job) -> Result<bool> {
    Ok(active(job) || adoptable(j, pool, job)?)
}

/// Whether the plan decides what happens next, and not the job of a closed set.
pub(in super::super::super) fn controls(
    j: &Journal,
    pool: &str,
    job: Option<&Job>,
) -> Result<bool> {
    Ok(job.is_none_or(active) && planned(j, pool)?.is_some())
}

pub(in super::super::super) fn status(
    j: &Journal,
    pool: &str,
    layout: &Layout,
) -> Result<Option<Value>> {
    let job = pending_job(j, pool)?;
    let Some(plan) = planned(j, pool)?.filter(|_| job.as_ref().is_none_or(active)) else {
        return Ok(None);
    };
    if job.is_none() && plan.waiting(layout) {
        return Ok(None);
    }
    let part = |done: u64, total: u64| (total > 0).then(|| done.saturating_mul(100) / total);
    let busy = super::super::super::pool_busy(pool);
    let (stage, percent) = if plan.cancelling {
        ("cancel", None)
    } else if !busy {
        ("wait", None)
    } else if let Some(job) = &job {
        let md = md_device_path(pool, &job.before.home_id);
        let done = super::super::checked(pool, &job.before.home_id);
        match sys(&md, "sync_action").as_deref() {
            Ok("recover") => ("change", done),
            Ok("resync") => ("wait", None),
            _ => ("finish", None),
        }
    } else if let Some(p) = &plan.progress {
        // Everything is erased first and then read back.
        (
            "prepare",
            part(p.wiped / 2 + p.next_offset / 2, p.size_bytes),
        )
    } else {
        ("finish", None)
    };
    let sets = layout.parity_sets.iter();
    let split = plan.split(layout);
    let left = sets.filter(|set| set.has_member(&plan.source)).count();
    Ok(Some(serde_json::json!({
        "change": Change::Replace,
        "beside": true,
        "folders": [],
        "stage": stage,
        "percent": percent,
        "left": left,
        "failed": plan.stopped(),
        "problem": plan.failed,
        "running": !plan.stopped(),
        "prepared": job.is_some(),
        "canCancel": !plan.ending() && !(split && plan.stopped()),
        "split": split,
        "incomplete": false,
        "source": plan.source,
        "target": plan.target,
    })))
}

/// Why a disk can't be copied while it stays in use. The page has its own words
/// for each.
#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(in super::super::super) enum Refusal {
    Missing,
    Version,
    Failing,
    Degraded,
    Busy,
    Layout,
    Cache,
    Closed,
}

impl Refusal {
    pub(in super::super::super) fn text(self) -> &'static str {
        match self {
            Self::Missing => "This disk is missing, so nothing can be copied from it.",
            Self::Version => {
                "Replacing this disk while it stays in use is available after the next update."
            }
            Self::Failing => {
                "This disk has errors or doesn't answer, so its files have to be rebuilt from the other disks."
            }
            Self::Degraded => "A disk of this pool is missing or needs a repair. Do that first.",
            Self::Busy => "This pool is being checked or changed. Try again when that is done.",
            Self::Layout => {
                "This disk is also part of a Fast mirror, or its Parity folder has a second parity disk or was extended with different disks."
            }
            Self::Cache => "This Parity folder has an SSD cache. Turn the cache off first.",
            Self::Closed => {
                "This Parity folder isn't open for saving, or it has to be checked first."
            }
        }
    }
}

fn refusal(s: &Store, pool: &str, l: &Layout, set: &ParitySet) -> Result<Option<Refusal>> {
    Ok(
        if dual(set) || !set.extra_tiers.is_empty() || set.ready.is_some() {
            Some(Refusal::Layout)
        } else if l.caches(&set.fs_uuid).next().is_some() {
            Some(Refusal::Cache)
        } else if set.absent().iter().next().is_some() || l.home_degraded(&set.fs_uuid) {
            Some(Refusal::Degraded)
        } else if !rebuild::open_set(s, pool, set)? {
            Some(Refusal::Closed)
        } else {
            None
        },
    )
}

/// Why this disk can't be copied while it stays in use. None if it can.
pub(in super::super::super) fn offer(
    s: &Store,
    pool: &str,
    l: &Layout,
    source: &str,
) -> Result<Option<Refusal>> {
    let disk = l.members.iter().find(|m| m.records_guid == source);
    let Some(disk) = disk.filter(|m| !l.local.missing.contains(source) && absence::attached(m))
    else {
        return Ok(Some(Refusal::Missing));
    };
    if linux::is_probe_stuck(&disk.disk.by_id) || gave_up(s, pool, source)? {
        return Ok(Some(Refusal::Failing));
    }
    if l.needs_repair() || super::super::super::activation::degraded(l) {
        return Ok(Some(Refusal::Degraded));
    }
    if planned(&s.journal, pool)?.is_some()
        || super::super::super::pool_busy(pool)
        || super::super::super::pool_checking(pool)
        || s.has_active_job(pool)?
        || rebuild::current(&s.journal, pool, l)?.is_some()
    {
        return Ok(Some(Refusal::Busy));
    }
    let mirrors = l.fast_mirrors.iter();
    if mirrors
        .flat_map(|f| f.ssd_side.iter().chain(&f.hdd_side))
        .any(|m| m == source)
    {
        return Ok(Some(Refusal::Layout));
    }
    if (l.cache_attachments.iter()).any(|c| c.cache_members.contains(source)) {
        return Ok(Some(Refusal::Cache));
    }
    for set in l.parity_sets.iter().filter(|set| set.has_member(source)) {
        if let Some(why) = refusal(s, pool, l, set)? {
            return Ok(Some(why));
        }
    }
    Ok((!crate::update::parity_swap_ready()).then_some(Refusal::Version))
}

/// What the page says about each disk with a part of a parity folder.
pub(in super::super::super) fn offers(s: &Store, pool: &str, l: &Layout) -> Result<Value> {
    let mut offers = serde_json::Map::new();
    for m in &l.members {
        let id = &m.records_guid;
        if l.parity_sets.iter().any(|set| set.has_member(id)) {
            let why = offer(s, pool, l, id)?;
            offers.insert(
                id.clone(),
                why.map_or("".into(), |why| serde_json::json!(why)),
            );
        }
    }
    Ok(Value::Object(offers))
}

fn gave_up(s: &Store, pool: &str, disk: &str) -> Result<bool> {
    Ok(failing::left(&s.journal, pool)?.contains(disk)
        || failing::refusal(pool).is_some_and(|(bad, _)| bad == disk))
}

fn gone(m: &ParityMember) -> bool {
    crate::storage::silent::gone(format!("/dev/disk/by-partuuid/{}", m.member_guid))
}

/// How a set opens whose change was interrupted.
pub(in super::super::super) enum Adopted {
    /// Like any other set, and the copy goes on beside it.
    Beside,
    /// The records don't name the new disk yet, which has everything.
    Moved,
    /// Its disks are being read first.
    Waits,
    /// Only the repair of a closed set can tell which disk is right.
    Closed,
}

pub(in super::super::super) fn adopt(
    s: &Store,
    pool: &str,
    set: &ParitySet,
    job: &Job,
) -> Result<Adopted> {
    if job.before.home_id != set.home_id {
        return Ok(Adopted::Closed);
    }
    if active(job) {
        return Ok(Adopted::Beside);
    }
    if !adoptable(&s.journal, pool, job)? {
        return Ok(Adopted::Closed);
    }
    let mount = (s.journal.intents()).ok_or_else(|| unavailable("missing journal"))?;
    look_first(mount, pool, job)?;
    Ok(Adopted::Waits)
}

/// Finds out in the background how the set opens, and opens its pool then.
fn look_first(mount: &IntentMount, pool: &str, job: &Job) -> Result<()> {
    let id = job.before.home_id.clone();
    if checksums::read_already(pool, &id).is_some() {
        return Ok(());
    }
    let (own, name, home) = (mount.clone(), pool.to_owned(), id.clone());
    checksums::read_first(mount, pool, &id, move || {
        let look = || {
            let _lease =
                super::super::super::acquire_pool_lease(&name, super::super::super::REPAIR)?;
            let (mount, pool) = (&own, name.as_str());
            let journal = Journal::pin(own.clone(), false)?;
            Live {
                journal,
                mount,
                pool,
            }
            .adopt()
        };
        let mut tries = 0;
        while let Err(e) = look() {
            if cohort::stopping() {
                return Err(e);
            }
            tries += u32::from(!super::super::super::pool_busy(&name));
            if tries > 10 {
                partner::refuse(&home);
                return Err(e);
            }
            std::thread::sleep(Duration::from_secs(2));
        }
        Ok(())
    })
}

/// A set that needs a full check gets it without the new disk, because md can't
/// check while it copies. The copy starts again afterwards.
pub(in super::super::super) fn drop_copy(
    mount: &IntentMount,
    pool: &str,
    layout: &Layout,
    set: &ParitySet,
) -> Result<()> {
    if partner::of(&set.home_id).is_none() {
        return Ok(());
    }
    let live = Live {
        journal: Journal::pin(mount.clone(), false)?,
        mount,
        pool,
    };
    let Some(mut job) = pending_job(&live.journal, pool)? else {
        return Ok(());
    };
    if !job.holds(set) {
        return Ok(());
    }
    session::allow_writes(pool, set)?;
    match live.withdraw(&mut job)? {
        Owner::Old => live.put_away(layout, &job),
        // Without the failed old disk this is an ordinary array.
        Owner::New => expel(
            &md_device_path(pool, &set.home_id),
            &live.dm(set, &job.pair()?.0),
        ),
        _ => Err(unavailable(UNKNOWN)),
    }
}

/// Without either disk some folders would be incomplete once a part has moved,
/// so the copy only pauses then.
pub(in super::super::super) fn request_cancel(j: &Journal, pool: &str) -> Result<()> {
    let layout = absence::known_layout(j, pool)?;
    change(j, pool, |plan| {
        plan.cancelling = !layout.is_some_and(|l| plan.split(&l));
        plan.failed = (!plan.cancelling).then(|| PAUSED.into());
    })
    .map(drop)
}

pub(in super::super::super) fn retry(j: &Journal, pool: &str) -> Result<()> {
    change(j, pool, |plan| plan.failed = None).map(drop)
}

/// The place that md gives a volume of an array, and its flags.
struct Place {
    root: std::path::PathBuf,
    slot: Option<usize>,
    flags: Vec<String>,
}

impl Place {
    fn of(md: &str, dm: &str) -> Result<Option<Self>> {
        let Ok(dev) = std::fs::canonicalize(format!("/dev/mapper/{dm}")) else {
            return Ok(None);
        };
        let dev = dev.file_name().ok_or_else(|| invalid("invalid volume"))?;
        let root = rebuild::sysfs(md, &format!("dev-{}", dev.display()))?;
        let read = |key: &str| std::fs::read_to_string(root.join(key));
        let (Ok(slot), Ok(flags)) = (read("slot"), read("state")) else {
            return Ok(None);
        };
        Ok(Some(Self {
            slot: slot.trim().parse().ok(),
            flags: flags.trim().split(',').map(str::to_owned).collect(),
            root,
        }))
    }

    fn has(&self, flag: &str) -> bool {
        self.flags.iter().any(|f| f == flag)
    }

    fn write(&self, state: &str) -> Result<()> {
        std::fs::write(self.root.join("state"), state).map_err(unavailable)
    }

    /// Whether md reads and writes the slot here.
    fn owns(&self, slot: usize) -> bool {
        self.has("in_sync") && !self.has("faulty") && self.slot == Some(slot)
    }
}

/// Which disk has all data of a slot once md is halted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Owner {
    Old,
    /// Also while md still marks it as the second copy.
    New,
    /// The old disk is gone, and the new one only has a part.
    Nobody,
    Unknown,
}

/// The new disk has to be read first, as md hands over in one direction.
fn owner(new: Option<&Place>, old: Option<&Place>, slot: usize) -> Owner {
    match (new, old) {
        (Some(new), _) if new.owns(slot) => Owner::New,
        (_, Some(old)) if old.owns(slot) => Owner::Old,
        (Some(new), _) if !new.has("in_sync") => Owner::Nobody,
        _ => Owner::Unknown,
    }
}

enum End {
    Finished,
    /// The next round decides what follows.
    Later,
    Cancelled,
}

struct Live<'a> {
    journal: Journal,
    mount: &'a IntentMount,
    pool: &'a str,
}

impl Live<'_> {
    fn store(&self) -> Result<Store> {
        let s = Store::open_wait(self.mount.clone(), STORE_WAIT)?;
        require(!cohort::stopping(), "the server is stopping")?;
        Ok(s)
    }

    fn layout(&self, s: &Store, changing: bool) -> Result<Layout> {
        match s.verified_layout(self.pool) {
            // Without a disk the pool opens only after the change has ended.
            Err(_) if changing => absence::known_layout(&s.journal, self.pool)?
                .ok_or_else(|| unavailable("the pool can't be read")),
            layout => layout.map(|l| (*l).clone()),
        }
    }

    fn ending(&self) -> Result<bool> {
        Ok(planned(&self.journal, self.pool)?.is_none_or(|plan| plan.ending()))
    }

    fn dm(&self, set: &ParitySet, m: &ParityMember) -> String {
        dm_name(self.pool, &m.member_guid, &set.home_id)
    }

    /// Prepares the new disk, which nobody waits for, and joins it to the array.
    /// False if the pool is not ready for that.
    fn begin(&self, plan: &Plan, set: &ParitySet) -> Result<bool> {
        let s = self.store()?;
        let layout = (*s.verified_layout(self.pool)?).clone();
        let ready = s.pending_job(self.pool)?.is_none()
            && rebuild::pending(&s.journal, self.pool)?.is_none()
            && !layout.needs_repair()
            && refusal(&s, self.pool, &layout, set)?.is_none();
        drop(s);
        if !ready {
            return Ok(false);
        }
        let disk = (layout.members.iter())
            .find(|m| m.records_guid == plan.target)
            .ok_or_else(|| invalid("missing new disk"))?;
        let progress = (plan.home.as_ref() == Some(&set.home_id))
            .then(|| plan.progress.clone())
            .flatten();
        let added = prepare_slice(
            self.pool,
            &layout,
            disk,
            set,
            None,
            progress,
            &mut |progress| {
                let plan = change(&self.journal, self.pool, |plan| {
                    plan.home = Some(set.home_id.clone());
                    plan.progress = progress.cloned();
                })?;
                require(!plan.ending(), CANCELLED)
            },
        )?;
        let names = set.members.iter().map(|m| Ok(self.dm(set, m))).collect();
        let heads = header::all_roles(names, set).into_iter().enumerate();
        let devices = heads.map(|(slot, roles)| {
            let roles = roles?;
            require(
                roles.active.len() == set.members.len()
                    && roles.active.contains(&(roles.dev, slot)),
                "the array already has another disk",
            )?;
            Ok(roles.dev)
        });
        let devices = devices.collect::<Result<Vec<_>>>()?;
        let mut s = self.store()?;
        let current = s.verified_layout(self.pool)?;
        if !current.parity_sets.contains(set)
            || refusal(&s, self.pool, &current, set)?.is_some()
            || !crate::update::parity_swap_ready()
        {
            return Ok(false);
        }
        let base =
            (s.history(self.pool)?.tip().cloned()).ok_or_else(|| invalid("missing pool head"))?;
        let job = Job {
            before: set.clone(),
            change: Change::Replace,
            incoming: Some(plan.target.clone()),
            outgoing: Some(plan.source.clone()),
            progress: None,
            added: Some(added),
            prepared: true,
            cancelling: false,
            failed: false,
            stopped: false,
            abandoned: false,
            digest: plan.digest.clone(),
            swap: Some(swap::Swap::new(base, devices)),
        };
        job.validate_swap(self.pool)?;
        job.check_budget(&current)?;
        reserve(&mut s, self.pool, set, job.reservation(set), true)?;
        // A crash from here on finds the partner on the array and in this record.
        partner::set(&set.home_id, job.partner()?);
        if let Err(e) = job.save(&s.journal, self.pool) {
            partner::clear(&set.home_id);
            return Err(e);
        }
        super::super::super::store::set_cached_pool_pending_job(self.pool, true);
        super::super::super::failpoint("parity-swap-after-prepare")?;
        Ok(true)
    }

    /// Finds out how an interrupted set opens. The store is free meanwhile, as
    /// slow disks may only hold up their own pool.
    fn adopt(&self) -> Result<()> {
        let s = self.store()?;
        let Some(job) = pending_job(&s.journal, self.pool)? else {
            return Ok(());
        };
        let layout = self.layout(&s, true)?;
        drop(s);
        let id = &job.before.home_id;
        let found = self.probe(&layout, &job).unwrap_or_else(|e| {
            tracing::warn!(pool = self.pool, home = id, %e, "the copy goes on while its folders are closed");
            Adopted::Closed
        });
        let mut s = self.store()?;
        let now = s.verified_layout(self.pool)?;
        let same = pending_job(&s.journal, self.pool)?
            .is_some_and(|now| serde_json::json!(now) == serde_json::json!(&job));
        require(
            same && adoptable(&s.journal, self.pool, &job)?
                && now.parity_sets == layout.parity_sets
                && now.local.missing == layout.local.missing,
            "the pool changed meanwhile",
        )
        .map_err(|e| unavailable(e.1))?;
        match found {
            Adopted::Waits | Adopted::Closed => partner::refuse(id),
            Adopted::Beside => {
                let allowed = job
                    .check_base(&s, self.pool, &now)
                    .and_then(|()| s.check_parity_admitted(self.pool, id));
                if let Err(e) = allowed {
                    tracing::warn!(pool = self.pool, home = id, %e, "the copy waits");
                    partner::refuse(id);
                    return Ok(());
                }
                partner::set(id, job.partner()?);
            }
            Adopted::Moved => {
                job.check_base(&s, self.pool, &now)?;
                s.check_parity_admitted(self.pool, id)?;
                record(&mut s, self.pool, &job.target()?, &job)?;
                partner::set(id, job.partner()?);
            }
        }
        Ok(())
    }

    fn probe(&self, layout: &Layout, job: &Job) -> Result<Adopted> {
        let (set, pool) = (&job.before, self.pool);
        let after = job.target()?;
        let old = self.dm(set, &job.pair()?.0);
        let md = md_device_path(pool, &set.home_id);
        let runs = Path::new(&md).try_exists().map_err(unavailable)?;
        if layout.parity_sets.contains(&after) {
            if runs {
                expel(&md, &old)?;
            }
            return Ok(Adopted::Beside);
        }
        let there = |m: &ParityMember| {
            present(layout, m) && !layout.local.missing.contains(&m.member_guid) && !gone(m)
        };
        if !layout.parity_sets.contains(set) || !set.members.iter().chain(&job.added).all(there) {
            return Ok(Adopted::Closed);
        }
        if runs {
            // The service ended, and md went on alone.
            freeze(&md)?;
            for key in ["sync_speed_min", "sync_speed_max"] {
                std::fs::write(rebuild::sysfs(&md, key)?, "system").map_err(unavailable)?;
            }
        } else {
            let mut all = set.clone();
            all.members.extend(job.added.clone());
            checksums::settle(&volumes_to_read(pool, &all, &layout.members))?;
        }
        let mut seen = job.clone();
        if job.abandoned {
            // If this can't tell either, both disks stay and the folder opens.
            self.withdraw(&mut seen)?;
            return Ok(Adopted::Beside);
        }
        seen.recover_swap(pool, layout)?;
        if seen.outgoing != job.outgoing {
            return Ok(Adopted::Closed);
        }
        if !seen.promoted() {
            return Ok(Adopted::Beside);
        }
        // Linux never starts such a dirty array while the new disk is still
        // marked as the second copy. The closed repair takes the mark away.
        let whole = if runs {
            expel(&md, &old)?;
            self.took_over(&after)?
        } else {
            header::whole(pool, &after)?
        };
        Ok(if whole {
            Adopted::Moved
        } else {
            Adopted::Closed
        })
    }

    /// md writes the last headers soon after the old disk is out.
    fn took_over(&self, after: &ParitySet) -> Result<bool> {
        let end = Instant::now() + Duration::from_secs(20);
        while !header::whole(self.pool, after)? {
            if Instant::now() > end {
                return Ok(false);
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        Ok(true)
    }

    /// Goes on with the copy of a set that is open.
    fn copy(&self, layout: &Layout, job: &mut Job, paused: bool) -> Result<End> {
        let set = job.before.clone();
        let id = &set.home_id;
        if layout.parity_sets.contains(&job.target()?) {
            // The old disk is needed until the new one works in its place.
            if !session::healthy_open(&self.journal, self.pool, &job.target()?)? {
                return Ok(End::Later);
            }
            return self.release(job).map(|()| End::Finished);
        }
        let (_, new) = job.pair()?;
        let lost = set.members.iter().any(gone);
        if paused && !job.abandoned && !lost && !gone(&new) {
            return Ok(End::Later);
        }
        if !session::in_use(self.pool, id)
            && !session::begin_in_use(&self.journal, self.pool, &set)?
        {
            // Its repair after a power cut comes first.
            return if lost {
                self.lost(layout, job)
            } else {
                Ok(End::Later)
            };
        }
        let end = self.run_copy(layout, job, &set);
        if end.is_err() && !cohort::stopping() && session::in_use(self.pool, id) {
            // People go on saving, and nothing may stay half checked.
            freeze(&md_device_path(self.pool, id))?;
            session::settle(self.mount, self.pool, &set)?;
        }
        end
    }

    fn run_copy(&self, layout: &Layout, job: &mut Job, set: &ParitySet) -> Result<End> {
        let md = md_device_path(self.pool, &set.home_id);
        let (old, new) = job.pair()?;
        let (old_dm, new_dm) = (self.dm(set, &old), self.dm(set, &new));
        let (slot, _) = job.leaving()?;
        if job.abandoned || self.ending()? {
            return self.abandon(layout, job, None);
        }
        let joined = freeze(&md).and_then(|()| self.join(&md, &old_dm, &new_dm));
        if let Err(e) = joined {
            if !session::in_use(self.pool, &set.home_id) {
                return self.lost(layout, job);
            }
            tracing::warn!(pool = self.pool, %e, "the new disk did not join the array");
            return self.abandon(layout, job, Some(NEW_DISK));
        }
        let _limits = rebuild::RecoveryLimits::set(&md, "1024")?;
        session::go_on(&self.journal, self.pool, set)?;
        super::super::super::pause("parity-swap-copy");
        let mut moved = (String::new(), Instant::now());
        loop {
            if cohort::stopping() {
                freeze(&md)?;
                return Err(unavailable("the server is stopping"));
            }
            if !session::in_use(self.pool, &set.home_id) {
                return if cohort::ended_by_stop() {
                    Err(unavailable("the server is stopping"))
                } else {
                    self.lost(layout, job)
                };
            }
            let place = Place::of(&md, &new_dm)?;
            let action = sys(&md, "sync_action")?;
            let Some(place) = place.filter(|p| !p.has("faulty") && !gone(&new)) else {
                return self.abandon(layout, job, Some(NEW_DISK));
            };
            let alone = place.owns(slot) && !place.has("replacement");
            if alone && action == "idle" && sys(&md, "degraded")? == "0" {
                return self.finish(job, &md, &old_dm);
            }
            if self.ending()? {
                return self.abandon(layout, job, None);
            }
            let now = format!("{action} {}", sys(&md, "sync_completed")?);
            if now != moved.0 {
                moved = (now, Instant::now());
            }
            let patience = if action == "idle" {
                Duration::from_secs(60)
            } else {
                STALL_TIMEOUT
            };
            if moved.1.elapsed() > patience {
                return self.abandon(layout, job, Some(STALLED));
            }
            std::thread::sleep(Duration::from_millis(250));
        }
    }

    fn join(&self, md: &str, old: &str, new: &str) -> Result<()> {
        let path = |dm: &str| format!("/dev/mapper/{dm}");
        let manage = |args: Vec<String>| {
            session::manage_spare(self.pool, md, args).ok_or_else(rebuild::unknown_spare)?
        };
        if Place::of(md, new)?.is_none() {
            require(
                rebuild::blank_header(&path(new))?,
                "the new disk already has data",
            )?;
            manage(vec!["--add".into(), path(new)])?;
        }
        let place = Place::of(md, new)?.ok_or_else(|| invalid("the new disk is not in"))?;
        if place.slot.is_none() && !place.has("faulty") {
            manage(vec![
                "--replace".into(),
                path(old),
                "--with".into(),
                path(new),
            ])?;
        }
        Ok(())
    }

    fn finish(&self, job: &Job, md: &str, old: &str) -> Result<End> {
        let (before, after) = (&job.before, job.target()?);
        healthy(self.pool, &after, true, true)?;
        let doubtful = !session::clean(self.pool, &after, "") || unreadable(md, &after)?;
        expel(md, old)?;
        require(self.took_over(&after)?, UNKNOWN).map_err(|e| unavailable(e.1))?;
        super::super::super::failpoint("parity-swap-before-commit")?;
        let mut s = self.store()?;
        let layout = record(&mut s, self.pool, &after, job)?;
        session::publish_swap(&s.journal, self.pool, before, &after)?;
        drop(s);
        super::super::super::failpoint("parity-swap-after-commit")?;
        self.settle(&layout, &after, md, doubtful)?;
        self.release(job)?;
        Ok(End::Finished)
    }

    /// The records name the new disk, so nothing needs the old one any more.
    fn release(&self, job: &Job) -> Result<()> {
        let after = job.target()?;
        let recorded = |s: &Store| {
            let layout = (*s.verified_layout(self.pool)?).clone();
            let known = layout.parity_sets.contains(&after);
            require(known, "the new disk is not on record")?;
            Ok(layout)
        };
        let layout = recorded(&self.store()?)?;
        reclaim(self.pool, &layout, job)?;
        let mut s = self.store()?;
        recorded(&s)?;
        let same = pending_job(&s.journal, self.pool)?
            .is_some_and(|now| now.before == job.before && now.added == job.added);
        require(same, "the pool changed meanwhile").map_err(|e| unavailable(e.1))?;
        reserve(&mut s, self.pool, &after, after.total_slice_count(), true)?;
        self.clear(&s, &after)
    }

    fn clear(&self, s: &Store, set: &ParitySet) -> Result<()> {
        change(&s.journal, self.pool, |plan| {
            plan.home = None;
            plan.progress = None;
        })?;
        clear(s, self.pool, set)?;
        partner::clear(&set.home_id);
        Ok(())
    }

    /// Ends the change of an array that people save to.
    fn settle(&self, layout: &Layout, set: &ParitySet, md: &str, doubtful: bool) -> Result<()> {
        if sys(md, "mismatch_cnt")? != "0" {
            // A copy leaves what the resync before it counted.
            check_part(md, 0)?;
        }
        if doubtful && rebuild::Repair::new(self.mount, self.pool)?.check_in_use(layout, set)? {
            return Ok(());
        }
        session::settle(self.mount, self.pool, set)
    }

    /// Takes the new disk out again. The old one never left.
    fn abandon(&self, layout: &Layout, job: &mut Job, why: Option<&str>) -> Result<End> {
        let set = job.before.clone();
        let md = md_device_path(self.pool, &set.home_id);
        match self.withdraw(job)? {
            Owner::Old => {}
            Owner::New => return self.finish(job, &md, &self.dm(&set, &job.pair()?.0)),
            _ => return Err(unavailable(UNKNOWN)),
        }
        if let Some(why) = why {
            change(&self.journal, self.pool, |plan| {
                plan.failed.get_or_insert(why.into());
            })?;
        }
        let doubtful = !session::clean(self.pool, &set, "");
        self.settle(layout, &set, &md, doubtful)?;
        self.put_away(layout, job)?;
        Ok(End::Cancelled)
    }

    /// Takes the new disk out of the array, unless it has the last data by now
    /// or could have it.
    fn withdraw(&self, job: &mut Job) -> Result<Owner> {
        let set = job.before.clone();
        let md = md_device_path(self.pool, &set.home_id);
        let (old, new) = job.pair()?;
        let (slot, _) = job.leaving()?;
        halt(&md)?;
        let new = self.dm(&set, &new);
        let filled = Place::of(&md, &new)?;
        let place = Place::of(&md, &self.dm(&set, &old))?;
        let owner = owner(filled.as_ref(), place.as_ref(), slot);
        if matches!(owner, Owner::Old | Owner::Nobody) {
            job.abandoned = true;
            job.save(&self.journal, self.pool)?;
            super::super::super::pause("parity-swap-abandoned");
            expel(&md, &new)?;
            if let Some(place) = place.filter(|p| p.has("want_replacement")) {
                let _ = place.write("-want_replacement");
            }
        } else if owner == Owner::New && job.abandoned {
            job.abandoned = false;
            job.save(&self.journal, self.pool)?;
        }
        thaw(&md)?;
        Ok(owner)
    }

    /// Removes what an abandoned copy left on the new disk.
    fn put_away(&self, layout: &Layout, job: &Job) -> Result<()> {
        let set = &job.before;
        let new = job.added.as_ref();
        if let Some(new) = new.filter(|new| gone(new)) {
            guard::verified_dm_close(&self.dm(set, new), Some(&new.dm_uuid), None)?;
        }
        remove_incoming(self.pool, layout, job)?;
        let mut s = self.store()?;
        reserve(&mut s, self.pool, set, set.total_slice_count(), true)?;
        self.clear(&s, set)
    }

    /// Saving stopped, mostly because a disk went away. Without the half copy
    /// the set is like any other that lost a disk.
    fn lost(&self, layout: &Layout, job: &mut Job) -> Result<End> {
        let set = job.before.clone();
        let md = md_device_path(self.pool, &set.home_id);
        let runs = Path::new(&md).try_exists().map_err(unavailable)?;
        let owner = if runs && set.members.iter().filter(|m| gone(m)).count() <= 1 {
            self.withdraw(job)?
        } else {
            Owner::Unknown
        };
        session::leave_copy(self.pool, &set.home_id);
        if matches!(owner, Owner::Old | Owner::Nobody) {
            self.put_away(layout, job)?;
        } else {
            // Which disk may stay is up to the closed repair.
            partner::clear(&set.home_id);
        }
        Ok(End::Later)
    }

    /// Removes a part that was prepared but never joined its array.
    fn unprepare(&self, plan: &Plan) -> Result<()> {
        let s = self.store()?;
        let layout = (*s.verified_layout(self.pool)?).clone();
        drop(s);
        let set = (layout.parity_sets.iter()).find(|set| Some(&set.home_id) == plan.home.as_ref());
        let disk = layout
            .members
            .iter()
            .find(|m| m.records_guid == plan.target);
        if let (Some(set), Some(disk)) = (set, disk)
            && !set.has_member(&plan.target)
            && !layout.local.missing.contains(&plan.target)
        {
            remove_incoming_slice(
                self.pool,
                &layout,
                disk,
                set,
                0,
                None,
                plan.progress.as_ref(),
            )?;
        }
        Ok(())
    }

    /// Returns what is left for the ordinary change of the pool.
    fn run(&self) -> Result<Option<Plan>> {
        loop {
            let s = self.store()?;
            let job = pending_job(&s.journal, self.pool)?;
            if let Some(job) = &job
                && !owns(&s.journal, self.pool, job)?
            {
                return Ok(None);
            }
            let Some(plan) = planned(&s.journal, self.pool)? else {
                return Ok(None);
            };
            let layout = self.layout(&s, job.is_some())?;
            drop(s);
            if let Some(mut job) = job {
                if !active(&job) {
                    return look_first(self.mount, self.pool, &job).map(|()| None);
                }
                match self.copy(&layout, &mut job, plan.stopped() && !plan.ending())? {
                    End::Finished => continue,
                    End::Later => return Ok(None),
                    End::Cancelled => {}
                }
                if self.ending()? {
                    continue;
                }
                return Ok(None);
            }
            if plan.cancelling && plan.split(&layout) {
                // The part that was being copied had moved already.
                request_cancel(&self.journal, self.pool)?;
                return Ok(None);
            }
            if plan.cancelling {
                self.unprepare(&plan)?;
                self.journal.replace(&plan_path(self.pool), &None::<Plan>)?;
                return Ok(None);
            }
            if plan.stopped() {
                return Ok(None);
            }
            match plan.next(&layout) {
                Next::Done => {
                    self.journal.replace(&plan_path(self.pool), &None::<Plan>)?;
                    return Ok(None);
                }
                Next::Wait => return Ok(None),
                Next::Rest => return Ok(Some(plan)),
                Next::Swap(set) => match self.begin(&plan, set) {
                    Ok(true) => {}
                    Ok(false) => return Ok(None),
                    Err(_) if self.ending()? => {}
                    Err(e) => return Err(e),
                },
            }
        }
    }
}

/// Takes a volume out of an array that doesn't need it.
fn expel(md: &str, dm: &str) -> Result<()> {
    let end = Instant::now() + Duration::from_secs(30);
    while let Some(place) = Place::of(md, dm)? {
        require(Instant::now() < end, "the disk is still in the array")?;
        if !place.has("faulty") && place.slot.is_some() {
            place.write("faulty")?;
        }
        let _ = place.write("remove");
        std::thread::sleep(Duration::from_millis(50));
    }
    Ok(())
}

/// The bad blocks that md noted while neither copy could be read.
fn unreadable(md: &str, set: &ParitySet) -> Result<bool> {
    let dir = md_dir(md)?;
    for slot in 0..set.members.len() {
        let disk = md_slot(&dir, slot)?;
        for list in ["bad_blocks", "unacknowledged_bad_blocks"] {
            if !md_field(&dir, &format!("{disk}/{list}"))?.is_empty() {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

static COPYING: Mutex<BTreeMap<String, i64>> = Mutex::new(BTreeMap::new());

/// Since when a copy keeps this pool busy, for scheduled updates.
struct Copying<'a>(&'a str);

impl<'a> Copying<'a> {
    fn note(j: &Journal, pool: &'a str) -> Result<Self> {
        if let Some(plan) = planned(j, pool)? {
            let mut all = COPYING.lock().map_err(unavailable)?;
            all.insert(pool.to_owned(), plan.started);
        }
        Ok(Self(pool))
    }
}

impl Drop for Copying<'_> {
    fn drop(&mut self) {
        COPYING
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(self.0);
    }
}

/// Whether a scheduled update has waited long enough for this copy, which goes
/// on after the restart.
pub(in super::super::super) fn yields(pool: &str) -> bool {
    let all = COPYING.lock().unwrap_or_else(|e| e.into_inner());
    (all.get(pool)).is_some_and(|since| crate::storage::now() - since >= UPDATE_PATIENCE)
}

fn drive(mount: &IntentMount, pool: &str) -> Result<()> {
    let rest = {
        let _lease = super::super::super::acquire_pool_lease(pool, super::super::super::REPAIR)?;
        let live = Live {
            journal: Journal::pin(mount.clone(), false)?,
            mount,
            pool,
        };
        let _copying = Copying::note(&live.journal, pool)?;
        match live.run() {
            Ok(rest) => rest,
            Err(e) if cohort::ended_by_stop() => return Err(e),
            Err(e) => {
                // Neither is a fault. The next round tries again.
                let waits = e.0 == "storage-state-unavailable" || pending(&e);
                if !waits && planned(&live.journal, pool)?.is_some() {
                    change(&live.journal, pool, |plan| plan.failed = Some(e.1.clone()))?;
                }
                return Err(e);
            }
        }
    };
    let Some(plan) = rest else {
        return Ok(());
    };
    let params = serde_json::json!({
        "pool": pool, "member": plan.source, "target": plan.target, "confirm": plan.confirm
    });
    let kind = "smart-pool-disk-replace";
    let done = backend::run_change(kind, mount, &StateFiles::system(), &params);
    let j = Journal::for_dispatch(mount.clone())?;
    match &done {
        Ok(()) => j.replace(&plan_path(pool), &None::<Plan>)?,
        // Something else was recorded at the same moment. The next round tries again.
        Err(e)
            if e.0 == "storage-state-unavailable" || e.1 == super::super::super::PLAN_CHANGED => {}
        // The repair after a lost disk can need an answer that only the owner has.
        Err(_)
            if absence::known_layout(&j, pool)?
                .is_some_and(|l| l.retired.iter().any(|m| m.records_guid == plan.source)) =>
        {
            j.replace(&plan_path(pool), &None::<Plan>)?
        }
        Err(e) => drop(change(&j, pool, |plan| plan.failed = Some(e.1.clone()))?),
    }
    done
}

pub(in super::super::super) fn spawn(mount: &IntentMount, pool: &str) -> Result<()> {
    let (mount, pool) = (mount.clone(), pool.to_owned());
    std::thread::Builder::new()
        .name("disk-swap".into())
        .spawn(move || {
            if let Err(e) = drive(&mount, &pool) {
                tracing::warn!(pool, %e, "the copy to the new disk stopped");
            }
            super::super::super::readiness::refresh_soon(&mount);
        })
        .map(drop)
        .map_err(unavailable)
}

/// Whether this pool has a plan that can go on now.
pub(super) fn waits(s: &Store, pool: &str, job: Option<&Job>) -> Result<bool> {
    let Some(plan) = planned(&s.journal, pool)? else {
        return Ok(false);
    };
    if let Some(job) = job {
        let mut disks = job.before.members.iter().chain(&job.added);
        // The check after a power cut comes first, and needs the pool for itself.
        let goes_on = (!plan.stopped() || plan.ending() || job.abandoned)
            && !session::interrupted(pool, &job.before.home_id);
        return Ok(adoptable(&s.journal, pool, job)? || active(job) && (goes_on || disks.any(gone)));
    }
    Ok(!plan.stopped()
        && s.pending_job(pool)?.is_none()
        && rebuild::pending(&s.journal, pool)?.is_none()
        && s.verified_layout(pool).is_ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plan(l: &Layout) -> Plan {
        let member = |n: usize| l.members[n].records_guid.clone();
        let params =
            serde_json::json!({"member": member(0), "target": member(3), "confirm": "serial"});
        Plan::new(&params, "digest").unwrap()
    }

    #[test]
    fn the_old_disk_leaves_only_after_every_part_has_moved() {
        let mut l = super::super::tests::fixture(8);
        let plan = plan(&l);
        assert_eq!(plan.next(&l), Next::Swap(&l.parity_sets[0]));
        l.local.missing.insert(plan.source.clone());
        assert!(plan.waiting(&l));
        l.local.missing.clear();
        l.parity_sets[0].members[0].member_guid = plan.target.clone();
        assert_eq!(plan.next(&l), Next::Rest);
        let old = l.members.remove(0);
        assert_eq!(plan.next(&l), Next::Done);
        l.parity_sets[0].members[0].member_guid = plan.source.clone();
        l.retired.push(old);
        assert_eq!(plan.next(&l), Next::Rest);
    }

    #[test]
    fn the_progress_is_read_from_the_right_array() {
        let mdstat = "Personalities : [raid5]
md12 : active raid5 dm-4[3](R) dm-3[2]
      4167936 blocks super 1.2 level 5
      [>....]  recovery =  0.0% (1/2083968) finish=9min speed=0K/sec
      bitmap: 0/1 pages

md1 : active raid5 dm-1[0]
      8 blocks

md2 : active raid5 dm-5[3](R)
      [=>...]  recovery = 12.6% (262144/2083968) finish=9min
";
        let copied = |name| copied_kib(mdstat, name);
        assert_eq!(
            [copied("md12"), copied("md1"), copied("md2")],
            [Some(1), None, Some(262144)]
        );
    }

    #[test]
    fn the_new_disk_leaves_only_while_the_old_one_has_its_slot() {
        let place = |slot, flags: &str| Place {
            root: Default::default(),
            slot,
            flags: flags.split(',').map(str::to_owned).collect(),
        };
        let owner = |new: Option<Place>, old: Option<Place>| owner(new.as_ref(), old.as_ref(), 1);
        let copy = || Some(place(Some(1), "spare,replacement"));
        let done = || Some(place(Some(1), "in_sync,replacement"));
        let good = || Some(place(Some(1), "in_sync,want_replacement"));
        let bad = || Some(place(Some(1), "faulty"));
        for (new, old, expected) in [
            (copy(), good(), Owner::Old),
            (None, good(), Owner::Old),
            (done(), bad(), Owner::New),
            (done(), None, Owner::New),
            (copy(), bad(), Owner::Nobody),
            (None, bad(), Owner::Unknown),
            (None, None, Owner::Unknown),
            (None, Some(place(None, "in_sync")), Owner::Unknown),
        ] {
            assert_eq!(owner(new, old), expected);
        }
    }
}
