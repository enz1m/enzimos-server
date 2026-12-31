//! One active mutation per pool. Persist the exact reviewed input before
//! the first side effect. A command exit status cannot advance the cursor.
//! Every replay first checks the real provider postcondition.
use super::journal::Journal;
use super::records::{digest, encode};
use super::{Folder, Layout, Result, Revision, Store, invalid, nonce, require};
use crate::operation::valid_id;
use enzimos_server_protocol::SmartOperation;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Job {
    pub id: String,
    pub pool: String,
    pub base: Option<Revision>,
    pub layout: Layout,
    pub operation: SmartOperation,
    pub plan_digest: String,
    pub steps: Vec<Step>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Step {
    Reassign {
        folder: String,
        from: u32,
        to: u32,
        name: String,
        principal: String,
    },
    DiscardFast {
        area: String,
        volumes: std::collections::BTreeMap<String, String>,
    },
    Transfer {
        folder: String,
        target: String,
        retained: String,
        until: i64,
        manifest: String,
        bound: u64,
    },
    Reconfigure {
        area: String,
        source: String,
        target: Option<String>,
    },
    KeepSource {
        source: String,
    },
    RetireMember {
        source: String,
    },
    NewArea {
        area: super::Area,
        legs: Vec<super::placement::Leg>,
    },
    NewDisk {
        member: Box<super::Member>,
    },
    Fence {
        folder: String,
    },
    UnmountFolder {
        folder: String,
    },
    UnmountArea {
        area: String,
    },
    CreateFolder {
        name: String,
        area: String,
        folder: String,
    },
    Retain {
        folder: String,
        until: Option<i64>,
        name: String,
    },
    RemoveFolder {
        area: String,
        folder: String,
        subvolume: u64,
    },
    Snapshot {
        created: i64,
        area: String,
        folder: String,
        target: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        automatic: Vec<String>,
    },
    Scrub {
        area: String,
    },
    Extend {
        member: String,
        area: String,
        from: u64,
        to: u64,
    },
    Resize {
        member: String,
        area: String,
        devid: u64,
        from: u64,
        to: u64,
    },
    RetireRecords {
        member: String,
    },
    RemoveGroup {
        member: String,
    },
    Erase {
        member: String,
    },
}

#[derive(Debug, PartialEq, Eq)]
pub enum Observation {
    Before,
    After,
    Ambiguous,
}

pub trait Provider {
    fn observe(&mut self, job: &Job, step: &Step) -> Result<Observation>;
    fn apply(&mut self, store: &mut Store, job: &Job, step: &Step) -> Result<()>;
    fn persist(&mut self, _: &Job, _: &Step) -> Result<()> {
        Ok(())
    }
    /// The pool of this job is deleted.
    fn forget(&mut self, _: &Job) {}
}

#[derive(Debug, Clone, Serialize, Deserialize)]
enum Change {
    Start(Box<Job>),
    Enter(String, usize),
    Verified(String, usize),
    End(String, i64),
    Schedule(u32, i64),
    Cancel(String),
    CancelAdd(String),
    GiveUpArea(String),
    /// A folder or snapshot that could not be added is given up.
    Discard(String),
    Survivors(String, Box<Revision>, Vec<String>),
    LostFast(String),
    Defer(String, i64),
    /// A check failed before its job could start.
    Missed(i64),
    StopRemoval(String),
    AbortTransfer(String),
}

#[derive(Default)]
struct Log {
    active: Option<Job>,
    // A lost stripe can have been extended before the member disappeared.
    lost_targets: std::collections::BTreeMap<(String, String), u64>,
    days: u32,
    anchor: i64,
    last_scrub: Option<i64>,
    failed_scrub: Option<i64>,
    scrub_revision: Option<Revision>,
    cursor: usize,
    entered: bool,
    seen: std::collections::BTreeSet<String>,
    /// Disks whose add was given up. They may carry this pool's partitions.
    given_up: Vec<super::Member>,
}

impl Job {
    pub(super) fn recoverable(&self) -> bool {
        matches!(
            self.operation,
            SmartOperation::SmartPoolGrow
                | SmartOperation::SmartFolderCreate
                | SmartOperation::SmartFolderSnapshot
        )
    }
    /// The last step of a replacement that moved everything beside open folders.
    pub(super) fn only_retires(&self) -> bool {
        self.operation == SmartOperation::SmartPoolDiskReplace
            && matches!(self.steps[..], [Step::RetireMember { .. }])
    }
    pub(super) fn native_replacement(&self) -> bool {
        self.operation == SmartOperation::SmartPoolDiskReplace
            && self.goes_back().is_none()
            && self.steps.iter().any(|s| {
                matches!(
                    s,
                    Step::Reconfigure {
                        target: Some(_),
                        ..
                    }
                )
            })
    }

    /// Only the exact layout with which the copy started can still authorize
    /// existing writers. Opening another home or changing its size stays fenced.
    pub(super) fn permits_sibling(&self, head: Option<&Revision>, area: &str) -> bool {
        self.native_replacement()
            && self.base.is_some()
            && self.base.as_ref() == head
            && self.layout.writer_epoch_for(area).is_some()
            && (!self.moving().contains(area) || super::topology::live(self))
    }

    /// The areas a relocation changes. Empty for any other job.
    pub(super) fn moving(&self) -> std::collections::BTreeSet<String> {
        if let Some((areas, _)) = self.goes_back() {
            return areas;
        }
        self.steps
            .iter()
            .filter_map(|step| match step {
                Step::Reconfigure { area, .. } => Some(area.clone()),
                _ => None,
            })
            .collect()
    }
    pub(super) fn cache_blocks_loss(&self, lost: &str) -> bool {
        self.layout.homes().any(|home| {
            self.layout.home_uses(home, |m| m == lost)
                && self.layout.caches(home).any(|c| {
                    !self
                        .layout
                        .parity_sets
                        .iter()
                        .any(|p| p.fs_uuid == home && p.has_member(lost))
                        || c.mode != super::policy::CacheMode::WriteThrough
                        || !c.exclusively_write_through()
                        || c.cache_members.is_empty()
                        || c.cache_members.iter().any(|id| {
                            id == lost || !self.layout.members.iter().any(|m| m.records_guid == *id)
                        })
                })
        })
    }

    /// A replacement goes on without its source: the other copies are read
    /// instead. An area without copies needs the source until its copy ends.
    pub(super) fn outlives<'a>(&self, mut lost: impl Iterator<Item = &'a str> + Clone) -> bool {
        if self.lost_target(lost.clone()) {
            return true;
        }
        let source = self.steps.iter().find_map(|step| match step {
            Step::Reconfigure { source, .. } => Some(source.as_str()),
            _ => None,
        });
        // Eligibility only. Decide checks the actual native map, Parity
        // sessions and surviving Fast mirror side before changing membership.
        if self.native_replacement()
            && let Some((source, target)) = self.replaced_by()
            && let [other] = lost.clone().collect::<Vec<_>>().as_slice()
            && *other != target
        {
            return !self.cache_blocks_loss(other)
                && self.layout.homes().all(|home| {
                    !self.layout.home_uses(home, |m| m == *other)
                        || ((*other == source && self.moving().contains(home))
                            || self.layout.home_complete(home, |m| {
                                m == *other
                                    || self.layout.retired.iter().any(|r| r.records_guid == m)
                            }))
                });
        }
        self.recoverable()
            || self.operation == SmartOperation::SmartPoolDiskReplace
                && lost.all(|id| Some(id) == source)
                && self.steps.iter().all(|step| {
                    let Step::Reconfigure { area, .. } = step else {
                        return true;
                    };
                    self.layout.areas.iter().any(|a| {
                        &a.fs_uuid == area && a.preset != enzimos_server_protocol::SmartPreset::Fast
                    })
                })
    }
    pub(super) fn degraded_repair(&self) -> bool {
        self.steps.iter().any(|step| {
            let Step::Reconfigure { source, .. } = step else {
                return false;
            };
            self.layout
                .retired
                .iter()
                .any(|m| &m.records_guid == source)
        })
    }

    pub(super) fn interrupted_area(&self) -> Option<&super::Area> {
        if !self.recoverable() {
            return None;
        }
        self.layout.areas.iter().find(|a| {
            a.legs
                .iter()
                .any(|id| self.layout.retired.iter().any(|m| &m.records_guid == id))
                && self.steps.iter().any(|step| match step {
                    Step::Extend { area, .. } | Step::CreateFolder { area, .. } => {
                        area == &a.fs_uuid
                    }
                    _ => false,
                })
        })
    }
    fn follow(&mut self, revision: Revision, keep: &[String]) -> Result<()> {
        let base = self
            .base
            .as_ref()
            .ok_or_else(|| invalid("no interrupted base"))?;
        require(
            revision.pool == self.pool
                && revision.installation == base.installation
                && revision.parent.as_ref() == Some(&base.digest)
                && revision.generation == base.generation + 1,
            "not an immediately succeeding decision",
        )?;
        let members = self.layout.members.iter().map(|m| m.records_guid.as_str());
        let back = self.lost_target(members.filter(|id| !keep.iter().any(|k| k == id)));
        let mut next = self.layout.clone();
        next.members.retain(|m| {
            if keep.contains(&m.records_guid) {
                true
            } else {
                next.retired.push(m.clone());
                false
            }
        });
        require(
            next.members.len() == keep.len() && !keep.is_empty(),
            "unknown survivor",
        )?;
        verify_layout(&revision, &next)?;
        self.steps.retain(|s| match s {
            Step::Extend { member, .. } | Step::Resize { member, .. } => keep.contains(member),
            _ => true,
        });
        if back {
            self.go_back();
        }
        self.base = Some(revision);
        self.layout = next;
        Ok(())
    }
}

impl Log {
    fn apply(&mut self, pool: &str, event: Change) -> Result<()> {
        if let Change::Schedule(days, now) = event {
            require(
                self.active.is_none() && days <= 365 && now > 0,
                "invalid scrub interval",
            )?;
            self.days = days;
            self.anchor = now;
            return Ok(());
        }
        if let Change::Missed(now) = event {
            require(self.active.is_none() && now > 0, "invalid scrub time")?;
            self.scrub_failed(now);
            return Ok(());
        }
        if let Change::Survivors(id, revision, keep) = event {
            let j = self
                .active
                .as_mut()
                .ok_or_else(|| invalid("missing interrupted job"))?;
            let lost = j
                .layout
                .members
                .iter()
                .map(|m| m.records_guid.as_str())
                .filter(|id| !keep.iter().any(|k| k == id));
            require(
                j.id == id && j.pool == pool && j.outlives(lost),
                "wrong recovery job",
            )?;
            j.follow(*revision, &keep)?;
            // Re-observe every surviving absolute target, including steps
            // previously verified on a larger membership.
            self.cursor = 0;
            self.entered = false;
            return Ok(());
        }
        if let Change::StopRemoval(id) = event {
            let j = self
                .active
                .as_mut()
                .ok_or_else(|| invalid("no active removal"))?;
            require(
                j.id == id && self.entered && j.operation == SmartOperation::SmartPoolDiskRemove,
                "not evacuating",
            )?;
            let Some(Step::Reconfigure {
                source,
                target: None,
                ..
            }) = j.steps.get(self.cursor)
            else {
                return Err(invalid("not at removal boundary"));
            };
            let source = source.clone();
            j.steps.truncate(self.cursor);
            j.steps.push(Step::KeepSource { source });
            self.entered = false;
            return Ok(());
        }
        if let Change::Start(j) = event {
            require(
                self.active.is_none()
                    && j.pool == pool
                    && valid_id(&j.id)
                    && self.seen.insert(j.id.clone())
                    && super::records::hash(&j.plan_digest),
                "bad job start",
            )?;
            let base = j.base.as_ref().ok_or_else(|| invalid("missing base"))?;
            require(base.pool == pool, "wrong job pool")?;
            verify_layout(base, &j.layout)?;
            // Starting another job invalidates the old health evidence,
            // including a scrub that was interrupted before completion.
            self.scrub_revision = None;
            self.active = Some(*j);
            self.cursor = 0;
            self.entered = false;
            return Ok(());
        }
        let j = self
            .active
            .as_ref()
            .ok_or_else(|| invalid("no active job"))?;
        match event {
            Change::Enter(id, i)
                if id == j.id && !self.entered && i == self.cursor && i < j.steps.len() =>
            {
                self.entered = true
            }
            Change::Verified(id, i) if id == j.id && self.entered && i == self.cursor => {
                self.cursor += 1;
                self.entered = false;
            }
            Change::End(id, now) if id == j.id && self.cursor == j.steps.len() && !self.entered => {
                if j.operation == SmartOperation::SmartPoolScrub {
                    require(now > 0, "invalid scrub time")?;
                    self.failed_scrub = None;
                    self.last_scrub = Some(now);
                    self.scrub_revision = j.base.clone();
                    self.anchor = now;
                }
                self.active = None
            }
            Change::LostFast(id) if j.id == id => {
                let a = j
                    .interrupted_area()
                    .ok_or_else(|| invalid("no interrupted area"))?;
                require(
                    a.preset == enzimos_server_protocol::SmartPreset::Fast,
                    "not a lost stripe",
                )?;
                for step in &j.steps {
                    if let Step::Extend {
                        area,
                        member,
                        from,
                        to,
                    } = step
                        && area == &a.fs_uuid
                    {
                        require(
                            a.devices.get(member).is_some_and(|d| d.bytes == *from) && to > from,
                            "bad lost target",
                        )?;
                        self.lost_targets
                            .insert((area.clone(), member.clone()), *to);
                    }
                }
                self.active = None;
            }
            Change::Defer(id, now)
                if id == j.id
                    && now > 0
                    && matches!(
                        j.operation,
                        SmartOperation::SmartPoolScrub | SmartOperation::SmartFolderPurgeDeleted
                    ) =>
            {
                if j.operation == SmartOperation::SmartPoolScrub {
                    self.scrub_failed(now);
                }
                // Purge is idempotent. The retained record stays due until
                // a fresh job observes deletion, syncs and commits it.
                self.active = None;
            }
            Change::AbortTransfer(id)
                if id == j.id
                    && j.operation == SmartOperation::SmartFolderPresetSet
                    && self.cursor < j.steps.len() =>
            {
                self.active = None
            }
            Change::GiveUpArea(id)
                if id == j.id
                    && self.entered
                    && self.cursor == 0
                    && j.operation == SmartOperation::SmartPoolAreaCreate
                    && matches!(j.steps.as_slice(), [Step::NewArea { .. }]) =>
            {
                self.active = None
            }
            Change::CancelAdd(id)
                if id == j.id
                    && j.operation == SmartOperation::SmartPoolDiskAdd
                    && self.cursor <= 1 =>
            {
                self.given_up.extend(j.steps.iter().filter_map(|s| match s {
                    Step::NewDisk { member } => Some((**member).clone()),
                    _ => None,
                }));
                self.active = None
            }
            Change::Discard(id) if id == j.id && super::folders::additive(j) => self.active = None,
            Change::Cancel(id) if id == j.id && self.cursor == 0 && !self.entered => {
                self.active = None
            }
            _ => return Err(invalid("invalid job transition")),
        }
        Ok(())
    }
}

pub(super) fn path(pool: &str) -> String {
    format!("pools/{pool}/jobs.log")
}

/// Also safe to call while the pool lock is held.
pub(super) fn any_open(j: &Journal, pool: &str) -> Result<bool> {
    let mut log = Log::default();
    j.read_frames(&path(pool), |e| log.apply(pool, e))?;
    Ok(log.active.is_some()
        || super::cache_replace::on_record(j, pool)?.is_some()
        || super::parity::reshape::pending_job(j, pool)?.is_some())
}

impl Store {
    pub(super) fn lost_target(&self, pool: &str, area: &str, member: &str) -> Result<Option<u64>> {
        Ok(self
            .job_log(pool)?
            .lost_targets
            .get(&(area.into(), member.into()))
            .copied())
    }
    pub(super) fn interrupted_step<'a>(&self, job: &'a Job) -> Result<Option<&'a Step>> {
        let log = self.job_log(&job.pool)?;
        require(log.active.as_ref() == Some(job), "job changed")?;
        Ok(job.steps.get(log.cursor).filter(|_| log.entered))
    }

    fn job_log(&self, pool: &str) -> Result<Log> {
        require(valid_id(pool), "bad pool id")?;
        self.journal.verify_pool(pool)?;
        let mut log = Log::default();
        self.journal.scan(&path(pool), |e| log.apply(pool, e))?;
        Ok(log)
    }
    // Decide is durable before rebasing the interrupted job. Reconstruct
    // this transition from the head after a cut between the two appends.
    pub(super) fn follow_decision(&self, pool: &str) -> Result<()> {
        let Some(j) = self.pending_job(pool)? else {
            return Ok(());
        };
        let h = self.history(pool)?;
        if j.base.as_ref() == h.tip() || h.decided_job(&j) {
            return Ok(());
        }
        let head = h.head.ok_or_else(|| invalid("missing adjudication"))?;
        let lost = j
            .layout
            .members
            .iter()
            .filter(|m| !head.required.contains(m))
            .map(|m| m.records_guid.as_str());
        if !j.outlives(lost) {
            return Ok(());
        }
        let keep = head
            .required
            .iter()
            .map(|m| m.records_guid.clone())
            .collect::<Vec<_>>();
        let mut probe = j.clone();
        if probe.follow(head.revision.clone(), &keep).is_err() {
            // Normal job completion changes the layout, not membership.
            return require(
                head.required == j.layout.members,
                "unexpected membership change",
            );
        }
        if j.native_replacement() {
            super::expand::confirmed()?;
        }
        let mut log = self.job_log(pool)?;
        self.record_job(
            pool,
            &mut log,
            Change::Survivors(j.id, Box::new(head.revision), keep),
        )
    }
    pub fn pending_job(&self, pool: &str) -> Result<Option<Job>> {
        Ok(self.job_log(pool)?.active)
    }
    fn record_job(&self, pool: &str, log: &mut Log, event: Change) -> Result<()> {
        log.apply(pool, event.clone())?;
        self.journal.append(&path(pool), &event)
    }

    pub(super) fn begin_job(
        &mut self,
        base: &Revision,
        layout: &Layout,
        operation: SmartOperation,
        review: &str,
        steps: Vec<Step>,
    ) -> Result<Job> {
        self.journal.admit()?;
        let pool = &base.pool;
        let h = self.history(pool)?;
        require(
            h.tip() == Some(base) && !h.destroyed && h.settled(),
            "stale job",
        )?;
        let j = Job {
            id: nonce()?,
            pool: pool.clone(),
            base: Some(base.clone()),
            layout: layout.clone(),
            operation,
            plan_digest: review.into(),
            steps,
        };
        let mut log = self.job_log(pool)?;
        self.record_job(pool, &mut log, Change::Start(Box::new(j.clone())))?;
        Ok(j)
    }

    pub(super) fn retire_lost_fast_job(&self, j: &Job) -> Result<()> {
        let mut log = self.job_log(&j.pool)?;
        self.record_job(&j.pool, &mut log, Change::LostFast(j.id.clone()))
    }
    pub(super) fn defer_maintenance(&mut self, j: &Job) -> Result<()> {
        // Abort an undecided prepare using normal replay. Never infer
        // completion from the absence of the removed subvolume.
        if self.history(&j.pool)?.preparing() {
            self.assemble(&j.pool, &[])?;
        }
        let h = self.history(&j.pool)?;
        let base = j
            .base
            .as_ref()
            .ok_or_else(|| invalid("missing maintenance base"))?;
        let purge_decided =
            if j.operation == SmartOperation::SmartFolderPurgeDeleted && h.tip() != Some(base) {
                let hash = digest(&encode(&super::folders::changed(j, None)?)?);
                h.tip().is_some_and(|r| {
                    r.parent.as_ref() == Some(&base.digest)
                        && r.generation == base.generation + 1
                        && r.digest == hash
                })
            } else {
                false
            };
        require(
            !h.destroyed && (purge_decided || (h.settled() && h.tip() == Some(base))),
            "finish the pending decision",
        )?;
        let mut log = self.job_log(&j.pool)?;
        self.record_job(
            &j.pool,
            &mut log,
            Change::Defer(j.id.clone(), crate::storage::now()),
        )
    }

    pub(super) fn disk_jobs(&self, pool: &str) -> Result<(Option<Job>, Vec<super::Member>)> {
        let log = self.job_log(pool)?;
        Ok((log.active, log.given_up))
    }

    /// The area is published only by Decide. Never finish a partial format
    /// on restart, or wait for a missing disk to undo an unpublished addition.
    pub(super) fn give_up_area(&mut self, pool: &str) -> Result<bool> {
        self.abandon_unpublished_area(pool, crate::update::automation_ready)
    }

    fn abandon_unpublished_area(
        &mut self,
        pool: &str,
        confirmed: impl FnOnce() -> bool,
    ) -> Result<bool> {
        let mut log = self.job_log(pool)?;
        let Some(j) = log
            .active
            .take()
            .filter(|j| j.operation == SmartOperation::SmartPoolAreaCreate)
        else {
            return Ok(false);
        };
        let [Step::NewArea { area, legs }] = j.steps.as_slice() else {
            return Err(invalid("unexpected area job"));
        };
        if self.history(pool)?.preparing() {
            self.assemble(pool, &[])?;
        }
        let h = self.history(pool)?;
        if h.tip() != j.base.as_ref() {
            return Ok(false);
        }
        require(
            h.settled()
                && !h.destroyed
                && super::records::guid(&area.fs_uuid)
                && !j.layout.homes().any(|a| a == area.fs_uuid)
                && area.legs.iter().eq(legs.iter().map(|l| &l.member)),
            "area reservation changed",
        )?;
        let event = if log.entered {
            // Previous readers reject this event. During a trial boot leave
            // the job intact for automatic rollback. Share refresh retries.
            require(confirmed(), "waiting for boot confirmation")?;
            Change::GiveUpArea(j.id.clone())
        } else if log.cursor == 0 {
            Change::Cancel(j.id.clone())
        } else {
            Change::End(j.id.clone(), crate::storage::now())
        };
        log.active = Some(j.clone());
        self.record_job(pool, &mut log, event)?;
        // A crash from here can cost unused space but never replays mkfs.
        if let Err(e) = self.reclaim_area(&j, area) {
            tracing::warn!(pool, area = %area.fs_uuid, %e, "unused space left reserved");
        }
        Ok(true)
    }

    // A disk add never writes existing pool data. Until Decide, abort
    // any prepared slots through normal journal replay and release only
    // the local reservation. Never retry erase or adopt partial media.
    pub fn rollback_enrollment(&mut self, pool: &str) -> Result<()> {
        let Some(job) = self.pending_job(pool)? else {
            return Ok(());
        };
        if job.operation != SmartOperation::SmartPoolDiskAdd
            || self.history(pool)?.tip() != job.base.as_ref()
        {
            return Ok(());
        }
        if self.history(pool)?.preparing() {
            self.assemble(pool, &[])?;
        }
        let h = self.history(pool)?;
        let [Step::NewDisk { member }] = job.steps.as_slice() else {
            return Err(invalid("invalid disk enrollment"));
        };
        require(
            h.settled()
                && !h.destroyed
                && h.tip() == job.base.as_ref()
                && !job
                    .layout
                    .members
                    .iter()
                    .any(|m| m.disk.id == member.disk.id),
            "candidate already enrolled",
        )?;
        let mut log = self.job_log(pool)?;
        super::crypto::close_cancelled(member)?;
        self.record_job(pool, &mut log, Change::CancelAdd(job.id))
    }

    // This predicate is shared by status and reviewed job control. Never run
    // conversion or another write as part of computing an available action.
    pub(super) fn stopped_action(&self, job: &Job) -> Result<&'static str> {
        let h = self.history(&job.pool)?;
        let log = self.job_log(&job.pool)?;
        require(log.active.as_ref() == Some(job), "job changed")?;
        if h.destroyed {
            require(
                job.operation == SmartOperation::SmartPoolDestroy,
                "invalid tombstone",
            )?;
            return Ok("resume");
        }
        if job.operation == SmartOperation::SmartPoolDestroy {
            return Ok("cancel");
        }
        let absent = h.head.iter().flat_map(|head| head.absent());
        let absent = absent.map(|m| m.records_guid.as_str()).collect::<Vec<_>>();
        let lost = self.check_loss(&job.pool).is_err() || !absent.is_empty();
        let undecided = job.base.as_ref() == h.tip();
        let new_disk = job.lost_target(absent.iter().copied());
        if lost
            && job.outlives(absent.iter().copied())
            && (undecided || job.recoverable() && h.decided_job(job))
            && (!new_disk || super::go_back::check(&self.journal, job).is_ok())
        {
            return Ok("adjudicate");
        }
        if job.base.as_ref() == h.tip() && h.settled() {
            match job.operation {
                SmartOperation::SmartPoolDiskRemove
                    if log.entered
                        && !lost
                        && super::topology::verify_stop(job, log.cursor).is_ok() =>
                {
                    return Ok("cancel");
                }
                SmartOperation::SmartPoolDiskAdd => return Ok("cancel"),
                SmartOperation::SmartFolderPresetSet if !lost && log.cursor < job.steps.len() => {
                    return Ok("cancel");
                }
                SmartOperation::SmartPoolScrub | SmartOperation::SmartFolderPurgeDeleted
                    if lost =>
                {
                    return Ok("cancel");
                }
                _ => {}
            }
        }
        Ok(if lost { "inspect" } else { "resume" })
    }

    pub fn cancel_job(&mut self, pool: &str, id: &str) -> Result<()> {
        let mut log = self.job_log(pool)?;
        require(
            !self.history(pool)?.destroyed,
            "destruction is irreversible",
        )?;
        if let Some(job) = &log.active
            && job.id == id
            && matches!(
                job.operation,
                SmartOperation::SmartPoolScrub | SmartOperation::SmartFolderPurgeDeleted
            )
            && (log.entered || log.cursor > 0)
        {
            return self.defer_maintenance(job);
        }
        if let Some(j) = &log.active
            && j.id == id
            && j.operation == SmartOperation::SmartPoolDiskRemove
            && log.entered
        {
            require(
                self.history(pool)?.tip() == j.base.as_ref() && self.history(pool)?.settled(),
                "decision in progress",
            )?;
            super::topology::verify_stop(j, log.cursor)?;
            self.record_job(pool, &mut log, Change::StopRemoval(id.into()))?;
            return self.resume_linux(pool);
        }
        if let Some(j) = &log.active
            && j.id == id
            && j.operation == SmartOperation::SmartFolderPresetSet
            && (log.entered || log.cursor > 0)
        {
            require(
                log.cursor < j.steps.len()
                    && matches!(self.reconcile(pool)?,super::Assembly::Fenced(ref active) if active==id)
                    && self.history(pool)?.tip() == j.base.as_ref(),
                "conversion already switched",
            )?;
            self.activate(pool, false)?;
            super::conversion::abort(j)?;
            return self.record_job(pool, &mut log, Change::AbortTransfer(id.into()));
        }
        if let Some(job) = &log.active
            && job.operation == SmartOperation::SmartPoolDiskAdd
            && job.id == id
        {
            require(
                self.history(pool)?.tip() == job.base.as_ref(),
                "finish decided enrollment",
            )?;
            return self.rollback_enrollment(pool);
        }
        self.record_job(pool, &mut log, Change::Cancel(id.into()))
    }

    /// Keep publication fenced until the final record change has also
    /// committed. Replay a step only from a proved precondition.
    pub(super) fn execute(&mut self, job: &Job, provider: &mut impl Provider) -> Result<()> {
        let pool = &job.pool;
        let mut log = self.job_log(pool)?;
        require(log.active.as_ref() == Some(job), "job changed")?;
        let h = self.history(pool)?;
        require(
            h.tip() == job.base.as_ref()
                && h.settled()
                && h.destroyed == (job.operation == SmartOperation::SmartPoolDestroy),
            "unexpected pool decision",
        )?;
        while let Some(step) = job.steps.get(log.cursor) {
            let i = log.cursor;
            if !log.entered {
                self.record_job(pool, &mut log, Change::Enter(job.id.clone(), i))?;
            }
            super::boundary("enter", i as u64);
            if matches!(step, Step::Extend { .. } | Step::CreateFolder { .. }) {
                super::pause("enter");
            }
            if matches!(step, Step::NewDisk { .. }) {
                super::failpoint("add")?;
            }
            if job.recoverable() {
                self.check_loss(pool)?;
            }
            let mut applied = false;
            match provider.observe(job, step)? {
                Observation::After => (),
                Observation::Before => {
                    provider.apply(self, job, step)?;
                    applied = true;
                    require(
                        provider.observe(job, step)? == Observation::After,
                        "job postcondition failed",
                    )?;
                }
                Observation::Ambiguous => return Err(invalid("job needs an owner decision")),
            }
            if job.recoverable() {
                self.check_loss(pool)?;
            }
            super::boundary("visible", i as u64);
            provider.persist(job, step)?;
            if applied {
                super::boundary("applied", i as u64);
            } else {
                super::boundary("persisted", i as u64);
            }
            self.record_job(pool, &mut log, Change::Verified(job.id.clone(), i))?;
            super::boundary("verified", i as u64);
        }
        Ok(())
    }

    /// Give up an addition whose decision was never recorded, however far it
    /// got. The caller removes what it left on disk.
    pub(super) fn discard_job(&mut self, job: &Job) -> Result<()> {
        let mut log = self.job_log(&job.pool)?;
        self.record_job(&job.pool, &mut log, Change::Discard(job.id.clone()))
    }

    pub(super) fn end_job(&mut self, job: &Job) -> Result<()> {
        let mut log = self.job_log(&job.pool)?;
        self.record_job(
            &job.pool,
            &mut log,
            Change::End(job.id.clone(), crate::storage::now()),
        )
    }
}

pub(super) fn verify_layout(base: &Revision, layout: &Layout) -> Result<()> {
    layout.validate(&base.installation)?;
    require(
        digest(&encode(layout)?) == base.digest,
        "layout differs from reviewed revision",
    )
}

impl Store {
    /// Start a complete scrub, including metadata and system chunks.
    pub fn schedule_scrub(
        &mut self,
        base: &Revision,
        layout: &Layout,
        review: &str,
    ) -> Result<Job> {
        verify_layout(base, layout)?;
        self.begin_job(
            base,
            layout,
            SmartOperation::SmartPoolScrub,
            review,
            layout
                .areas
                .iter()
                .filter(|a| !layout.home_given_up(&a.fs_uuid))
                .map(|a| Step::Scrub {
                    area: a.fs_uuid.clone(),
                })
                .collect(),
        )
    }

    pub(super) fn scrub_due(&self, pool: &str, now: i64) -> Result<bool> {
        Ok(self.job_log(pool)?.due().is_some_and(|t| t <= now))
    }

    pub(super) fn scrub_missed(&self, pool: &str, now: i64) -> Result<()> {
        let mut log = self.job_log(pool)?;
        if log.active.is_some() {
            return Ok(());
        }
        self.record_job(pool, &mut log, Change::Missed(now))
    }

    pub fn run_scrub(&mut self, job: &Job, provider: &mut impl Provider) -> Result<()> {
        require(
            job.operation == SmartOperation::SmartPoolScrub,
            "wrong job kind",
        )?;
        self.execute(job, provider)?;
        self.end_job(job)
    }

    /// The caller reviews the enrolled identities, all dependent folders
    /// and the contents of every disk before approving destruction.
    pub fn schedule_destroy(
        &mut self,
        base: &Revision,
        layout: &Layout,
        review: &str,
        typed_name: &str,
    ) -> Result<Job> {
        verify_layout(base, layout)?;
        require(layout.name == typed_name, "pool confirmation differs")?;
        let mut steps = Vec::new();
        for f in layout.folders.iter().filter(|f| f.retained_until.is_none()) {
            steps.push(Step::Fence {
                folder: f.id.clone(),
            });
        }
        for f in layout.folders.iter().filter(|f| f.retained_until.is_none()) {
            steps.push(Step::UnmountFolder {
                folder: f.id.clone(),
            });
        }
        let areas = layout.areas.iter().map(|a| &a.fs_uuid);
        let parity = layout.parity_sets.iter().map(|p| &p.fs_uuid);
        let mirrors = layout.fast_mirrors.iter().map(|m| &m.fs_uuid);
        for area in areas.chain(parity).chain(mirrors) {
            steps.push(Step::UnmountArea { area: area.clone() });
        }
        for m in &layout.members {
            steps.push(Step::RetireRecords {
                member: m.records_guid.clone(),
            });
        }
        for m in &layout.members {
            steps.push(Step::RemoveGroup {
                member: m.records_guid.clone(),
            });
        }
        for m in &layout.members {
            steps.push(Step::Erase {
                member: m.records_guid.clone(),
            });
        }
        self.begin_job(
            base,
            layout,
            SmartOperation::SmartPoolDestroy,
            review,
            steps,
        )
    }

    fn left_out(job: &Job) -> String {
        format!("pools/{}/left-out-{}", job.pool, job.id)
    }

    /// Serial numbers of the disks a finished destruction could not erase.
    pub(super) fn not_erased(&self, job: &Job) -> Result<Vec<String>> {
        let path = Self::left_out(job);
        if self.journal.exists(&path)? {
            self.journal.single(&path)
        } else {
            Ok(vec![])
        }
    }

    pub(super) fn leave_out(&self, job: &Job, m: &super::Member) -> Result<()> {
        let mut serials = self.not_erased(job)?;
        if !serials.contains(&m.disk.serial) {
            serials.push(m.disk.serial.clone());
        }
        self.journal.replace(&Self::left_out(job), &serials)
    }

    pub fn run_destroy(&mut self, job: &Job, provider: &mut impl Provider) -> Result<()> {
        require(
            job.operation == SmartOperation::SmartPoolDestroy
                && self.pending_job(&job.pool)?.as_ref() == Some(job),
            "wrong destroy job",
        )?;
        let base = job
            .base
            .as_ref()
            .ok_or_else(|| invalid("missing destroy revision"))?;
        if !self.history(&job.pool)?.destroyed {
            super::failpoint("destroy-intent")?;
            self.tombstone_for_job(base, &job.plan_digest)?;
        }
        super::workloads::unwant(&self.journal, &job.pool, &job.layout)?;
        self.execute(job, provider)?;
        provider.forget(job);
        super::crypto::forget(&job.pool);
        let mut ledger = self.admission_ledger()?;
        ledger.release_pool(&job.pool);
        self.save_admission_ledger(&ledger)?;
        self.end_job(job)
    }
}

/// Removes the places where a deleted pool's folders were, so that a new pool
/// can have its name. Leaves anything mounted or holding files. The places are
/// immutable, because files must never land in one that isn't mounted.
pub(super) fn remove_empty_folders(root: &str, pool: &str) {
    let remove = || -> std::io::Result<()> {
        let mounts = std::fs::read_to_string("/proc/self/mountinfo")?;
        let plain = |path: &std::path::Path| {
            Ok::<_, std::io::Error>(
                std::fs::symlink_metadata(path)?.is_dir()
                    && !super::ssd_tier::mountpoint_present_in_mountinfo(
                        &mounts,
                        &path.to_string_lossy(),
                    ),
            )
        };
        let path = std::path::Path::new(root).join(pool);
        if !plain(&path)? {
            return Err(std::io::Error::other("not an ordinary folder"));
        }
        for entry in std::fs::read_dir(&path)? {
            let folder = entry?.path();
            if !plain(&folder)? {
                continue;
            }
            let name = folder.to_string_lossy();
            let _ = super::linux::command("chattr", &["-i", &name]);
            if let Err(e) = std::fs::remove_dir(&folder) {
                tracing::warn!(pool, folder = %name, %e, "a deleted pool's folder stays");
                if let Err(e) = super::linux::command("chattr", &["+i", &name]) {
                    tracing::warn!(pool, folder = %name, %e, "folder stays writable");
                }
            }
        }
        std::fs::remove_dir(&path)
    };
    if let Err(e) = remove()
        && e.kind() != std::io::ErrorKind::NotFound
    {
        tracing::warn!(pool, %e, "a deleted pool's name stays in use");
    }
}

#[test]
fn a_deleted_pool_leaves_no_empty_folders() {
    let root = tempfile::tempdir().unwrap();
    let dir = |path: &str| root.path().join(path);
    for path in [
        "gone/docs",
        "gone/photos",
        "kept/docs",
        "kept/empty",
        "other/docs",
    ] {
        std::fs::create_dir_all(dir(path)).unwrap();
    }
    std::fs::write(dir("kept/docs/file"), "x").unwrap();
    std::os::unix::fs::symlink(dir("other"), dir("linked")).unwrap();
    for pool in ["gone", "kept", "linked"] {
        remove_empty_folders(root.path().to_str().unwrap(), pool);
    }
    assert!(!dir("gone").exists() && !dir("kept/empty").exists());
    assert!(dir("kept/docs/file").exists() && dir("other/docs").exists());
}

type Unseen = Vec<(Revision, Box<Layout>)>;

impl Log {
    fn scrub_failed(&mut self, now: i64) {
        self.scrub_revision = None;
        self.failed_scrub = Some(now);
        self.anchor = now;
    }

    fn due(&self) -> Option<i64> {
        (self.days > 0).then(|| self.anchor.saturating_add(i64::from(self.days) * 86400))
    }
}
impl Store {
    pub(super) fn scrub_verified(&self, revision: &Revision) -> Result<bool> {
        Ok(self.job_log(&revision.pool)?.scrub_revision.as_ref() == Some(revision))
    }
    pub(super) fn remember_manual_check(&self, pool: &str) -> Result<()> {
        let previous = self.job_log(pool)?.last_scrub;
        self.journal
            .replace(&super::pool_check::manual_check(pool), &previous)
    }

    pub(super) fn schedule(&self, pool: &str) -> Result<serde_json::Value> {
        let log = self.job_log(pool)?;
        let interrupted = !super::pool_busy(pool)
            && self
                .journal
                .single::<Option<i64>>(&super::pool_check::manual_check(pool))
                .is_ok_and(|previous| previous == log.last_scrub);
        Ok(serde_json::json!({
            "days": log.days,
            "lastCompleted": log.last_scrub,
            "failedAt": log.failed_scrub,
            "next": log.due(),
            "interrupted": interrupted,
        }))
    }
    pub(super) fn set_schedule(&self, pool: &str, days: u32, now: i64) -> Result<()> {
        let mut log = self.job_log(pool)?;
        self.record_job(pool, &mut log, Change::Schedule(days, now))
    }
    /// Returns the pools that are due for a check, those whose files are to be
    /// looked through, and whether the other maintenance went through.
    pub(super) fn maintenance(&mut self, now: i64) -> Result<(Vec<String>, Unseen, Result<()>)> {
        super::readiness::refresh_history();
        let mut due = Vec::new();
        let mut unseen = Vec::new();
        let mut result = Ok(());
        for id in self.enrolled_pools()? {
            // A change under a running check would leave saving paused.
            if super::pool_busy(&id) {
                continue;
            }
            let done = self.tick(&id, now, &mut unseen);
            if let Some(e) = super::news(&id, "maintenance", &done) {
                tracing::warn!(%id,%e,"pool maintenance deferred");
            }
            match done {
                Ok(true) => due.push(id),
                Ok(false) => {}
                Err(e) => result = Err(e),
            }
        }
        Ok((due, unseen, result))
    }
    /// The folders whose time in Recently deleted is over. The clock may have been
    /// wrong when it was deleted, so the days also count from when it was
    /// first known to be right.
    fn expired<'a>(&self, pool: &str, layout: &'a Layout, now: i64) -> Result<Vec<&'a Folder>> {
        if !clock_synchronized() {
            return Ok(Vec::new());
        }
        let path = format!("pools/{pool}/deleted-since");
        let known: BTreeMap<String, (i64, i64)> = if self.journal.exists(&path)? {
            self.journal.single(&path)?
        } else {
            BTreeMap::new()
        };
        let since = deleted_since(&known, layout, now);
        if since != known {
            self.journal.replace(&path, &since)?;
        }
        let due = |f: &&Folder| {
            since
                .get(&f.id)
                .is_some_and(|(until, seen)| *until.max(&(seen + 7 * 86400)) <= now)
        };
        let there = |f: &&Folder| !layout.home_given_up(&f.area);
        Ok(layout.folders.iter().filter(due).filter(there).collect())
    }
    /// Whether a check is due.
    fn tick(&mut self, id: &str, now: i64, unseen: &mut Unseen) -> Result<bool> {
        let log = self.job_log(id)?;
        if let Some(j) = log.active {
            if matches!(
                j.operation,
                SmartOperation::SmartPoolScrub | SmartOperation::SmartFolderPurgeDeleted
            ) {
                self.resume_linux(id)?;
            }
            return Ok(false);
        }
        let h = self.history(id)?;
        if h.destroyed || !h.settled() || h.tip().is_none() {
            return Ok(false);
        }
        if log.due().is_none_or(|t| t > now)
            && !super::folders::waiting(&self.journal, id)?
            && let Some(layout) = super::absence::known_layout(&self.journal, id)?
            && layout.has_active_writers()
            && layout.folders.iter().all(|f| f.retained_until.is_none())
        {
            return Ok(false);
        }
        let layout = self.verified_layout(id)?;
        if super::parity::rebuild::current(&self.journal, id, &layout)?.is_some()
            || super::parity::reshape::pending_job(&self.journal, id)?.is_some()
            || super::disk_move::open_job(self, id)?.is_some()
        {
            return Ok(false);
        }
        let editable = layout.has_active_writers();
        if editable && super::writers::cohort::Cohort::lookup_all(id).is_empty() {
            // A check would keep editing from being restored after a restart.
            return Ok(false);
        }
        super::activation::writable(id, &layout)?;
        if super::folders::waiting(&self.journal, id)? && !self.has_active_job(id)? {
            self.journal.still()?;
            super::folders::put_back(&self.journal, id, &layout)?;
        }
        let base = h.tip().ok_or_else(|| invalid("missing head"))?;
        // An unfinished change resumes only from the records it started with.
        let expired = if self.has_active_job(id)? {
            Vec::new()
        } else {
            self.expired(id, &layout, now)?
        };
        for f in expired {
            let plan = serde_json::json!({"params":{"folder":f.id,"confirm":f.name}});
            match self.record_folder(base, &layout, "smart-folder-purge-deleted", &plan) {
                Ok(()) => return self.advance_live(base).map(|()| false),
                // The home may need the check below before it can be changed.
                Err(e) => tracing::warn!(folder = %f.id, %e, "deleted folder not removed yet"),
            }
        }
        if log.due().is_some_and(|t| t <= now) {
            return Ok(true);
        }
        if !editable && self.recent_scan(id, &layout, now).is_none() {
            unseen.push((base.clone(), layout));
        }
        Ok(false)
    }
}

/// Each deleted folder with its end date and the time it was first seen.
fn deleted_since(
    known: &BTreeMap<String, (i64, i64)>,
    layout: &Layout,
    now: i64,
) -> BTreeMap<String, (i64, i64)> {
    layout
        .folders
        .iter()
        .filter_map(|f| {
            let until = f.retained_until?;
            let before = known.get(&f.id).filter(|(end, _)| *end == until);
            Some((f.id.clone(), (until, before.map_or(now, |(_, seen)| *seen))))
        })
        .collect()
}

/// Like systemd, which ignores STA_UNSYNC because time services also set it to
/// keep the kernel away from the hardware clock.
#[allow(unsafe_code, reason = "adjtimex only fills a plain struct")]
pub(super) fn clock_synchronized() -> bool {
    let mut state: libc::timex = unsafe { std::mem::zeroed() };
    (unsafe { libc::adjtimex(&mut state) }) >= 0 && state.maxerror < 16_000_000
}

#[test]
fn interrupted_area_waits_for_confirmation_and_leaves_the_base_unchanged() {
    use super::tests::{create, setup};
    let (dir, mut s, pool, layout, disks, _files) = setup();
    let base = create(&mut s, &pool, &layout, &disks).unwrap();
    let mut area = layout.areas[0].clone();
    area.fs_uuid = "20000000-0000-0000-0000-000000000002".into();
    area.devices.clear();
    let legs = area
        .legs
        .iter()
        .map(|member| super::placement::Leg {
            member: member.clone(),
            extents: 128,
        })
        .collect();
    let job = s
        .begin_job(
            &base,
            &layout,
            SmartOperation::SmartPoolAreaCreate,
            &digest(b"area"),
            vec![Step::NewArea { area, legs }],
        )
        .unwrap();
    let mut log = s.job_log(&pool).unwrap();
    s.record_job(&pool, &mut log, Change::Enter(job.id, 0))
        .unwrap();
    assert!(s.abandon_unpublished_area(&pool, || false).is_err());
    assert!(s.pending_job(&pool).unwrap().is_some());
    assert!(s.abandon_unpublished_area(&pool, || true).unwrap());
    drop(s);
    let s = Store::fixture(dir.path(), false).unwrap();
    assert!(s.pending_job(&pool).unwrap().is_none());
    assert_eq!(s.history(&pool).unwrap().tip(), Some(&base));
}
