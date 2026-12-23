//! Makes, starts, stops and deletes sandboxes, and keeps their rules true.
//!
//! The rules come before a sandbox's interface and stay until the last one
//! is gone. When they can't be kept, every sandbox ends at once.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::{Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use serde::Serialize;

use crate::clock::Clock;
use crate::command::{Refusal, run};
use crate::firewall::{self, Firewall};
use crate::forwarding::Forwarding;
use crate::image::{self, Images};
use crate::life::Life;
use crate::network::{
    INTERFACE_PREFIX, Interface, Link, Policy, PublicAddress, Range, Reach, Sandbox,
};
use crate::store::{GIB, Record, Settings, Span, Store, Wish, check_reach, now, spare_storage};
use crate::surroundings::{Surroundings, Uplink, public_address};
use crate::{link, machine};

const FORWARDING_OWNER: &str = "sandboxes";
const START_TIME: Duration = Duration::from_secs(60);
const STOP_TIME: Duration = Duration::from_secs(10);
/// How often the public address is looked up while a sandbox runs.
const ADDRESS_AGE: Duration = Duration::from_secs(600);
const ADDRESS_RETRY: Duration = Duration::from_secs(10);
const DAY: u64 = 24 * 3600;
/// Each stays at least this long: it may have been stopped for want of room or
/// memory, and not by the one who works in it.
const LEAST_KEPT: u64 = 3600;
/// How often the load of the sandboxes is measured.
const LIFE_CHECK: Duration = Duration::from_secs(30);
/// A sandbox can fill a disk within seconds.
const STORAGE_CHECK: Duration = Duration::from_secs(2);
/// Below this, the server itself is in trouble, and sandboxes give way.
const LEAST_MEMORY_MIB: u64 = 512;
const IMAGE_CHECK: Duration = Duration::from_secs(3600);
const IMAGE_RETRY: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Phase {
    Starting,
    Running,
    Stopping,
    Stopped,
    /// Its record can't be read. It can only be deleted.
    Damaged,
}

struct Running {
    interface: Interface,
    slot: u16,
    link: Link,
    /// What the rules in place allow, never more than the settings do.
    reach: Reach,
    phase: Phase,
    memory_mib: u64,
    owner: Option<String>,
    life: Life,
}

/// A sandbox as others see it.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Shown {
    #[serde(flatten)]
    pub record: Record,
    pub phase: Phase,
    /// Whether the home's public address is still unknown, so that a sandbox
    /// has no internet yet.
    pub waits_for_internet: bool,
    /// When it is stopped, if nothing happens until then.
    pub stops_at: Option<u64>,
    /// When it is deleted, if it isn't started before.
    pub deleted_at: Option<u64>,
}

struct State {
    firewall: Firewall,
    range: Option<Range>,
    uplink: Option<Uplink>,
    public: PublicAddress,
    /// When to look up the public address, and how often that failed in a row.
    lookup: (Instant, u32),
    running: BTreeMap<String, Running>,
}

pub struct Manager {
    settings: PathBuf,
    images: Images,
    state: Mutex<State>,
    lookup_due: Condvar,
    images_due: Condvar,
}

impl Manager {
    pub fn new(settings: PathBuf, pinned_image: PathBuf) -> Self {
        Self {
            settings,
            images: Images::new(pinned_image),
            state: Mutex::new(State {
                firewall: Firewall::default(),
                range: None,
                uplink: None,
                public: PublicAddress::Unknown,
                lookup: (Instant::now(), 0),
                running: BTreeMap::new(),
            }),
            lookup_due: Condvar::new(),
            images_due: Condvar::new(),
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn settings(&self) -> Result<Settings, Refusal> {
        Settings::read(&self.settings)
    }

    /// # Errors
    ///
    /// When sandboxes are off or their folder can't be read.
    pub fn list(&self) -> Result<Vec<Shown>, Refusal> {
        let settings = self.settings()?;
        let state = self.state();
        let records = Store(&settings).list()?;
        Ok(records
            .into_iter()
            .map(|record| {
                let running = state.running.get(&record.id);
                let resting = if record.damaged {
                    Phase::Damaged
                } else {
                    Phase::Stopped
                };
                Shown {
                    phase: running.map_or(resting, |r| r.phase),
                    stops_at: running.map(|r| {
                        let idle = Duration::from_secs(60 * u64::from(record.span.idle_minutes));
                        let ends = r.life.ends(idle);
                        now() + ends.saturating_duration_since(Instant::now()).as_secs()
                    }),
                    deleted_at: match running {
                        Some(_) => None,
                        None => deletion(&record, record.stopped_at.unwrap_or_else(now)),
                    },
                    waits_for_internet: state.public == PublicAddress::Unknown
                        && running.is_some_and(|r| r.reach > Reach::Nothing),
                    record,
                }
            })
            .collect())
    }

    /// Makes a sandbox, without starting it.
    ///
    /// # Errors
    ///
    /// When it is above a limit or can't be made.
    pub fn create(&self, wish: &Wish) -> Result<Record, Refusal> {
        let settings = self.settings()?;
        wish.check(&settings)?;
        let image = self.images.current(&settings)?;
        let store = Store(&settings);
        // Held, so that two at once can't both take the last place.
        let _state = self.state();
        let existing = store.list()?;
        if existing.len() >= settings.max_existing {
            let most = settings.max_existing;
            return Err(Refusal("too-many", format!("at most {most} can exist")));
        }
        if wish.owner.is_some() {
            let most = settings.max_existing_per_agent;
            if existing.iter().filter(|r| r.owner == wish.owner).count() >= most {
                return Err(Refusal("too-many", format!("at most {most} for one agent")));
            }
        }
        let used: u64 = existing.iter().map(|r| r.disk_gib).sum();
        if used + wish.disk_gib > settings.max_storage_gib {
            let left = settings.max_storage_gib.saturating_sub(used);
            return Err(Refusal("storage-limit", format!("{left} GB are left")));
        }
        store.create(wish, image)
    }

    /// Starts a sandbox and returns when its SSH service answers.
    ///
    /// # Errors
    ///
    /// When it is above a limit, or doesn't start; it is stopped then.
    pub fn start(&self, id: &str) -> Result<(), Refusal> {
        let settings = self.settings()?;
        let image = Store(&settings).read(id)?.image;
        self.images.check(&settings, &image)?;
        {
            let mut state = self.state();
            // It may have been changed meanwhile.
            let record = Store(&settings).read(id)?;
            check_reach(record.reach, &settings)?;
            state.admit(&settings, &record)?;
            let started = state.bring_up(&settings, &record);
            self.lookup_due.notify_all();
            if let Err(e) = started {
                state.give_up(&settings, id);
                return Err(e);
            }
        }
        let ready = machine::wait_until_ready(id, START_TIME);
        let mut state = self.state();
        match (ready, state.running.get_mut(id)) {
            (Ok(()), Some(r)) if r.phase == Phase::Starting => {
                r.phase = Phase::Running;
                Ok(())
            }
            (Err(e), Some(r)) if r.phase == Phase::Starting => {
                state.give_up(&settings, id);
                Err(e)
            }
            _ => Err(Refusal("start-failed", "it was stopped meanwhile".into())),
        }
    }

    /// Shuts a sandbox down, or ends it when that takes longer than ten
    /// seconds.
    ///
    /// # Errors
    ///
    /// When something of it is left running. Its rules stay in place then.
    pub fn stop(&self, id: &str) -> Result<(), Refusal> {
        {
            let mut state = self.state();
            let Some(running) = state.running.get_mut(id) else {
                return Ok(());
            };
            running.phase = Phase::Stopping;
        }
        let asked = Instant::now();
        if machine::ask_to_stop(id).is_ok() {
            while machine::alive(id) && asked.elapsed() < STOP_TIME {
                std::thread::sleep(Duration::from_millis(20));
            }
        }
        let settings = self.settings().ok();
        self.state().take_down(settings.as_ref(), id)
    }

    /// Stops all sandboxes, or all of one agent, each like [`Self::stop`].
    ///
    /// # Errors
    ///
    /// The first of theirs.
    pub fn stop_all(&self, owner: Option<&str>) -> Result<(), Refusal> {
        let ids: Vec<String> = self
            .state()
            .running
            .iter()
            .filter(|(_, r)| owner.is_none() || r.owner.as_deref() == owner)
            .map(|(id, _)| id.clone())
            .collect();
        std::thread::scope(|s| {
            let stops: Vec<_> = ids.iter().map(|id| s.spawn(|| self.stop(id))).collect();
            stops
                .into_iter()
                .map(|stop| {
                    stop.join()
                        .unwrap_or_else(|_| Err(Refusal("internal", String::new())))
                })
                .fold(Ok(()), Result::and)
        })
    }

    /// Stops a sandbox and deletes it with all its files.
    ///
    /// # Errors
    ///
    /// When it can't be stopped, or files are left.
    pub fn delete(&self, id: &str) -> Result<(), Refusal> {
        let settings = self.settings()?;
        let store = Store(&settings);
        if !store.exists(id) {
            return Err(Refusal("not-found", "no such sandbox".into()));
        }
        self.stop(id)?;
        let state = self.state();
        if state.running.contains_key(id) {
            return Err(Refusal("busy", "it was started again".into()));
        }
        self.images_due.notify_all();
        store.delete(id)
    }

    /// Notes that somebody did something with a running sandbox.
    pub fn touch(&self, id: &str) {
        if let Some(r) = self.state().running.get_mut(id) {
            r.life.touch(Instant::now());
        }
    }

    /// Changes how long a sandbox runs and stays.
    ///
    /// # Errors
    ///
    /// When it is above a limit.
    pub fn set_span(&self, id: &str, span: Span) -> Result<(), Refusal> {
        let settings = self.settings()?;
        span.check(&settings)?;
        let store = Store(&settings);
        let _state = self.state();
        let mut record = store.read(id)?;
        record.span = span;
        store.write(&record)
    }

    /// Stops sandboxes when the storage runs low or nobody uses them, and
    /// deletes those whose days are over. Never returns.
    pub fn follow_life(&self) -> ! {
        let mut clock = Clock::start();
        let mut measured = Instant::now();
        loop {
            std::thread::sleep(STORAGE_CHECK);
            let settings = self.settings();
            if let Ok(settings) = &settings {
                self.keep_storage(settings);
            }
            if measured.elapsed() < LIFE_CHECK {
                continue;
            }
            measured = Instant::now();
            if let Ok(settings) = &settings {
                self.stop_due(settings);
                if let Err(e) = self.delete_due(settings, &mut clock) {
                    tracing::warn!(%e, "cannot look for sandboxes whose days are over");
                }
            }
        }
    }

    fn keep_storage(&self, settings: &Settings) {
        let short = match spare_storage(settings) {
            Ok(spare) => spare == 0,
            Err(e) => {
                tracing::warn!(%e, "cannot tell how full the storage is");
                false
            }
        };
        if short && !self.state().running.is_empty() {
            tracing::warn!("stopping all sandboxes, because the storage is almost full");
            if let Err(e) = self.stop_all(None) {
                tracing::warn!(%e, "cannot stop a sandbox");
            }
        }
    }

    /// Stops those nobody uses, and the one unused the longest when the server
    /// is short of memory.
    fn stop_due(&self, settings: &Settings) {
        let store = Store(settings);
        let mut due = BTreeSet::new();
        {
            let mut state = self.state();
            let measured = Instant::now();
            for (id, r) in &mut state.running {
                r.life.measured(measured, machine::load(id));
                let Ok(record) = store.read(id) else {
                    continue;
                };
                let idle = Duration::from_secs(60 * u64::from(record.span.idle_minutes));
                if r.phase == Phase::Running && r.life.ends(idle) <= measured {
                    due.insert(id.clone());
                }
            }
            match memory() {
                Ok(memory) if memory.free < LEAST_MEMORY_MIB => {
                    let running = state.running.iter();
                    let longest_unused = running
                        .filter(|(_, r)| r.phase != Phase::Stopping)
                        .min_by_key(|(_, r)| r.life.last_used());
                    due.extend(longest_unused.map(|(id, _)| id.clone()));
                }
                Ok(_) => {}
                Err(e) => tracing::warn!(%e, "cannot tell how much memory is free"),
            }
        }
        for id in due {
            tracing::info!(id, "stopping a sandbox that is due");
            if let Err(e) = self.stop(&id) {
                tracing::warn!(%e, id, "cannot stop a sandbox");
            }
        }
    }

    /// Lets the days of stopped sandboxes count, and deletes those whose days
    /// are over.
    fn delete_due(&self, settings: &Settings, clock: &mut Clock) -> Result<(), Refusal> {
        let store = Store(settings);
        let state = self.state();
        // Only now, because the stops before can take long.
        let trust = clock.check();
        for mut record in store.list()? {
            let mut done = Ok(());
            if store.is_leaving(&record.id) {
                done = store.delete(&record.id);
            } else if record.damaged || state.running.contains_key(&record.id) {
                continue;
            }
            if record.stopped_at.is_none() && trust.note {
                record.stopped_at = Some(now());
                done = store.write(&record);
            }
            let ends = record.stopped_at.and_then(|at| deletion(&record, at));
            if trust.delete && ends.is_some_and(|at| at <= now()) {
                tracing::info!(id = record.id, "deleting a sandbox whose days are over");
                done = store.delete(&record.id);
                self.images_due.notify_all();
            }
            if let Err(e) = done {
                tracing::warn!(%e, id = record.id, "cannot delete or change a sandbox");
            }
        }
        Ok(())
    }

    /// The state of the image new sandboxes start from.
    ///
    /// # Errors
    ///
    /// When sandboxes are off.
    pub fn image(&self) -> Result<image::Shown, Refusal> {
        self.settings().map(|s| self.images.shown(&s))
    }

    /// Downloads the image now, if it isn't there.
    ///
    /// # Errors
    ///
    /// When sandboxes are off.
    pub fn fetch_image(&self) -> Result<(), Refusal> {
        self.settings()?;
        // Held, so that the call can't come just before the waiting begins.
        let _state = self.state();
        self.images_due.notify_all();
        Ok(())
    }

    /// Keeps the pinned image there while sandboxes are on, and deletes the
    /// ones nobody needs any more. Never returns.
    pub fn follow_images(&self) -> ! {
        let mut failures = 0;
        loop {
            let settings = self.settings();
            let done = settings.and_then(|settings| {
                self.images.fetch(&settings)?;
                let _state = self.state();
                let records = Store(&settings).list()?;
                if records.iter().any(|r| r.damaged) {
                    return Ok(());
                }
                let used: BTreeSet<String> = records.into_iter().map(|r| r.image).collect();
                self.images.tidy(&settings, &used)
            });
            failures = match &done {
                Err(e) if e.0 != "sandboxes-off" => {
                    tracing::warn!(%e, "the image for sandboxes isn't ready");
                    failures + 1
                }
                _ => 0,
            };
            let pause = if failures == 0 {
                IMAGE_CHECK
            } else {
                IMAGE_CHECK.min(IMAGE_RETRY * failures)
            };
            let _ = self.images_due.wait_timeout(self.state(), pause);
        }
    }

    /// Changes what a sandbox may reach, at once when it runs.
    ///
    /// # Errors
    ///
    /// When it isn't allowed, or the rules can't be loaded; all sandboxes are
    /// ended then.
    pub fn set_reach(&self, id: &str, reach: Reach) -> Result<(), Refusal> {
        let settings = self.settings()?;
        let store = Store(&settings);
        check_reach(reach, &settings)?;
        let mut state = self.state();
        let mut record = store.read(id)?;
        record.reach = reach;
        store.write(&record)?;
        state.enforce(&settings)
    }

    /// Checks the rules and the networks around the server, and clears up
    /// after sandboxes that ended by themselves.
    pub fn check(&self) {
        let settings = self.settings();
        let mut state = self.state();
        if state.running.is_empty() {
            return;
        }
        let settings = match settings {
            Ok(settings) => settings,
            Err(e) => {
                tracing::warn!(%e, "ending all sandboxes");
                state.end_all();
                return;
            }
        };
        let ended: Vec<String> = state
            .running
            .iter()
            .filter(|(id, r)| r.phase != Phase::Starting && !machine::alive(id))
            .map(|(id, _)| id.clone())
            .collect();
        for id in ended {
            if let Err(e) = state.take_down(Some(&settings), &id) {
                tracing::warn!(%e, id, "cannot clear up after a sandbox");
            }
        }
        if !state.running.is_empty() {
            let _ = state.enforce(&settings);
        }
        if state.lookup.0 <= Instant::now() {
            self.lookup_due.notify_all();
        }
    }

    /// Keeps the home's public address up to date while sandboxes run. Never
    /// returns.
    pub fn follow_public_address(&self) -> ! {
        let mut state = self.state();
        loop {
            let due = !state.running.is_empty() && state.lookup.0 <= Instant::now();
            let Some(uplink) = state.uplink.clone().filter(|_| due) else {
                state = self
                    .lookup_due
                    .wait(state)
                    .unwrap_or_else(|e| e.into_inner());
                continue;
            };
            drop(state);
            let found = public_address(&uplink);
            state = self.state();
            if state.uplink.as_ref() != Some(&uplink) {
                continue;
            }
            let failures = state.lookup.1 + 1;
            match found {
                Some(address) => {
                    state.public = PublicAddress::Known(address);
                    state.lookup = (Instant::now() + ADDRESS_AGE, 0);
                }
                None => {
                    if failures >= 3 {
                        state.public = PublicAddress::Unknown;
                    }
                    state.lookup = (Instant::now() + ADDRESS_RETRY, failures);
                }
            }
            if !state.running.is_empty() {
                match self.settings() {
                    Ok(settings) => drop(state.enforce(&settings)),
                    Err(_) => state.end_all(),
                }
            }
        }
    }
}

impl State {
    /// Whether there is room for one more, by the limits and in fact.
    fn admit(&self, settings: &Settings, record: &Record) -> Result<(), Refusal> {
        if self.running.contains_key(&record.id) {
            return Err(Refusal(
                "busy",
                "it runs already, or is about to stop".into(),
            ));
        }
        let most = settings.max_running;
        if self.running.len() >= most {
            return Err(Refusal("too-many", format!("at most {most} can run")));
        }
        let most = settings.max_running_per_agent;
        if record.owner.is_some()
            && self
                .running
                .values()
                .filter(|r| r.owner == record.owner)
                .count()
                >= most
        {
            return Err(Refusal(
                "too-many",
                format!("at most {most} can run for one agent"),
            ));
        }
        let used: u64 = self.running.values().map(|r| r.memory_mib).sum();
        if used + record.memory_mib > settings.max_memory_mib {
            let left = settings.max_memory_mib.saturating_sub(used);
            return Err(Refusal("memory-limit", format!("{left} MB are left")));
        }
        let Memory { total, free } = memory()?;
        let still_to_take: u64 = self
            .running
            .iter()
            .map(|(id, r)| r.memory_mib.saturating_sub(machine::memory_used_mib(id)))
            .sum();
        if free < record.memory_mib + still_to_take + (total / 10).max(1024) {
            return Err(Refusal("memory-short", "not enough free memory".into()));
        }
        if spare_storage(settings)? < GIB {
            return Err(Refusal(
                "storage-short",
                "the storage is almost full".into(),
            ));
        }
        if !std::path::Path::new("/dev/kvm").exists() {
            return Err(Refusal(
                "no-virtualization",
                "turn on Intel VT-x or AMD-V in the computer's BIOS".into(),
            ));
        }
        Ok(())
    }

    fn bring_up(&mut self, settings: &Settings, record: &Record) -> Result<(), Refusal> {
        let unclear = || Refusal("internal", "no place for its network".into());
        let interface = Interface::of_sandbox(&record.id).ok_or_else(unclear)?;
        let slot = (0..Range::SLOTS)
            .find(|slot| self.running.values().all(|r| r.slot != *slot))
            .ok_or_else(unclear)?;
        // The first one decides where all addresses are.
        if self.running.is_empty() {
            self.range = Range::choose(&Surroundings::read()?.routes);
            if self.lookup.0 <= Instant::now() {
                self.public = PublicAddress::Unknown;
            }
        }
        let link = self.range.and_then(|r| r.link(slot)).ok_or_else(unclear)?;
        self.running.insert(
            record.id.clone(),
            Running {
                interface: interface.clone(),
                slot,
                link,
                reach: record.reach,
                phase: Phase::Starting,
                memory_mib: record.memory_mib,
                owner: record.owner.clone(),
                life: Life::new(Instant::now()),
            },
        );
        Store(settings).write(&Record {
            stopped_at: None,
            ..record.clone()
        })?;
        self.load(settings)?;
        link::connect(&interface, link, machine::uid(slot))?;
        self.open()?;
        machine::limit_all(settings)?;
        machine::start(settings, record, &interface, link, slot)
    }

    /// Loads the rules for everything that runs, and cuts the connections of
    /// a sandbox that may reach less than before.
    fn load(&mut self, settings: &Settings) -> Result<(), Refusal> {
        let around = Surroundings::read()?;
        let range = self
            .range
            .filter(|r| !r.overlaps(&around.routes))
            .ok_or_else(|| {
                Refusal(
                    "network-changed",
                    "the server joined a network with the sandboxes' addresses".into(),
                )
            })?;
        if self.uplink != around.uplink {
            self.uplink = around.uplink;
            self.public = PublicAddress::Unknown;
            self.lookup = (Instant::now(), 0);
        }
        let allowed = if settings.home_allowed {
            Reach::InternetAndHome
        } else {
            Reach::Internet
        };
        let store = Store(settings);
        let mut lowered = Vec::new();
        for (id, r) in &mut self.running {
            let wanted = store.read(id).map_or(Reach::Nothing, |record| record.reach);
            let reach = wanted.min(allowed);
            if reach < r.reach {
                lowered.push(r.link);
            }
            r.reach = reach;
        }
        let policy = Policy {
            range,
            sandboxes: self
                .running
                .values()
                .map(|r| Sandbox {
                    interface: r.interface.clone(),
                    address: r.link.sandbox,
                    reach: r.reach,
                })
                .collect(),
            uplinks: self.uplink.iter().map(|u| u.interface.clone()).collect(),
            home: around.home,
            other: around.routes,
            public_address: self.public,
        };
        self.firewall.ensure(&policy)?;
        for link in lowered {
            firewall::forget_connections(link.sandbox)?;
        }
        Ok(())
    }

    /// Lets the sandboxes' packets pass the server. Only once the rules are
    /// in place, because these exceptions know no limits.
    fn open(&self) -> Result<(), Refusal> {
        let uplink = self.uplink.as_ref().map(|u| &u.interface);
        let names: Vec<&str> = uplink.map(Interface::as_str).into_iter().collect();
        Forwarding::system().set(FORWARDING_OWNER, &names)?;
        firewall::set_docker_rules(&crate::network::docker_user_rules(uplink))
    }

    /// Brings the rules up to date, or ends every sandbox.
    fn enforce(&mut self, settings: &Settings) -> Result<(), Refusal> {
        if self.running.is_empty() {
            return Ok(());
        }
        let done = self.load(settings).and_then(|()| self.open());
        if let Err(e) = &done {
            tracing::error!(%e, "ending all sandboxes, because their rules can't be kept");
            self.end_all();
        }
        done
    }

    /// Clears up after a start that failed.
    fn give_up(&mut self, settings: &Settings, id: &str) {
        if let Err(e) = self.take_down(Some(settings), id) {
            tracing::error!(%e, id, "cannot clear up after a failed start");
        }
    }

    /// Ends a sandbox and removes its network, then its rules.
    fn take_down(&mut self, settings: Option<&Settings>, id: &str) -> Result<(), Refusal> {
        let Some(r) = self.running.get(id) else {
            return Ok(());
        };
        let address = r.link.sandbox;
        machine::end(id)?;
        link::disconnect(r.interface.as_str())?;
        firewall::forget_counters(&r.interface);
        self.running.remove(id);
        let kept = match settings {
            _ if self.running.is_empty() => self.close(),
            Some(settings) => self.enforce(settings),
            None => Ok(()),
        };
        firewall::forget_connections(address)?;
        kept
    }

    /// Takes everything back that [`Self::load`] and [`Self::open`] did.
    fn close(&mut self) -> Result<(), Refusal> {
        firewall::set_docker_rules(&[])?;
        Forwarding::system().set(FORWARDING_OWNER, &[])?;
        self.firewall.remove()
    }

    fn end_all(&mut self) {
        // All machines end before anything slow is done for the first.
        std::thread::scope(|s| {
            for id in self.running.keys() {
                s.spawn(|| machine::end(id));
            }
        });
        for (id, r) in std::mem::take(&mut self.running) {
            let done = machine::end(&id)
                .and_then(|()| link::disconnect(r.interface.as_str()))
                .and_then(|()| firewall::forget_connections(r.link.sandbox));
            if let Err(e) = done {
                tracing::error!(%e, id, "a sandbox is not completely gone");
                self.running.insert(id, r);
            }
        }
        if self.running.is_empty()
            && let Err(e) = self.close()
        {
            tracing::error!(%e, "cannot remove the sandboxes' rules");
        }
    }
}

struct Memory {
    total: u64,
    free: u64,
}

/// The server's memory in MiB.
fn memory() -> Result<Memory, Refusal> {
    let memory = std::fs::read_to_string("/proc/meminfo")?;
    let mib = |what: &str| -> Option<u64> {
        let line = memory.lines().find_map(|l| l.strip_prefix(what))?;
        Some(line.trim().strip_suffix(" kB")?.parse::<u64>().ok()? / 1024)
    };
    match (mib("MemTotal:"), mib("MemAvailable:")) {
        (Some(total), Some(free)) => Ok(Memory { total, free }),
        _ => Err(Refusal("internal", "free memory is unknown".into())),
    }
}

/// When a sandbox is deleted that stopped at `stopped`. A damaged one waits for
/// a person.
fn deletion(record: &Record, stopped: u64) -> Option<u64> {
    let kept = DAY * u64::from(record.span.keep_days);
    (!record.damaged).then(|| stopped + kept.max(LEAST_KEPT))
}

/// Removes everything a service that ended has left running.
///
/// # Errors
///
/// When something is still there. The rules stay in place then.
pub fn clean_up() -> Result<(), Refusal> {
    let left = machine::remains();
    std::thread::scope(|s| {
        for id in &left {
            s.spawn(|| machine::end(id));
        }
    });
    for id in &left {
        machine::end(id)?;
    }
    let ours = |folder: &str| -> Vec<String> {
        std::fs::read_dir(folder)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| e.file_name().into_string().ok())
            .filter(|n| n.starts_with(INTERFACE_PREFIX))
            .collect()
    };
    let mut addresses = Vec::new();
    for name in ours("/sys/class/net") {
        let shown = run("ip", &["-j", "-4", "addr", "show", "dev", &name])?;
        let shown: serde_json::Value =
            serde_json::from_str(&shown).map_err(|e| Refusal("internal", e.to_string()))?;
        let server = shown[0]["addr_info"][0]["local"].as_str().unwrap_or("");
        if let Ok(server) = server.parse::<std::net::Ipv4Addr>() {
            addresses.push(std::net::Ipv4Addr::from_bits(server.to_bits() + 1));
        }
        link::disconnect(&name)?;
    }
    for name in ours("/run/netns") {
        link::disconnect(&name)?;
    }
    for address in addresses {
        firewall::forget_connections(address)?;
    }
    firewall::set_docker_rules(&[])?;
    Forwarding::system().set(FORWARDING_OWNER, &[])?;
    Firewall::default().remove()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stopped_sandbox_stays_at_least_an_hour() {
        let record = |days: u32| -> Record {
            serde_json::from_value(serde_json::json!({
                "id": "aaaaaaaa", "name": "a", "cpus": 1, "memoryMib": 512, "diskGib": 5,
                "reach": "nothing", "image": "", "hostKey": "", "owner": null,
                "idleMinutes": 30, "keepDays": days, "createdAt": 0, "stoppedAt": 0,
            }))
            .unwrap()
        };
        assert_eq!(deletion(&record(0), 100), Some(3700));
        assert_eq!(deletion(&record(1), 100), Some(100 + DAY));
    }
}
