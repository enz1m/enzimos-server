//! One installation, from the first question to the last page. Every way to
//! install (graphical, text, another computer) shows this state and sends its
//! choices here, so the rules hold for all of them.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::disk::Found;
use crate::engine::{Failure, Installed, Step};
use crate::plan::{self, Answers, Eligibility, Network, Plan};
use crate::texts::{LANGUAGES, Text};

/// How long the person at the server can still stop an installation that was
/// started from another computer.
const COUNTDOWN: Duration = Duration::from_secs(20);

pub trait Machine: Send + Sync {
    fn disks(&self) -> Result<Vec<Found>, String>;
    fn install(&self, plan: &Plan, report: &dyn Fn(Step, u8)) -> Result<Installed, Failure>;
    /// Uses this keyboard on the server's own screen from now on.
    fn keyboard(&self, keyboard: &'static crate::keyboards::Keyboard);
    fn power(&self, action: Power);
    fn log(&self, recovery_key: Option<&str>) -> String;
    fn has_tpm(&self) -> bool;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Power {
    Restart,
    Off,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Way {
    /// The graphical installer on the server's own screen.
    Screen,
    Web,
    Text,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Who {
    Here,
    Elsewhere,
}

/// What a person has chosen so far. Kept here, so that a page that was closed
/// or a screen that started again goes on where it was.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Draft {
    pub encrypted: bool,
    pub language: String,
    pub keyboard: String,
    #[serde(default)]
    pub disk: String,
    pub hostname: String,
    pub network: Network,
    /// The zone of the computer that installs; UTC when it isn't known.
    #[serde(default)]
    pub time_zone: String,
    #[serde(default)]
    pub page: String,
}

impl Default for Draft {
    fn default() -> Self {
        Self {
            encrypted: true,
            language: "en".into(),
            keyboard: crate::keyboards::DEFAULT.into(),
            disk: String::new(),
            hostname: "tower".into(),
            network: Network::Automatic,
            time_zone: String::new(),
            page: String::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DiskView {
    /// Its `/dev/disk/by-id/` path, which a plan names it by.
    pub id: String,
    pub name: String,
    pub model: String,
    pub serial: String,
    pub size: String,
    pub kind: Text,
    pub holds: Text,
    /// Why it can't be the boot disk.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub refused: Option<Text>,
    /// What has to be typed to erase it, when it holds something.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub erase: Option<Text>,
    /// The pools and RAIDs on it that have other disks too.
    pub pools: Vec<String>,
    /// It holds encrypted data, which may belong to a pool with other disks.
    pub locked: bool,
    /// See [`Found::seen`]. An installation names the one that was on the page.
    pub seen: String,
}

impl DiskView {
    /// Erasing one of them harms what the other holds.
    pub fn shares_pool(&self, other: &Self) -> bool {
        self.pools.iter().any(|pool| other.pools.contains(pool))
    }
}

fn view(found: &Found) -> DiskView {
    let disk = &found.disk;
    let (refused, erase) = match plan::eligibility(disk, found.mounted) {
        Eligibility::Empty => (None, None),
        Eligibility::HasData(_) => (None, Some(plan::erase_word(disk))),
        Eligibility::Refused(why) => (Some(why), None),
    };
    let kind = match (disk.disk.transport.as_str(), disk.disk.rotational) {
        ("usb", _) => "disk-kind-usb",
        ("nvme", _) => "disk-kind-nvme",
        ("virtio", _) => "disk-kind-virtual",
        (_, true) => "disk-kind-hdd",
        _ => "disk-kind-ssd",
    };
    DiskView {
        id: disk.by_id.clone(),
        name: disk.disk.name.clone(),
        model: disk.disk.model.clone(),
        serial: disk.disk.serial.clone(),
        size: plan::size(disk.disk.size_bytes),
        kind: Text::new(kind),
        holds: plan::holds(&disk.role),
        refused,
        pools: found.pools.clone(),
        locked: found.locked,
        erase,
        seen: found.seen.clone(),
    }
}

pub enum Phase {
    Choosing,
    /// Started from another computer; the server's screen can still stop it.
    Countdown {
        plan: Box<Plan>,
        begins: Instant,
        from: String,
    },
    Installing {
        encrypted: bool,
        step: Step,
        percent: u8,
    },
    Failed(Failure),
    Done(Installed),
    Over(Power),
}

impl Phase {
    pub fn steps(&self) -> Vec<Step> {
        let encrypted = match self {
            Self::Countdown { plan, .. } => plan.encrypted,
            Self::Installing { encrypted, .. } => *encrypted,
            _ => true,
        };
        Step::ALL
            .into_iter()
            .filter(|step| encrypted || !matches!(step, Step::Protect | Step::Encrypt))
            .collect()
    }
}

pub struct State {
    pub way: Way,
    pub draft: Draft,
    pub disks: Vec<DiskView>,
    pub phase: Phase,
    /// Why an installation went back to the review.
    pub notice: Option<Text>,
    /// The person at the server has the recovery key.
    pub key_written: bool,
    /// When the installation succeeded.
    pub finished: Option<Instant>,
}

/// What a person confirmed on the last page.
#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Confirmed {
    /// The disk they saw: another window may have chosen a different one since.
    pub disk: String,
    pub seen: String,
    /// What they typed for a disk that holds data.
    pub erase: String,
    #[serde(default)]
    pub erase_pool: bool,
    pub protection: Protection,
}

#[derive(Clone, Deserialize)]
pub struct Protection {
    pub encrypted: bool,
    #[serde(default)]
    pub passphrase: String,
    #[serde(default)]
    pub confirmation: String,
}

pub struct Session {
    pub machine: Arc<dyn Machine>,
    state: Mutex<State>,
}

impl Session {
    pub fn new(machine: Arc<dyn Machine>, way: Way) -> Arc<Self> {
        Arc::new(Self {
            machine,
            state: Mutex::new(State {
                way,
                draft: Draft::default(),
                disks: vec![],
                phase: Phase::Choosing,
                notice: None,
                key_written: false,
                finished: None,
            }),
        })
    }

    pub fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn look(&self) {
        let disks = self.machine.disks().unwrap_or_else(|e| {
            crate::engine::log(&format!("reading the disks: {e}"));
            vec![]
        });
        self.state().disks = disks.iter().map(view).collect();
    }

    pub fn choose(&self, draft: Draft) -> Result<(), Text> {
        let keyboard =
            crate::keyboards::find(&draft.keyboard).ok_or(Text::new("problem-keyboard"))?;
        let known = LANGUAGES.iter().any(|(tag, ..)| *tag == draft.language);
        let mut state = self.state();
        if !known || !matches!(state.phase, Phase::Choosing) {
            return Ok(());
        }
        let changed = state.draft.keyboard != draft.keyboard;
        if state.draft.disk != draft.disk {
            state.notice = None;
        }
        state.draft = draft;
        drop(state);
        if changed {
            self.machine.keyboard(keyboard);
        }
        Ok(())
    }

    /// Checks the name and the network, before the last page asks for them.
    pub fn check(&self) -> Result<(), Text> {
        let draft = self.state().draft.clone();
        plan::checked_name(&draft.hostname)?;
        plan::check_network(&draft.network)?;
        if let Some(warning) = plan::outside_network(&draft.network) {
            return Err(warning);
        }
        Ok(())
    }

    /// Starts the installation of the draft, unless the disk isn't the reviewed one any more. From
    /// another computer it begins after a countdown that the server's own screen shows.
    pub fn begin(self: &Arc<Self>, who: Who, from: &str, confirmed: Confirmed) -> Result<(), Text> {
        let protection = confirmed.protection;
        let disks = self.machine.disks().map_err(|e| {
            crate::engine::log(&format!("reading the disks: {e}"));
            Text::new("problem-disk-gone")
        })?;
        let mut state = self.state();
        if !matches!(state.phase, Phase::Choosing) {
            return Ok(());
        }
        state.notice = None;
        if state.draft.disk != confirmed.disk {
            return Err(Text::new("problem-disk-other"));
        }
        if disks
            .iter()
            .any(|d| d.disk.by_id == confirmed.disk && d.seen != confirmed.seen)
        {
            state.disks = disks.iter().map(view).collect();
            state.notice = Some(Text::new("problem-disk-review"));
            return Ok(());
        }
        let mut plan = plan::plan(
            &disks,
            &Answers {
                disk: state.draft.disk.clone(),
                hostname: state.draft.hostname.clone(),
                network: state.draft.network.clone(),
                erase: Some(confirmed.erase),
                erase_pool: confirmed.erase_pool,
                keyboard: Some(state.draft.keyboard.clone()),
                time_zone: Some(state.draft.time_zone.clone()),
                after: None,
            },
        )?;
        if protection.encrypted != state.draft.encrypted {
            return Err(Text::new("problem-request"));
        }
        plan.encrypted = protection.encrypted;
        if plan.encrypted && !self.machine.has_tpm() {
            if !enzimos_server_system::disk_passphrase::valid(
                &protection.passphrase,
                &plan.keyboard.unavailable(),
            ) {
                return Err(Text::new("disk-rule"));
            }
            if protection.passphrase != protection.confirmation {
                return Err(Text::new("problem-passphrase"));
            }
            plan.passphrase = Some(plan::Secret(protection.passphrase.into()));
        }
        crate::engine::log(&serde_json::to_string(&plan).unwrap_or_default());
        state.key_written = false;
        let begins = Instant::now()
            + match who {
                Who::Here => Duration::ZERO,
                Who::Elsewhere => COUNTDOWN,
            };
        state.phase = Phase::Countdown {
            plan: Box::new(plan),
            begins,
            from: from.to_owned(),
        };
        drop(state);
        let session = Arc::clone(self);
        std::thread::spawn(move || session.write(begins));
        Ok(())
    }

    /// Waits for `begins` and installs, unless the countdown was stopped.
    fn write(&self, begins: Instant) {
        std::thread::sleep(begins.saturating_duration_since(Instant::now()));
        let plan = {
            let mut state = self.state();
            let Phase::Countdown {
                plan, begins: due, ..
            } = &state.phase
            else {
                return;
            };
            if *due != begins {
                return;
            }
            let plan = plan.clone();
            state.phase = Phase::Installing {
                encrypted: plan.encrypted,
                step: Step::Check,
                percent: 0,
            };
            plan
        };
        let result = self.machine.install(&plan, &|step, percent| {
            self.state().phase = Phase::Installing {
                step,
                percent,
                encrypted: plan.encrypted,
            };
        });
        let mut state = self.state();
        state.phase = match result {
            Ok(installed) => {
                state.finished = Some(Instant::now());
                Phase::Done(installed)
            }
            Err(failure) if failure.disk_changed() => {
                drop(state);
                self.review_again();
                return;
            }
            Err(failure) => Phase::Failed(failure),
        };
    }

    /// Nothing was written, because the disk isn't the reviewed one any more.
    fn review_again(&self) {
        self.look();
        let mut state = self.state();
        let id = &state.draft.disk;
        let usable = state
            .disks
            .iter()
            .any(|d| d.id == *id && d.refused.is_none());
        let (page, notice) = if usable {
            ("review", "problem-disk-review")
        } else {
            ("disk", "problem-disk-changed")
        };
        state.draft.page = page.into();
        state.notice = Some(Text::new(notice));
        state.phase = Phase::Choosing;
    }

    /// Stops a countdown. Once the disk is being written there is no way back.
    pub fn stop(&self) {
        let mut state = self.state();
        if matches!(state.phase, Phase::Countdown { .. }) {
            state.phase = Phase::Choosing;
        }
    }

    /// Back to choosing a disk after a failure.
    pub fn again(&self) {
        {
            let mut state = self.state();
            if !matches!(state.phase, Phase::Failed(_)) {
                return;
            }
            state.phase = Phase::Choosing;
            state.draft.disk.clear();
            state.draft.page = "disk".into();
        }
        self.look();
    }

    pub fn go(&self, way: Way) {
        let mut state = self.state();
        if matches!(state.phase, Phase::Choosing | Phase::Failed(_)) {
            state.way = way;
        }
    }

    pub fn key_written(&self) {
        self.state().key_written = true;
    }

    /// Restarts or switches off, once an installation is over. The recovery key is shown only
    /// once, so somebody must have written it down, or say with `without_key` that a new one will
    /// be made later. Only TPM installations allow skipping it.
    pub fn power(&self, action: Power, without_key: bool) -> Result<(), Text> {
        let mut state = self.state();
        let allowed = match &state.phase {
            Phase::Done(installed) => {
                installed.recovery_key.is_none()
                    || state.key_written
                    || (installed.tpm && without_key)
            }
            Phase::Failed(failure) => {
                failure.recovery_key.is_none() || state.key_written || without_key
            }
            _ => return Ok(()),
        };
        if !allowed {
            return Err(Text::new("problem-key"));
        }
        state.phase = Phase::Over(action);
        drop(state);
        let machine = Arc::clone(&self.machine);
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(2));
            machine.power(action);
        });
        Ok(())
    }

    pub fn log(&self) -> String {
        let state = self.state();
        let key = match &state.phase {
            Phase::Done(installed) => installed.recovery_key.as_deref().map(String::as_str),
            Phase::Failed(failure) => failure.recovery_key.as_ref().map(|key| key.0.as_str()),
            _ => None,
        };
        self.machine.log(key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use enzimos_server_protocol::{Disk, DiskHealth, DiskRole, StorageDisk};
    use std::sync::atomic::{AtomicU32, Ordering};

    /// The disk is connected again each time the number goes up.
    struct Fake(AtomicU32);
    impl Machine for Fake {
        fn disks(&self) -> Result<Vec<Found>, String> {
            Ok(vec![Found {
                disk: StorageDisk {
                    disk: Disk {
                        name: "sda".into(),
                        id: "A".into(),
                        model: "Disk".into(),
                        serial: "SERIAL-A".into(),
                        size_bytes: 64_000_000_000,
                        rotational: false,
                        transport: "sata".into(),
                        health: DiskHealth::Good,
                        health_notes: vec![],
                        temperature_celsius: None,
                        power_on_hours: None,
                        asleep: false,
                        slot: None,
                    },
                    role: DiskRole::Empty,
                    by_id: "/dev/disk/by-id/a".into(),
                    identity_shared: false,
                    silent: false,
                },
                mounted: false,
                sequence: String::new(),
                seen: self.0.load(Ordering::Relaxed).to_string(),
                pools: vec![],
                locked: false,
            }])
        }
        fn install(&self, _: &Plan, _: &dyn Fn(Step, u8)) -> Result<Installed, Failure> {
            panic!("a stopped installation must not write");
        }
        fn keyboard(&self, _: &'static crate::keyboards::Keyboard) {}
        fn power(&self, _: Power) {}
        fn log(&self, _: Option<&str>) -> String {
            String::new()
        }
        fn has_tpm(&self) -> bool {
            true
        }
    }

    #[test]
    fn an_installation_needs_the_reviewed_disk_and_can_be_stopped() {
        let fake = Arc::new(Fake(AtomicU32::new(1)));
        let session = Session::new(Arc::<Fake>::clone(&fake), Way::Web);
        let disk = "/dev/disk/by-id/a";
        session.state().draft.disk = disk.into();
        let begin = |disk: &str| {
            let confirmed = Confirmed {
                disk: disk.into(),
                seen: "1".into(),
                erase: String::new(),
                erase_pool: false,
                protection: Protection {
                    encrypted: true,
                    passphrase: String::new(),
                    confirmation: String::new(),
                },
            };
            session.begin(Who::Elsewhere, "laptop", confirmed)
        };
        let other = begin("/dev/disk/by-id/b");
        assert_eq!(other.unwrap_err().key, "problem-disk-other");
        fake.0.store(2, Ordering::Relaxed);
        begin(disk).unwrap();
        {
            let state = session.state();
            assert!(matches!(state.phase, Phase::Choosing));
            assert_eq!(state.notice.as_ref().unwrap().key, "problem-disk-review");
            assert_eq!(state.disks[0].seen, "2");
        }
        fake.0.store(1, Ordering::Relaxed);
        begin(disk).unwrap();
        let Phase::Countdown { begins, .. } = session.state().phase else {
            panic!("no countdown");
        };
        assert!(begins > Instant::now());
        session.stop();
        session.write(Instant::now());
        session.write(begins.min(Instant::now()));
        assert!(matches!(session.state().phase, Phase::Choosing));
    }
}
