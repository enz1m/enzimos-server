//! Durable system-side authority. Hold the verified subvolume open and
//! address files through its descriptor, even if a mount is detached.
//! The lock covers inspection, media reads, the decision and finish.
use super::records::{decode, digest, encode, guid};
use super::{Result, invalid, nonce, require, unavailable};
use serde::{Serialize, de::DeserializeOwned};
use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{DirBuilderExt, FileExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

const MOUNT: &str = "/var/lib/enzimos-server-storage";
const GROUP_TMP: &str = ".smart-write-";
const RESERVE: u64 = 64 << 20;
// A job carries the verified layout plus its bounded action list.
const LIMIT: usize = 12 << 20;
/// How long a read waits for the lock to note something.
const DECIDES: std::time::Duration = std::time::Duration::from_secs(5);

/// Trusted installation metadata supplied by provisioning, never from p1.
#[derive(Clone, Debug)]
pub struct IntentMount {
    pub filesystem_uuid: String,
    pub subvolume_id: u64,
}

/// Counts changes to storage state, including attempts that failed halfway.
static CHANGES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

pub(super) fn changes() -> u64 {
    CHANGES.load(std::sync::atomic::Ordering::SeqCst)
}

pub(super) fn uuid_bytes(uuid: &str) -> Result<[u8; 16]> {
    u128::from_str_radix(&uuid.replace('-', ""), 16)
        .map(u128::to_be_bytes)
        .map_err(unavailable)
}

static WRITING: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Whether a record is being replaced. A read can find it old or new.
pub(super) fn writing() -> bool {
    WRITING.load(std::sync::atomic::Ordering::SeqCst) > 0
}

struct Change;
impl Change {
    fn begin() -> Self {
        WRITING.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        super::look::changed();
        Self
    }
}
impl Drop for Change {
    fn drop(&mut self) {
        CHANGES.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        WRITING.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
        super::super::error_time::changed();
    }
}

fn matches_mount(text: &str, id: &str, subvolume: u64, rescue: bool) -> bool {
    text.lines().any(|line| {
        let Some((before, after)) = line.split_once(" - ") else {
            return false;
        };
        let fields: Vec<_> = before.split_whitespace().collect();
        let fs: Vec<_> = after.split_whitespace().collect();
        fields.len() >= 6
            && fields[0] == id
            && fields[3] == "/@storage-intents"
            && fields[4] == MOUNT
            && fields[5]
                .split(',')
                .any(|v| v == if rescue { "ro" } else { "rw" })
            && fs.len() == 3
            && fs[0] == "btrfs"
            && fs[2]
                .split(',')
                .any(|s| s == format!("subvolid={subvolume}"))
    })
}

/// Acknowledgement requires both the log fsync and atomic checkpoint.
/// A valid prefix alone does not establish that it is the entire history.
#[derive(Serialize, serde::Deserialize, PartialEq, Eq)]
struct Checkpoint {
    generation: u64,
    length: u64,
    chain: String,
}

impl Checkpoint {
    fn initial(name: &str) -> Self {
        Self {
            generation: 0,
            length: 0,
            chain: digest(name.as_bytes()),
        }
    }

    fn extend(&mut self, frame: &[u8]) -> Result<()> {
        self.generation = self
            .generation
            .checked_add(1)
            .ok_or_else(|| invalid("log exhausted"))?;
        self.length = self
            .length
            .checked_add(frame.len() as u64)
            .ok_or_else(|| invalid("log too large"))?;
        self.chain = digest(&[self.chain.as_bytes(), frame].concat());
        Ok(())
    }
}

pub(super) struct Journal {
    root: File,
    staging: Option<String>,
    mount: Option<IntentMount>,
    pub(super) review: bool,
    pub(super) rescue: bool,
    away: bool,
    // Released after the lock on `root`.
    turn: Option<super::writers::priority::Turn<'static>>,
    quiet: std::sync::OnceLock<super::writers::permits::Quiet>,
    /// Edits go on until the first change.
    late: bool,
    /// The saves of all pools wait, so no disk may keep this waiting for long.
    pub(super) prompt: bool,
    /// How long the checks of `ask` may take, unless the last one took longer.
    pub(super) answer_in: std::time::Duration,
    silent: std::sync::OnceLock<String>,
    /// Reads go on without the lock until `settle`.
    look: Option<super::look::Look>,
}

impl Drop for Journal {
    fn drop(&mut self) {
        self.note_change();
        if let Some(stage) = self.staging.take() {
            let _ = self.remove_stage(&stage);
        } else {
            #[cfg(test)]
            // A parallel test can fork just before a fixture restart. Its child
            // keeps the lock until exec unless the fixture owner unlocks it.
            // Staging journals share the descriptor and must leave the lock alone.
            if self.mount.is_none() {
                self.root.unlock().expect("unlock fixture journal");
            }
        }
    }
}

impl Journal {
    #[track_caller]
    pub fn open(mount: IntentMount) -> Result<Self> {
        Self::open_mode(mount, false)
    }

    #[track_caller]
    pub(super) fn open_mode(mount: IntentMount, rescue: bool) -> Result<Self> {
        let mut journal = Self::take(mount, rescue, std::time::Duration::from_secs(20))?;
        journal.hush(std::time::Duration::from_secs(10))?;
        Ok(journal)
    }

    /// Edits wait until this journal is closed. They do not take its lock.
    pub(super) fn hush(&mut self, limit: std::time::Duration) -> Result<()> {
        super::look::let_reads_end();
        self.quiet = super::writers::permits::quiet(limit)?.into();
        Ok(())
    }

    /// Edits go on until `hush`, so that they wait no longer than needed.
    pub(super) fn before_hush(mount: IntentMount) -> Result<Self> {
        Self::take(mount, false, std::time::Duration::from_secs(20))
    }

    /// For work that seldom changes anything. Reading can take long while people
    /// save, so edits wait only from the first change on. Nobody else can change
    /// the records meanwhile.
    #[track_caller]
    pub(super) fn until_change(mount: IntentMount) -> Result<Self> {
        let mut journal = Self::take(mount, false, std::time::Duration::from_secs(20))?;
        journal.late = true;
        Ok(journal)
    }

    /// Has to run before a change of anything that edits depend on. Writing a
    /// record does it too.
    pub(super) fn still(&self) -> Result<()> {
        self.held()?;
        if self.late && self.quiet.get().is_none() {
            super::look::let_reads_end();
            let quiet = super::writers::permits::quiet(std::time::Duration::from_secs(10))?;
            let _ = self.quiet.set(quiet);
        }
        Ok(())
    }

    pub(super) fn edits_go_on(&self) -> bool {
        self.late && self.quiet.get().is_none()
    }

    /// For a write of one record that says nothing about who may edit what.
    /// The waiting edits go on at once, and the full check follows.
    pub(super) fn quietly(&self, write: impl FnOnce(&Self) -> Result<()>) -> Result<()> {
        let before = changes();
        write(self)?;
        if let Some(quiet) = self.quiet.get() {
            quiet.accept(before);
        }
        Ok(())
    }

    /// Dispatch and shutdown can wait here before taking any gate or home
    /// mutex. Short status reads must not
    /// abort an in-progress client upload. Recheck the mount after waiting.
    #[track_caller]
    pub(super) fn for_dispatch(mount: IntentMount) -> Result<Self> {
        Self::open_mode(mount, false)
    }

    /// For the checks of open permits. Edits may be waiting for them, so they
    /// go ahead of everyone else in line.
    #[track_caller]
    pub(super) fn for_permits(mount: IntentMount, first: bool) -> Result<Self> {
        let mut journal = Self::take_turn(mount, false, std::time::Duration::from_secs(20), first)?;
        journal.prompt = true;
        Ok(journal)
    }

    /// How long to wait for a disk that others have to wait for as well.
    pub(super) fn patience(&self) -> std::time::Duration {
        use super::media::{AWAKE, PROMPT};
        if self.prompt { PROMPT } else { AWAKE }
    }

    /// The same for the state of a parity set, which a change that the owner
    /// started may have itself.
    pub(super) fn set_patience(&self) -> Option<std::time::Duration> {
        (self.prompt || self.late).then(|| self.patience())
    }

    /// Runs a check that waits for disks. One without an answer in time fails
    /// with `slow`, and the next ones don't wait for the same disks again. Disks
    /// that are always slow get the time they need, but nobody waits here for a
    /// check that was late already. A change that the owner started waits as
    /// long as it takes.
    pub(super) fn ask<T: Send + 'static>(
        &self,
        what: &str,
        check: impl FnOnce() -> Result<T> + Send + 'static,
    ) -> Result<T> {
        use super::media::{in_time, unanswered};
        use std::{
            collections::BTreeMap,
            sync::Mutex,
            time::{Duration, Instant},
        };
        /// How long the last answer took, also one that came too late.
        static TOOK: Mutex<BTreeMap<String, Duration>> = Mutex::new(BTreeMap::new());
        let took = || TOOK.lock().unwrap_or_else(|e| e.into_inner());
        if self.set_patience().is_none() {
            return check();
        }
        let last = took().get(what).copied().unwrap_or_default();
        let key = what.to_owned();
        let timed = move || {
            let start = Instant::now();
            let found = check();
            took().insert(key, start.elapsed());
            found
        };
        if self.silent.get().is_none()
            && !unanswered(what)
            && let Some(found) = in_time(what, self.answer_in.max(last * 2), timed)
        {
            return found;
        }
        self.silent.get_or_init(|| what.to_owned());
        Err(super::parity::slow())
    }

    /// The check of `ask` that had no answer in time.
    pub(super) fn unanswered(&self) -> Option<&String> {
        self.silent.get()
    }

    /// Only for the dispatcher, which already has its turn.
    pub(super) fn for_writers(mount: IntentMount) -> Result<Self> {
        let journal = Self::pin(mount, false)?;
        lock_journal(&journal.root, std::time::Duration::from_secs(10))?;
        journal.check()?;
        Ok(journal)
    }

    /// Waits briefly for a concurrent reader or short transaction so parallel
    /// status queries (e.g. storage overview + smart-pool-status) do not fail
    /// with transient 409 conflicts.
    #[track_caller]
    pub(super) fn open_wait(mount: IntentMount, budget: std::time::Duration) -> Result<Self> {
        let end = std::time::Instant::now() + budget;
        loop {
            let rest = end.saturating_duration_since(std::time::Instant::now());
            let mut journal = Self::take(mount.clone(), false, rest)?;
            match journal.hush(std::time::Duration::from_secs(10)) {
                // A save that takes long, as on a failing disk, must not end
                // work that has the time to wait for it.
                Err(e) if e.1 == super::BUSY && std::time::Instant::now() < end => {
                    drop(journal);
                    // The saves in the other folders go on meanwhile.
                    std::thread::sleep(std::time::Duration::from_secs(10));
                }
                hushed => return hushed.map(|()| journal),
            }
        }
    }

    /// Changes nothing, so edits go on.
    #[track_caller]
    pub(super) fn for_review(mount: IntentMount, budget: std::time::Duration) -> Result<Self> {
        let mut journal = Self::take(mount, false, budget)?;
        journal.review = true;
        Ok(journal)
    }

    #[track_caller]
    pub(super) fn take(
        mount: IntentMount,
        rescue: bool,
        budget: std::time::Duration,
    ) -> Result<Self> {
        Self::take_turn(mount, rescue, budget, false)
    }

    #[track_caller]
    fn take_turn(
        mount: IntentMount,
        rescue: bool,
        budget: std::time::Duration,
        first: bool,
    ) -> Result<Self> {
        let start = std::time::Instant::now();
        let mut journal = Self::pin(mount, rescue)?;
        journal.turn = Some(super::writers::priority::turn(budget, first)?);
        lock_journal(&journal.root, budget.saturating_sub(start.elapsed()))?;
        journal.check()?;
        Ok(journal)
    }

    // The loss watcher must not wait behind a foreground scrub. It only
    // reads atomically published heads and creates a per-decision fence.
    pub(super) fn pin(mount: IntentMount, rescue: bool) -> Result<Self> {
        let root = File::from(crate::safe_fs::open_dir(Path::new(MOUNT)).map_err(unavailable)?);
        let meta = root.metadata().map_err(unavailable)?;
        require(
            meta.uid() == 0 && meta.mode() & 0o077 == 0,
            "intent mount must be root private",
        )?;
        let journal = Self {
            root,
            staging: None,
            mount: Some(mount),
            review: rescue,
            rescue,
            away: false,
            turn: None,
            quiet: Default::default(),
            late: false,
            prompt: false,
            answer_in: super::media::AWAKE,
            silent: Default::default(),
            look: None,
        };
        journal.check()?;
        Ok(journal)
    }

    #[cfg(test)]
    pub fn fixture(path: &Path) -> Self {
        let root = File::open(path).unwrap();
        root.try_lock().unwrap();
        Self {
            root,
            staging: None,
            mount: None,
            review: false,
            rescue: false,
            away: false,
            turn: None,
            quiet: Default::default(),
            late: false,
            prompt: false,
            answer_in: super::media::AWAKE,
            silent: Default::default(),
            look: None,
        }
    }

    /// Gives up the lock. Nothing can be read or written until `enter`.
    pub(super) fn leave(&mut self) -> Result<()> {
        self.note_change();
        self.quiet.take();
        self.away = true;
        self.root.unlock().map_err(unavailable)?;
        self.turn = None;
        Ok(())
    }

    fn note_change(&self) {
        if self.quiet.get().is_some() {
            super::look::changed();
        }
    }

    /// Gives up the lock, but goes on reading. Only `decide` can write anything
    /// until `settle`.
    pub(super) fn look(&mut self) -> Result<()> {
        let look = super::look::Look::begin();
        self.leave()?;
        self.away = false;
        self.look = Some(look);
        Ok(())
    }

    /// Runs `act` with the lock, which a read without it takes back for that
    /// moment only. Everything that is more than a read has to go through here,
    /// such as noting that a disk is missing. The disks are read before that.
    #[track_caller]
    pub(super) fn decide<T>(&self, act: impl FnOnce() -> Result<T>) -> Result<T> {
        let Some(look) = self.look.as_ref().filter(|look| !look.decides()) else {
            return act();
        };
        let start = std::time::Instant::now();
        let turn = super::writers::priority::turn(DECIDES, false).map_err(|_| look.refuse())?;
        lock_journal(&self.root, DECIDES.saturating_sub(start.elapsed()))
            .map_err(|_| look.refuse())?;
        let done = self.check().and_then(|()| look.decide(act));
        let unlocked = self.root.unlock().map_err(unavailable);
        drop(turn);
        unlocked.and(done)
    }

    /// Fails while the lock isn't held.
    fn held(&self) -> Result<()> {
        match &self.look {
            Some(look) if !look.decides() => Err(look.refuse()),
            _ => Ok(()),
        }
    }

    pub(super) fn looks(&self) -> bool {
        self.look.is_some()
    }

    /// Takes the lock back after `look`. True if what was read counts.
    #[track_caller]
    pub(super) fn settle(&mut self, budget: std::time::Duration) -> Result<bool> {
        let look = self.look.take();
        // Whoever holds the lock can be waiting for this read to end.
        if let Some(look) = &look {
            look.end();
        }
        self.enter(budget, false)?;
        Ok(look.is_some_and(|look| look.counts()))
    }

    /// Takes the lock back. With `quiet`, edits wait as they do for `open`.
    #[track_caller]
    pub(super) fn enter(&mut self, budget: std::time::Duration, quiet: bool) -> Result<()> {
        let start = std::time::Instant::now();
        self.turn = Some(super::writers::priority::turn(budget, false)?);
        let entered =
            lock_journal(&self.root, budget.saturating_sub(start.elapsed())).and_then(|()| {
                self.away = false;
                self.check()?;
                if quiet {
                    self.hush(std::time::Duration::from_secs(10))
                } else {
                    Ok(())
                }
            });
        if entered.is_err() {
            self.leave()?;
        }
        entered
    }

    fn check(&self) -> Result<()> {
        require(!self.away, "the storage lock is not held")?;
        let Some(m) = &self.mount else {
            #[cfg(test)]
            return Ok(());
            #[cfg(not(test))]
            return Err(unavailable("missing mount identity"));
        };
        let info = std::fs::read_to_string(format!("/proc/self/fdinfo/{}", self.root.as_raw_fd()))
            .map_err(unavailable)?;
        let id = info
            .lines()
            .find_map(|l| l.strip_prefix("mnt_id:"))
            .ok_or_else(|| unavailable("missing mount id"))?
            .trim();
        let mounts = std::fs::read_to_string("/proc/self/mountinfo").map_err(unavailable)?;
        if !guid(&m.filesystem_uuid)
            || m.subvolume_id < 256
            || !matches_mount(&mounts, id, m.subvolume_id, self.rescue)
        {
            return Err(unavailable("wrong or absent storage intents mount"));
        }
        let fsid = super::writers::recent::fs_info(&self.root)?.fsid;
        if fsid[..] != uuid_bytes(&m.filesystem_uuid)?[..] {
            return Err(unavailable("storage filesystem changed"));
        }
        Ok(())
    }

    pub(super) fn consume(&self, name: &str) -> Result<bool> {
        self.still()?;
        let _change = Change::begin();
        self.check()?;
        let path = self.path(name);
        match std::fs::remove_file(&path) {
            Ok(()) => {
                sync_parent(&path)?;
                Ok(true)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(unavailable(e)),
        }
    }

    pub(super) fn reshape_backup(&self, pool: &str, home: &str, fs_uuid: &str) -> Result<String> {
        self.admit()?;
        self.verify_pool(pool)?;
        require(
            self.mount
                .as_ref()
                .is_some_and(|m| m.filesystem_uuid != fs_uuid),
            "reshape backup must be off the array",
        )?;
        require(super::policy::valid_home_id(home), "invalid reshape home")?;
        let name = format!("pools/{pool}/reshape-{home}.backup");
        if self.exists(&name)? {
            let meta = std::fs::symlink_metadata(self.path(&name)).map_err(unavailable)?;
            require(
                meta.is_file() && meta.nlink() == 1,
                "unexpected reshape backup",
            )?;
        }
        Ok(format!("{MOUNT}/{name}"))
    }

    pub(super) fn intents(&self) -> Option<&IntentMount> {
        self.mount.as_ref()
    }

    fn path(&self, name: &str) -> PathBuf {
        let base = PathBuf::from(format!("/proc/self/fd/{}", self.root.as_raw_fd()));
        base.join(self.staging.as_deref().unwrap_or("")).join(name)
    }
    // A crash before publication leaves only an unreferenced private
    // staging directory. Log anchors are bound to their final relative names.
    pub(super) fn stage(&self, pool: &str) -> Result<Self> {
        self.admit()?;
        let dir = format!("stage-{}", nonce()?);
        let root = self.root.try_clone().map_err(unavailable)?;
        self.mkdir(&dir)?;
        let staged = Self {
            root,
            mount: self.mount.clone(),
            staging: Some(dir),
            review: false,
            rescue: false,
            away: false,
            turn: None,
            quiet: Default::default(),
            late: false,
            prompt: false,
            answer_in: super::media::AWAKE,
            silent: Default::default(),
            look: None,
        };
        staged.mkdir("pools")?;
        staged.mkdir(&format!("pools/{pool}"))?;
        Ok(staged)
    }
    pub(super) fn quarantine(&self, pool: &str) -> Result<()> {
        self.still()?;
        let _change = Change::begin();
        self.check()?;
        let from = self.path(&format!("pools/{pool}"));
        let to = self.path(&format!("abandoned-{pool}"));
        nix::fcntl::renameat2(
            nix::fcntl::AT_FDCWD,
            &from,
            nix::fcntl::AT_FDCWD,
            &to,
            nix::fcntl::RenameFlags::RENAME_NOREPLACE,
        )
        .map_err(unavailable)?;
        sync_parent(&to)?;
        sync_parent(&from)
    }

    // A staged pool has no readers until publish. Keep each original descriptor
    // through fsync so a background writeback error cannot be missed on reopen.
    pub(super) fn stage_pool<T: Serialize>(
        &self,
        pool: &str,
        decisions: &[T],
        plan: &serde_json::Value,
    ) -> Result<()> {
        require(self.staging.is_some(), "expected a private pool directory")?;
        self.check()?;
        let mut files = Vec::new();
        let mut put = |name: &str, bytes: &[u8]| -> Result<()> {
            let mut file = OpenOptions::new()
                .create_new(true)
                .write(true)
                .mode(0o600)
                .open(self.path(name))
                .map_err(unavailable)?;
            file.write_all(bytes).map_err(unavailable)?;
            files.push(file);
            Ok(())
        };
        for (name, events) in [
            (super::store::log(pool), decisions),
            (super::jobs::path(pool), &[][..]),
        ] {
            let mut checkpoint = Checkpoint::initial(&name);
            let mut bytes = Vec::new();
            for event in events {
                let line = frame(event)?;
                checkpoint.extend(&line)?;
                bytes.extend(line);
            }
            put(&name, &bytes)?;
            put(&format!("{name}.head"), &frame(&checkpoint)?)?;
        }
        put(
            &super::store::head(pool),
            &frame(&None::<super::store::Decision>)?,
        )?;
        put(&format!("pools/{pool}/provision"), &frame(plan)?)?;
        sync_group(files.iter()).map_err(unavailable)
    }

    pub(super) fn publish(&self, staged: &Self, pool: &str) -> Result<()> {
        self.still()?;
        let _change = Change::begin();
        self.check()?;
        let name = format!("pools/{pool}");
        let from = staged.path(&name);
        let to = self.path(&name);
        File::open(&from)
            .and_then(|f| f.sync_all())
            .map_err(unavailable)?;
        nix::fcntl::renameat2(
            nix::fcntl::AT_FDCWD,
            &from,
            nix::fcntl::AT_FDCWD,
            &to,
            nix::fcntl::RenameFlags::RENAME_NOREPLACE,
        )
        .map_err(unavailable)?;
        sync_parent(&to)?;
        sync_parent(&from)?;
        Ok(())
    }

    // Only private directories on the pinned mount can contain authority.
    // The pinned root and every ancestor are inaccessible to other users.
    fn private_dir(&self, name: &str) -> Result<()> {
        use nix::fcntl::{OFlag, OpenHow, ResolveFlag, openat2};
        let how = OpenHow::new()
            .flags(OFlag::O_DIRECTORY | OFlag::O_RDONLY | OFlag::O_CLOEXEC)
            .resolve(
                ResolveFlag::RESOLVE_BENEATH
                    | ResolveFlag::RESOLVE_NO_XDEV
                    | ResolveFlag::RESOLVE_NO_SYMLINKS,
            );
        let fd = File::from(openat2(&self.root, name, how).map_err(unavailable)?);
        let meta = fd.metadata().map_err(unavailable)?;
        require(
            meta.uid() == self.root.metadata().map_err(unavailable)?.uid()
                && meta.mode() & 0o077 == 0,
            "untrusted intent directory",
        )
    }

    // A staging tree can only contain one unpublished enrollment. Never
    // descend through an unexpected name, a link or a nested mount.
    fn remove_stage(&self, stage: &str) -> Result<()> {
        use crate::operation::valid_id;
        require(
            stage.strip_prefix("stage-").is_some_and(valid_id),
            "invalid stage",
        )?;
        self.private_dir(stage)?;
        let entries = |name: &str| -> Result<Vec<_>> {
            std::fs::read_dir(self.path(name))
                .map_err(unavailable)?
                .map(|item| item.map_err(unavailable))
                .collect()
        };
        let pools = format!("{stage}/pools");
        let top = entries(stage)?;
        if !top.is_empty() {
            require(
                top.len() == 1 && top[0].file_name() == "pools",
                "unexpected stage contents",
            )?;
            self.private_dir(&pools)?;
            let children = entries(&pools)?;
            require(children.len() <= 1, "unexpected staged pools")?;
            if let Some(child) = children.first() {
                let id = child
                    .file_name()
                    .into_string()
                    .map_err(|_| invalid("invalid staged name"))?;
                require(valid_id(&id), "invalid staged pool")?;
                let pool = format!("{pools}/{id}");
                self.private_dir(&pool)?;
                let files = entries(&pool)?;
                for f in &files {
                    require(
                        f.file_type().map_err(unavailable)?.is_file()
                            && matches!(
                                f.file_name().to_str(),
                                Some(
                                    "decisions.log"
                                        | "jobs.log"
                                        | "decisions.log.head"
                                        | "jobs.log.head"
                                        | "head"
                                        | "provision"
                                )
                            ),
                        "unexpected staged file",
                    )?;
                }
                for f in files {
                    std::fs::remove_file(f.path()).map_err(unavailable)?;
                }
                std::fs::remove_dir(self.path(&pool)).map_err(unavailable)?;
            }
            std::fs::remove_dir(self.path(&pools)).map_err(unavailable)?;
        }
        std::fs::remove_dir(self.path(stage)).map_err(unavailable)
    }

    pub(super) fn sweep(&self) -> Result<()> {
        self.check()?;
        require(
            !self.review
                && !self.rescue
                && self.staging.is_none()
                && (self.turn.is_some() || self.mount.is_none()),
            "exclusive startup required",
        )?;
        let mut dirs = vec![String::new(), "accounts".into(), "intents".into()];
        dirs.extend(self.pools()?.into_iter().map(|id| format!("pools/{id}")));
        for dir in dirs {
            if !dir.is_empty() {
                self.private_dir(&dir)?;
            }
            for entry in std::fs::read_dir(self.path(&dir)).map_err(unavailable)? {
                let item = entry.map_err(unavailable)?;
                let name = item.file_name();
                let Some(name) = name.to_str() else { continue };
                if dir.is_empty()
                    && name
                        .strip_prefix("stage-")
                        .is_some_and(crate::operation::valid_id)
                {
                    if let Err(e) = self.remove_stage(name) {
                        tracing::warn!(%e, "leaving an unrecognized staging directory");
                    }
                } else if name.strip_prefix(GROUP_TMP).is_some_and(|id| {
                    id.len() == 16 && id.bytes().all(|b| b.is_ascii_alphanumeric())
                }) && item.file_type().map_err(unavailable)?.is_file()
                {
                    std::fs::remove_file(item.path()).map_err(unavailable)?;
                }
            }
        }
        Ok(())
    }

    pub fn verify_dirs(&self) -> Result<()> {
        for name in ["accounts", "intents", "pools"] {
            self.private_dir(name)?;
        }
        Ok(())
    }

    pub fn verify_pool(&self, pool: &str) -> Result<()> {
        self.private_dir(&format!("pools/{pool}"))
    }

    pub fn reconcile_intents(&self, closed: impl Fn(&str) -> bool) -> Result<()> {
        self.check()?;
        if self.review {
            return Ok(());
        }
        let mut retained = 0;
        for entry in std::fs::read_dir(self.path("intents")).map_err(unavailable)? {
            let item = entry.map_err(unavailable)?;
            if let Some(tx) = item.file_name().to_str()
                && crate::operation::valid_id(tx)
                && closed(tx)
            {
                self.close_intent(tx)?;
            } else if item
                .file_name()
                .to_str()
                .is_some_and(|n| n.ends_with(".closed"))
            {
                retained += 1;
            }
        }
        if retained > 256 {
            self.trim_closed()?;
        }
        Ok(())
    }

    // Only copies explicitly marked closed are eligible for eviction.
    // The append-only log retains every intent and its terminal event.
    pub fn close_intent(&self, tx: &str) -> Result<()> {
        self.check()?;
        let dir = self.path("intents");
        match std::fs::rename(dir.join(tx), dir.join(format!("{tx}.closed"))) {
            Ok(()) => (),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(unavailable(e)),
        }
        self.trim_closed()
    }

    fn trim_closed(&self) -> Result<()> {
        let dir = self.path("intents");
        let mut closed = Vec::new();
        for entry in std::fs::read_dir(&dir).map_err(unavailable)? {
            let item = entry.map_err(unavailable)?;
            if item
                .file_name()
                .to_str()
                .and_then(|n| n.strip_suffix(".closed"))
                .is_some_and(crate::operation::valid_id)
            {
                closed.push((
                    item.metadata()
                        .and_then(|m| m.modified())
                        .map_err(unavailable)?,
                    item.path(),
                ));
            }
        }
        closed.sort();
        let expire = closed.len().saturating_sub(256);
        for (_, path) in closed.into_iter().take(expire) {
            std::fs::remove_file(path).map_err(unavailable)?;
        }
        // The terminal event is already durable. A lost rename or eviction
        // is repeated by reconcile_intents on the next history read.
        Ok(())
    }

    pub(super) fn rewrites(&self, pool: &str) -> Result<Vec<String>> {
        self.check()?;
        require(crate::operation::valid_id(pool), "invalid pool")?;
        let mut ids = Vec::new();
        for entry in std::fs::read_dir(self.path(&format!("pools/{pool}"))).map_err(unavailable)? {
            let name = entry.map_err(unavailable)?.file_name();
            if let Some(id) = name
                .to_str()
                .and_then(|n| n.strip_prefix("access-rewrite-"))
                && crate::operation::valid_id(id)
            {
                ids.push(id.to_owned());
            }
        }
        Ok(ids)
    }

    pub fn pools(&self) -> Result<Vec<String>> {
        self.check()?;
        let mut ids = Vec::new();
        for entry in std::fs::read_dir(self.path("pools")).map_err(unavailable)? {
            let entry = entry.map_err(unavailable)?;
            let id = entry
                .file_name()
                .into_string()
                .map_err(|_| invalid("invalid pool path"))?;
            require(
                crate::operation::valid_id(&id) && entry.file_type().map_err(unavailable)?.is_dir(),
                "unexpected pool path",
            )?;
            ids.push(id);
        }
        ids.sort();
        Ok(ids)
    }

    pub fn initialize(&self) -> Result<()> {
        self.check()?;
        let mut entries = std::fs::read_dir(self.path("")).map_err(unavailable)?;
        require(entries.next().is_none(), "nonempty intent store")?;
        self.mkdir("pools")?;
        self.mkdir("accounts")?;
        self.mkdir("intents")?;
        self.replenish()?;
        self.create("accounts/revocations")?;
        self.replace("installation", &nonce()?)
    }

    pub fn mkdir(&self, name: &str) -> Result<()> {
        self.held()?;
        self.check()?;
        let path = self.path(name);
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&path)
            .map_err(unavailable)?;
        sync_parent(&path)
    }

    pub fn create(&self, name: &str) -> Result<()> {
        self.held()?;
        self.check()?;
        let path = self.path(name);
        let f = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)
            .map_err(unavailable)?;
        f.sync_all().map_err(unavailable)?;
        sync_parent(&path)?;
        self.replace(&format!("{name}.head"), &Checkpoint::initial(name))
    }

    pub fn replenish(&self) -> Result<()> {
        self.held()?;
        self.check()?;
        let tmp = self.path("reserve.pending");
        let f = OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(&tmp)
            .map_err(unavailable)?;
        let result = (|| {
            nix::fcntl::posix_fallocate(&f, 0, RESERVE as i64).map_err(unavailable)?;
            f.sync_all().map_err(unavailable)?;
            std::fs::rename(&tmp, self.path("reserve")).map_err(unavailable)?;
            self.root.sync_all().map_err(unavailable)
        })();
        if result.is_err() {
            let _ = std::fs::remove_file(tmp);
        }
        result
    }

    pub fn admit(&self) -> Result<()> {
        self.check()?;
        let path = self.path("reserve");
        if std::fs::symlink_metadata(&path).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
        {
            match std::fs::remove_file(self.path("reserve.pending")) {
                Ok(()) => self.root.sync_all().map_err(unavailable)?,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
                Err(e) => return Err(unavailable(e)),
            }
            // Leave room for recovery even if the released space is still free.
            let fs = rustix::fs::fstatvfs(&self.root).map_err(unavailable)?;
            require(
                fs.f_bavail.saturating_mul(fs.f_frsize) >= 2 * RESERVE,
                "replenish storage reserve first",
            )?;
            self.replenish()?;
        }
        let meta = std::fs::symlink_metadata(path).map_err(unavailable)?;
        require(
            meta.is_file() && meta.len() == RESERVE && meta.blocks() * 512 >= RESERVE,
            "replenish storage reserve first",
        )
    }

    fn emergency(&self, e: std::io::Error) -> Result<()> {
        if e.raw_os_error() != Some(libc::ENOSPC) {
            return Err(unavailable(e));
        }
        std::fs::remove_file(self.path("reserve")).map_err(unavailable)?;
        self.root.sync_all().map_err(unavailable)
    }

    pub fn replace<T: Serialize>(&self, name: &str, value: &T) -> Result<()> {
        self.still()?;
        self.write_record(name, value, Some(Change::begin()))
    }

    pub(super) fn save_preparation(
        &self,
        pool: &str,
        home: &str,
        step: &super::ready::Step,
    ) -> Result<()> {
        self.still()?;
        // Progress beyond the array cannot affect live homes. Publishing the
        // larger layout still invalidates them, as does a failed journal write.
        let name = super::ready::path(pool, home);
        if self
            .single(&name)
            .is_ok_and(|before| step.advances(&before))
        {
            self.write_record(&name, step, None)
        } else {
            self.replace(&name, step)
        }
    }

    fn write_record<T: Serialize>(
        &self,
        name: &str,
        value: &T,
        mut change: Option<Change>,
    ) -> Result<()> {
        self.held()?;
        self.check()?;
        let bytes = frame(value)?;
        let path = self.path(name);
        let tmp = path.with_extension(nonce()?);
        let write = || -> std::io::Result<()> {
            let mut f = OpenOptions::new()
                .create_new(true)
                .write(true)
                .mode(0o600)
                .open(&tmp)?;
            f.write_all(&bytes)?;
            f.sync_all()?;
            #[cfg(all(feature = "m0-guest", debug_assertions, not(test)))]
            if name.contains("parity-scrub-")
                && super::failpoint_sticky("parity-scrub-marker-persist").is_err()
            {
                return Err(std::io::Error::other(
                    "injected parity scrub marker persist failure before rename",
                ));
            }
            #[cfg(all(feature = "m0-guest", debug_assertions, not(test)))]
            let proof = name.contains("parity-scrub-")
                && serde_json::from_slice::<serde_json::Value>(&bytes[64..])
                    .is_ok_and(|v| v["verified"].is_u64() && v["open"] == true);
            #[cfg(all(feature = "m0-guest", debug_assertions, not(test)))]
            if proof {
                super::pause("parity-before-rename");
            }
            std::fs::rename(&tmp, &path)?;
            #[cfg(all(feature = "m0-guest", debug_assertions, not(test)))]
            if proof {
                super::pause("parity-before-parent-sync");
            }
            #[cfg(all(feature = "m0-guest", debug_assertions, not(test)))]
            if name.contains("fast-mirror-authority-")
                && super::failpoint_sticky("fm-authority-after-rename-before-parent-sync").is_err()
            {
                return Err(std::io::Error::other(
                    "injected parent-dir sync failure after authority rename",
                ));
            }
            File::open(path.parent().unwrap())?.sync_all()
        };
        if let Err(e) = write() {
            change.get_or_insert_with(Change::begin);
            let _ = std::fs::remove_file(&tmp);
            self.emergency(e)?;
            write().map_err(unavailable)?;
        }
        Ok(())
    }

    pub fn append<T: Serialize>(&self, name: &str, value: &T) -> Result<()> {
        self.append_with(name, value, None::<(&str, &())>, None, || Ok(()))
    }

    // Companions may lag the log after a crash, never lead it. All data
    // must be durable before any rename.
    pub(super) fn append_with<T: Serialize, U: Serialize>(
        &self,
        name: &str,
        value: &T,
        companion: Option<(&str, &U)>,
        snapshot: Option<&super::store::CachedLayoutSnapshot>,
        recorded: impl FnOnce() -> Result<()>,
    ) -> Result<()> {
        self.still()?;
        let _change = Change::begin();
        self.check()?;
        let bytes = frame(value)?;
        let f = OpenOptions::new()
            .write(true)
            .custom_flags(libc::O_NOFOLLOW)
            .open(self.path(name))
            .map_err(unavailable)?;
        let offset = f.metadata().map_err(unavailable)?.len();
        let anchor = format!("{name}.head");
        let mut checkpoint: Checkpoint = self.single(&anchor)?;
        require(
            offset == checkpoint.length,
            "log length changed before append",
        )?;
        checkpoint.extend(&bytes)?;
        let mut records = vec![(self.path(&anchor), frame(&checkpoint)?)];
        if let Some((key, record)) = companion {
            records.push((self.path(key), frame(record)?));
        }
        let mut parents = std::collections::BTreeSet::new();
        for (path, _) in &records {
            parents.insert(path.parent().unwrap());
        }
        let cache = snapshot.and_then(|snap| frame(snap).ok());
        let pool_dir = records[0].0.parent().unwrap();
        let temporary = |dir: &Path| {
            tempfile::Builder::new()
                .prefix(GROUP_TMP)
                .rand_bytes(16)
                .tempfile_in(dir)
        };
        let stage = |cache: Option<&Vec<u8>>| -> std::io::Result<_> {
            let mut files = Vec::new();
            for (path, data) in &records {
                let mut tmp = temporary(path.parent().unwrap())?;
                tmp.write_all(data)?;
                files.push(tmp);
            }
            let snapshot = cache.and_then(|bytes| {
                let mut tmp = temporary(pool_dir).ok()?;
                tmp.write_all(bytes).ok()?;
                Some(tmp)
            });
            f.write_all_at(&bytes, offset)?;
            // The checksummed layout cache is optional and its revision
            // must match the decision. Publish it only after the actual log
            // and companions are durable. A torn cache is a cache miss.
            sync_group(files.iter().map(|tmp| tmp.as_file()).chain([&f]))?;
            Ok((files, snapshot))
        };
        // A short write is retryable at the same offset only before publication.
        let mut staged = stage(cache.as_ref());
        if cache.is_some()
            && staged
                .as_ref()
                .is_err_and(|e| e.raw_os_error() == Some(libc::ENOSPC))
        {
            staged = stage(None);
        }
        let (files, snapshot) = match staged {
            Ok(files) => files,
            Err(e) => {
                self.emergency(e)?;
                stage(None).map_err(unavailable)?
            }
        };
        recorded()?;
        for (tmp, (path, _)) in files.into_iter().zip(&records) {
            if let Err(e) = tmp.persist(path) {
                self.emergency(e.error)?;
                e.file.persist(path).map_err(|e| unavailable(e.error))?;
            }
        }
        if let Some(tmp) = snapshot {
            let _ = tmp.persist(pool_dir.join("layout-cache"));
        }
        let dirs = parents
            .into_iter()
            .map(File::open)
            .collect::<std::io::Result<Vec<_>>>()
            .map_err(unavailable)?;
        if let Err(e) = sync_group(dirs.iter()) {
            self.emergency(e)?;
            sync_group(dirs.iter()).map_err(unavailable)?;
        }
        Ok(())
    }

    pub fn scan<T: Serialize + DeserializeOwned>(
        &self,
        name: &str,
        mut accept: impl FnMut(T) -> Result<()>,
    ) -> Result<()> {
        let anchor = format!("{name}.head");
        let checkpoint: Checkpoint = self.single(&anchor)?;
        let mut seen = Checkpoint::initial(name);
        // Pinned readers do not hold the journal lock. Only repair under
        // a storage turn (or the exclusive lock of a test fixture).
        let repair = !self.review && !self.rescue && (self.turn.is_some() || self.mount.is_none());
        let (file, partial) = self.read_log(name, repair, |event: T| {
            if seen.generation == checkpoint.generation {
                require(seen == checkpoint, "divergent log prefix")?;
            }
            require(
                seen.generation <= checkpoint.generation,
                "log too far ahead",
            )?;
            seen.extend(&frame(&event)?)?;
            accept(event)
        })?;
        if partial {
            // append cannot acknowledge a frame before its final newline
            // and sync. Never remove a byte covered by the checkpoint or
            // skip a complete frame that could itself be awaiting replay.
            require(seen == checkpoint, "incomplete journal entry")?;
            self.still()?;
            self.check()?;
            let _change = Change::begin();
            file.set_len(checkpoint.length)
                .and_then(|_| file.sync_all())
                .map_err(unavailable)?;
        }
        if seen != checkpoint {
            // Exactly one fully validated and synced frame can lead its
            // checkpoint. Complete that interrupted append before continuing.
            require(
                seen.generation > checkpoint.generation,
                "log truncated or divergent",
            )?;
            if !self.review {
                file.sync_all().map_err(unavailable)?;
                self.replace(&anchor, &seen)?;
            }
        }
        Ok(())
    }

    /// Reads without completing an interrupted append, so it needs no lock.
    pub(super) fn read_frames<T: Serialize + DeserializeOwned>(
        &self,
        name: &str,
        accept: impl FnMut(T) -> Result<()>,
    ) -> Result<()> {
        // An unlocked watcher can see End or Destroy before the writer syncs.
        let (file, _) = self.read_log(name, false, accept)?;
        if !self.rescue {
            file.sync_all().map_err(unavailable)?;
        }
        Ok(())
    }

    fn read_log<T: Serialize + DeserializeOwned>(
        &self,
        name: &str,
        repair: bool,
        mut accept: impl FnMut(T) -> Result<()>,
    ) -> Result<(File, bool)> {
        self.check()?;
        let f = OpenOptions::new()
            .read(true)
            .write(repair)
            .custom_flags(libc::O_NOFOLLOW)
            .open(self.path(name))
            .map_err(unavailable)?;
        let mut reader = BufReader::new(f);
        let mut line = Vec::new();
        loop {
            line.clear();
            if reader
                .by_ref()
                .take((LIMIT + 1) as u64)
                .read_until(b'\n', &mut line)
                .map_err(unavailable)?
                == 0
            {
                break;
            }
            if repair && line.len() < LIMIT && !line.ends_with(b"\n") && frame_prefix(&line) {
                return Ok((reader.into_inner(), true));
            }
            require(
                line.len() <= LIMIT && line.len() > 65 && line.pop() == Some(b'\n'),
                "incomplete journal entry",
            )?;
            let (sum, bytes) = line.split_at(64);
            require(sum == digest(bytes).as_bytes(), "journal checksum mismatch")?;
            accept(decode(bytes)?)?;
        }
        Ok((reader.into_inner(), false))
    }

    pub fn exists(&self, name: &str) -> Result<bool> {
        self.check()?;
        self.path(name).try_exists().map_err(unavailable)
    }

    pub fn single<T: Serialize + DeserializeOwned>(&self, name: &str) -> Result<T> {
        let mut value = None;
        self.read_log(name, false, |v| {
            require(value.replace(v).is_none(), "duplicate journal entry")
        })?;
        value.ok_or_else(|| invalid("missing journal entry"))
    }
}

enum SyncTask<'a> {
    Worker(std::thread::ScopedJoinHandle<'a, std::io::Result<()>>),
    Inline(std::io::Result<()>),
}

fn start_sync<'a, 'env>(scope: &'a std::thread::Scope<'a, 'env>, file: &'a File) -> SyncTask<'a> {
    match std::thread::Builder::new().spawn_scoped(scope, || file.sync_all()) {
        Ok(handle) => SyncTask::Worker(handle),
        Err(_) => SyncTask::Inline(file.sync_all()),
    }
}

fn finish_sync(task: SyncTask<'_>) -> std::io::Result<()> {
    match task {
        SyncTask::Worker(handle) => handle
            .join()
            .map_err(|_| std::io::Error::other("journal sync interrupted"))?,
        SyncTask::Inline(result) => result,
    }
}

fn sync_group<'a>(files: impl Iterator<Item = &'a File>) -> std::io::Result<()> {
    std::thread::scope(|scope| {
        let syncs: Vec<_> = files.map(|file| start_sync(scope, file)).collect();
        // Join every worker, even after the first error.
        let mut result = Ok(());
        for task in syncs {
            result = result.and(finish_sync(task));
        }
        result
    })
}

fn sync_parent(path: &Path) -> Result<()> {
    File::open(path.parent().unwrap())
        .and_then(|f| f.sync_all())
        .map_err(unavailable)
}

// The three append-only logs contain a lowercase digest and a JSON object.
// Random trailing bytes are not evidence of an interrupted append.
fn frame_prefix(line: &[u8]) -> bool {
    let (sum, body) = line.split_at(line.len().min(64));
    if !sum.iter().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        return false;
    }
    body.is_empty()
        || (body.starts_with(b"{")
            && match serde_json::from_slice::<serde::de::IgnoredAny>(body) {
                Ok(_) => sum == digest(body).as_bytes(),
                Err(e) => e.is_eof(),
            })
}

fn frame<T: Serialize>(v: &T) -> Result<Vec<u8>> {
    let bytes = encode(v)?;
    require(bytes.len() <= LIMIT - 65, "oversized journal entry")?;
    let mut line = digest(&bytes).into_bytes();
    line.extend(bytes);
    line.push(b'\n');
    Ok(line)
}

#[cfg(test)]
#[test]
fn rejects_a_fallback_directory_or_a_different_mount() {
    let text = "47 31 0:44 /@storage-intents /var/lib/enzimos-server-storage rw - btrfs /dev/vda2 rw,subvolid=258,subvol=/@storage-intents";
    assert!(matches_mount(text, "47", 258, false));
    assert!(!matches_mount(text, "48", 258, false));
    assert!(!matches_mount(text, "47", 259, false));
    assert!(!matches_mount(
        &text.replace("@storage-intents", "@"),
        "47",
        258,
        false
    ));
    assert!(!matches_mount(
        &text.replace(" rw -", " ro -"),
        "47",
        258,
        false
    ));
    assert!(!matches_mount(text, "47", 258, true));
    assert!(matches_mount(
        &text.replace(" rw -", " ro -"),
        "47",
        258,
        true
    ));
}

fn lock_journal(root: &File, budget: std::time::Duration) -> Result<()> {
    use std::{
        fs::TryLockError,
        time::{Duration, Instant},
    };
    let start = Instant::now();
    loop {
        match root.try_lock() {
            Ok(()) => return Ok(()),
            Err(TryLockError::WouldBlock) if start.elapsed() < budget => {
                std::thread::sleep(
                    Duration::from_millis(10).min(budget.saturating_sub(start.elapsed())),
                );
            }
            Err(TryLockError::WouldBlock) => {
                return Err(unavailable(super::BUSY));
            }
            Err(error) => return Err(unavailable(error)),
        }
    }
}

#[test]
fn fixture_restart_releases_the_lock_even_with_an_inherited_descriptor() {
    let dir = tempfile::tempdir().unwrap();
    let owner = Journal::fixture(dir.path());
    owner.initialize().unwrap();
    drop(owner.stage("pool").unwrap());
    let pending = File::open(dir.path()).unwrap();
    assert!(matches!(
        pending.try_lock(),
        Err(std::fs::TryLockError::WouldBlock)
    ));

    // A duplicate refers to the same open file description as a forked child's fd.
    let inherited = owner.root.try_clone().unwrap();
    drop(owner);
    let restarted = Journal::fixture(dir.path());
    drop(inherited);
    assert!(matches!(
        pending.try_lock(),
        Err(std::fs::TryLockError::WouldBlock)
    ));
    drop(restarted);
    pending.try_lock().unwrap();
}

#[test]
fn dispatcher_only_retries_transient_contention_within_budget() {
    use std::time::Duration;
    let dir = tempfile::tempdir().unwrap();
    let owner = File::open(dir.path()).unwrap();
    let pending = File::open(dir.path()).unwrap();
    owner.try_lock().unwrap();
    let busy = lock_journal(&pending, Duration::ZERO).unwrap_err();
    assert_eq!(busy.0, "storage-state-unavailable");
    assert_eq!(busy.1, super::BUSY);
    let release = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(20));
        drop(owner);
    });
    lock_journal(&pending, Duration::from_secs(1)).unwrap();
    release.join().unwrap();
    assert!(File::open(dir.path()).unwrap().try_lock().is_err());
}

#[test]
fn a_late_check_proves_nothing_and_the_next_one_gets_enough_time() {
    use std::time::Duration;
    let dir = tempfile::tempdir().unwrap();
    let turn = |millis| {
        let mut journal = Journal::fixture(dir.path());
        journal.late = true;
        journal.answer_in = Duration::from_millis(millis);
        journal
    };
    let not_asked = || -> Result<()> { panic!("asked after a late one") };
    let journal = turn(50);
    let (go, wait) = std::sync::mpsc::channel::<()>();
    let hangs = journal.ask("silent area", move || wait.recv().map_err(unavailable));
    assert!(super::parity::is_slow(&hangs.unwrap_err()));
    assert!(super::parity::is_slow(
        &journal.ask("other area", not_asked).unwrap_err()
    ));
    drop(journal);

    let journal = turn(60_000);
    let start = std::time::Instant::now();
    assert!(journal.ask("silent area", not_asked).is_err());
    assert!(start.elapsed() < Duration::from_secs(30));
    assert_eq!(journal.unanswered().unwrap(), "silent area");
    drop(journal);
    std::thread::sleep(Duration::from_millis(300));
    go.send(()).unwrap();
    assert!(super::media::ends("silent area", Duration::from_secs(30)));

    let slow = || {
        std::thread::sleep(Duration::from_millis(100));
        Ok(())
    };
    turn(1).ask("silent area", slow).unwrap();
}

#[test]
fn edits_wait_only_once_something_changes() {
    let dir = tempfile::tempdir().unwrap();
    let mut journal = Journal::fixture(dir.path());
    journal.initialize().unwrap();
    journal.late = true;
    journal.single::<String>("installation").unwrap();
    assert!(journal.edits_go_on());
    journal.replace("installation", &nonce().unwrap()).unwrap();
    assert!(!journal.edits_go_on());
}

#[test]
fn only_an_unfinished_frame_after_the_exact_checkpoint_can_be_removed() {
    let dir = tempfile::tempdir().unwrap();
    let mut j = Journal::fixture(dir.path());
    let name = "jobs.log";
    j.create(name).unwrap();
    let event = serde_json::json!({"Start": "example"});
    j.append(name, &event).unwrap();
    let path = dir.path().join(name);
    let prefix = std::fs::read(&path).unwrap();
    let scan = |j: &Journal| j.scan(name, |_: serde_json::Value| Ok(()));
    let tail = &prefix[..prefix.len() - 4];
    let partial = [prefix.as_slice(), tail].concat();
    std::fs::write(&path, &partial).unwrap();
    j.review = true;
    assert!(scan(&j).is_err());
    assert_eq!(std::fs::read(&path).unwrap(), partial);
    j.review = false;
    scan(&j).unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), prefix);
    let mut wrong = prefix.clone();
    wrong[0] ^= 1;
    for damaged in [
        [prefix.as_slice(), &wrong].concat(),
        [wrong.as_slice(), tail].concat(),
        tail.to_vec(),
        [prefix.as_slice(), &partial].concat(),
    ] {
        std::fs::write(&path, &damaged).unwrap();
        assert!(scan(&j).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), damaged);
    }
}

#[cfg(test)]
#[test]
fn startup_only_removes_private_write_debris() {
    let dir = tempfile::tempdir().unwrap();
    let j = Journal::fixture(dir.path());
    j.initialize().unwrap();
    let pool = nonce().unwrap();
    let mut abandoned = j.stage(&pool).unwrap();
    let stage = abandoned.staging.take().unwrap();
    let temp = j.path(&format!("intents/{GROUP_TMP}abcdefghijklmnop"));
    let other = j.path("intents/.tmpUnrelated");
    let link = j.path(&format!("stage-{}", nonce().unwrap()));
    let pending = j.path("reserve.pending");
    std::fs::rename(j.path("reserve"), &pending).unwrap();
    std::fs::write(&temp, []).unwrap();
    std::fs::write(&other, []).unwrap();
    std::os::unix::fs::symlink(j.path("intents"), &link).unwrap();
    j.sweep().unwrap();
    assert!(!temp.exists() && !j.path(&stage).exists());
    assert!(other.exists() && link.is_symlink());
    // Only admission owns an interrupted reserve refill.
    assert!(pending.is_file());
    j.admit().unwrap();
    assert!(!pending.exists() && j.path("reserve").is_file());
    abandoned.staging = Some(stage);
}
