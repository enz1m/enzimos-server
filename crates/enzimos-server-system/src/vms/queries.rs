//! Read-only VM queries.

use std::collections::{BTreeMap, VecDeque};
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use enzimos_server_protocol::{
    PoolKind, VmBackup, VmConfig, VmDetails, VmDiskSource, VmDiskUsage, VmJobSummary, VmSample,
    VmSnapshot, VmState, VmStats, VmSummary, VmsOverview,
};
use enzimos_server_vms::layout::{self, VmPaths};
use enzimos_server_vms::stats::Reading;
use enzimos_server_vms::{host, names, validate};
use serde_json::{Value, json};

use super::Vms;
use super::ops::{clones_of, labels};
use crate::operation::Refusal;
use crate::query::Query;
use crate::storage::{param_str, try_run};

/// Five minutes of samples at the fastest polling interval.
const HISTORY: usize = 150;
/// Duration of fast polling after a list or live graph request.
const WATCH: Duration = Duration::from_secs(60);

const ADDRESS_TTL: Duration = Duration::from_secs(15);

struct AddressEntry {
    uuid: String,
    state: VmState,
    result: OnceLock<(Instant, Vec<String>)>,
}

/// Live figures and recent samples for the history collector.
#[derive(Default)]
pub struct StatsState {
    watched_until: Option<Instant>,
    addresses: BTreeMap<String, Arc<AddressEntry>>,
    previous: BTreeMap<String, (Instant, Reading)>,
    pub history: BTreeMap<String, VecDeque<VmSample>>,
}

impl StatsState {
    fn address_lookup(
        &mut self,
        config: &VmConfig,
        state: VmState,
        now: Instant,
    ) -> Option<Arc<AddressEntry>> {
        if !matches!(state, VmState::Running | VmState::Paused) {
            self.addresses.remove(&config.name);
            return None;
        }
        if let Some(entry) = self.addresses.get(&config.name)
            && entry.uuid == config.uuid
            && entry.state == state
            && entry
                .result
                .get()
                .is_none_or(|(at, _)| now.duration_since(*at) < ADDRESS_TTL)
        {
            return Some(entry.clone());
        }
        let lookup = Arc::new(AddressEntry {
            uuid: config.uuid.clone(),
            state,
            result: OnceLock::new(),
        });
        self.addresses.insert(config.name.clone(), lookup.clone());
        Some(lookup)
    }

    pub fn watching(&self) -> bool {
        self.watched_until.is_some_and(|t| t > Instant::now())
    }
}

fn addresses(vms: &Vms, config: &VmConfig, state: VmState) -> Vec<String> {
    let lookup =
        vms.stats
            .lock()
            .expect("stats lock")
            .address_lookup(config, state, Instant::now());
    let Some(lookup) = lookup else {
        return Vec::new();
    };
    // Concurrent list and detail requests share discovery without holding the sampler lock.
    let (_, values) = lookup.result.get_or_init(|| {
        let values = vms.addresses(&config.name);
        (Instant::now(), values)
    });
    values.clone()
}

/// Takes one sample of every running VM.
pub fn sample(vms: &Vms) {
    let Some(out) = try_run(
        "virsh",
        &[
            "-c",
            "qemu:///system",
            "-q",
            "domstats",
            "--raw",
            "--list-active",
            "--state",
            "--cpu-total",
            "--balloon",
            "--vcpu",
            "--block",
            "--interface",
        ],
    ) else {
        return;
    };
    let readings = enzimos_server_vms::stats::parse(&out);
    let now = Instant::now();
    let at = super::now();
    let mut state = vms.stats.lock().expect("stats lock");
    state.addresses.retain(|name, entry| {
        readings
            .get(name)
            .is_some_and(|r| super::state_of(r.state) == entry.state)
    });
    state.previous.retain(|name, _| readings.contains_key(name));
    state.history.retain(|name, _| readings.contains_key(name));
    for (name, reading) in readings {
        if let Some((then, before)) = state.previous.get(&name) {
            let seconds = now.duration_since(*then).as_secs_f64();
            let s = enzimos_server_vms::stats::sample(at, before, &reading, seconds);
            let history = state.history.entry(name.clone()).or_default();
            history.push_back(s);
            while history.len() > HISTORY || history.front().is_some_and(|s| at - s.at >= 300) {
                history.pop_front();
            }
        }
        state.previous.insert(name, (now, reading));
    }
}

/// A VM's snapshots, oldest first.
pub fn snapshots(paths: &VmPaths) -> Vec<VmSnapshot> {
    let labels = labels(paths);
    let mut out: Vec<VmSnapshot> = match paths.kind {
        PoolKind::Zfs => try_run(
            "zfs",
            &[
                "list",
                "-H",
                "-p",
                "-t",
                "snapshot",
                "-d",
                "1",
                "-o",
                "name,used",
                &paths.dataset(),
            ],
        )
        .unwrap_or_default()
        .lines()
        .filter_map(|l| {
            let mut f = l.split('\t');
            let id = f.next()?.rsplit_once('@')?.1.to_owned();
            let used = f.next().and_then(|u| u.parse().ok()).unwrap_or(0);
            let created_at = names::parse_snapshot_id(&id)?;
            Some((id, created_at, used))
        })
        .map(|(id, created_at, used)| {
            let label = labels.get(&id).cloned().unwrap_or_default();
            VmSnapshot {
                id,
                label: label.label,
                created_at,
                while_running: label.while_running,
                used_bytes: used,
            }
        })
        .collect(),
        PoolKind::Btrfs | PoolKind::Array => std::fs::read_dir(paths.snapshot_dir())
            .map(|rd| {
                rd.flatten()
                    .filter_map(|e| e.file_name().into_string().ok())
                    .filter_map(|id| {
                        let created_at = names::parse_snapshot_id(&id)?;
                        let label = labels.get(&id).cloned().unwrap_or_default();
                        Some(VmSnapshot {
                            id,
                            label: label.label,
                            created_at,
                            while_running: label.while_running,
                            used_bytes: 0,
                        })
                    })
                    .collect()
            })
            .unwrap_or_default(),
    };
    out.sort_by_key(|s| s.created_at);
    out
}

/// Space each managed volume takes on the pool.
pub fn disk_usage(config: &VmConfig, paths: &VmPaths) -> Vec<VmDiskUsage> {
    config
        .disks
        .iter()
        .filter_map(|d| {
            let VmDiskSource::Volume { format, .. } = d.source else {
                return None;
            };
            let used_bytes = match paths.kind {
                PoolKind::Zfs => try_run(
                    "zfs",
                    &[
                        "get",
                        "-H",
                        "-p",
                        "-o",
                        "value",
                        "used",
                        &paths.volume_dataset(&d.id),
                    ],
                )
                .and_then(|v| v.trim().parse().ok())
                .unwrap_or(0),
                PoolKind::Btrfs | PoolKind::Array => {
                    std::fs::metadata(paths.volume_path(&d.id, format))
                        .map(|m| m.blocks() * 512)
                        .unwrap_or(0)
                }
            };
            Some(VmDiskUsage {
                disk: d.id.clone(),
                used_bytes,
            })
        })
        .collect()
}

/// Every backup of `vm` (or of all VMs for `None`) on every pool, newest
/// first.
pub fn backups(vms: &Vms, vm: Option<&str>) -> Vec<VmBackup> {
    let mut out = Vec::new();
    for (pool, _) in vms.pools() {
        if super::trust::named_state(&pool, super::trust::BACKUPS) != super::trust::Root::Trusted {
            continue;
        }
        let base = layout::backups_dir(&pool);
        let Ok(names) = std::fs::read_dir(&base) else {
            continue;
        };
        for vm_dir in names.flatten() {
            let name = vm_dir.file_name().to_string_lossy().into_owned();
            if vm.is_some_and(|v| v != name) || !names::valid_vm_name(&name) {
                continue;
            }
            let Ok(stamps) = std::fs::read_dir(vm_dir.path()) else {
                continue;
            };
            for stamp in stamps.flatten() {
                let stamp = stamp.file_name().to_string_lossy().into_owned();
                let id = layout::backup_id(&pool, &name, &stamp);
                if layout::parse_backup_id(&id).is_none() {
                    continue;
                }
                let dir = layout::backup_dir(&pool, &name, &stamp);
                let manifest = super::jobs::read_manifest(&dir);
                let created_at = jiff::civil::DateTime::strptime("%Y%m%d-%H%M%S", &stamp)
                    .ok()
                    .and_then(|d| d.to_zoned(jiff::tz::TimeZone::UTC).ok())
                    .map(|z| z.timestamp().as_second())
                    .unwrap_or(0);
                let (files, complete) = match manifest {
                    Some(m) => (m.files, true),
                    None => (Vec::new(), false),
                };
                let size_bytes = std::fs::read_dir(&dir)
                    .map(|rd| {
                        rd.flatten()
                            .filter_map(|e| e.metadata().ok())
                            .map(|m| m.blocks() * 512)
                            .sum()
                    })
                    .unwrap_or(0);
                out.push(VmBackup {
                    id,
                    vm: name.clone(),
                    pool: pool.clone(),
                    created_at,
                    size_bytes,
                    files,
                    complete,
                });
            }
        }
    }
    out.sort_by_key(|a| std::cmp::Reverse(a.created_at));
    out
}

fn summary(vms: &Vms, config: &VmConfig, paths: &VmPaths, state: VmState) -> VmSummary {
    let state = if !vms.pool_mounted(&paths.pool) {
        VmState::Unavailable
    } else if state == VmState::Unavailable {
        // Not defined yet: the next start or reconcile defines it.
        VmState::Stopped
    } else {
        state
    };
    let running = matches!(state, VmState::Running | VmState::Paused);
    let iso_attached = config.cdroms.iter().any(|d| !d.iso.is_empty());
    let latest = running
        .then(|| {
            let stats = vms.stats.lock().expect("stats lock");
            stats
                .history
                .get(&config.name)?
                .back()
                .filter(|s| super::now() - s.at <= 15)
                .cloned()
        })
        .flatten();
    VmSummary {
        cpu_percent: latest.as_ref().map(|s| s.cpu_percent),
        memory_used_bytes: latest.map(|s| s.memory_used_bytes),
        iso_attached: Some(iso_attached),
        installing: Some(
            state == VmState::Running && config.cdroms.first().is_some_and(|d| !d.iso.is_empty()),
        ),
        name: config.name.clone(),
        description: config.description.clone(),
        os: config.os,
        state,
        pool: config.pool.clone(),
        vcpus: validate::vcpus(config),
        memory_bytes: config.memory.max_bytes,
        disk_bytes: config
            .disks
            .iter()
            .map(|d| match &d.source {
                VmDiskSource::Volume { size_bytes, .. }
                | VmDiskSource::Physical { size_bytes, .. } => *size_bytes,
            })
            .sum(),
        autostart: config.autostart.clone(),
        template: config.template,
        addresses: addresses(vms, config, state),
        passthrough: config
            .pci
            .iter()
            .map(|p| p.name.clone())
            .chain(config.usb.iter().map(|u| u.name.clone()))
            .collect(),
    }
}

pub fn overview(vms: &Vms) -> VmsOverview {
    let kvm = host::kvm(Path::new("/"));
    let states = vms.states();
    let list = vms
        .configs()
        .into_iter()
        .map(|(c, p)| {
            let state = states.get(&c.name).copied().unwrap_or(VmState::Unavailable);
            summary(vms, &c, &p, state)
        })
        .collect();
    VmsOverview {
        kvm: kvm.available,
        kvm_problem: kvm.problem,
        vms: list,
        jobs: vms
            .jobs
            .list()
            .into_iter()
            .map(|j| VmJobSummary {
                id: j.id,
                kind: j.kind,
                vm: j.vm,
                state: j.state,
                permille: (j.progress * 1000.0).round().clamp(0.0, 1000.0) as u32,
                detail: j.detail,
            })
            .collect(),
        foreign: vms.foreign(),
    }
}

/// `vms`: every VM and running jobs.
pub struct VmsQuery(pub Vms);

impl Query for VmsQuery {
    fn name(&self) -> &'static str {
        "vms"
    }

    fn run(&self, params: &Value) -> Result<Value, Refusal> {
        if params["watch"] == true {
            self.0.stats.lock().expect("stats lock").watched_until = Some(Instant::now() + WATCH);
        }
        serde_json::to_value(overview(&self.0)).map_err(|e| Refusal("internal", e.to_string()))
    }
}

/// `vm`: `{name}`.
pub struct VmQuery(pub Vms);

fn uptime(name: &str) -> Option<u64> {
    let pid = std::fs::read_to_string(format!("/run/libvirt/qemu/{name}.pid"))
        .ok()?
        .trim()
        .parse::<u32>()
        .ok()?;
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // Field 2 (comm) can contain spaces and parentheses. Field 22 is in clock ticks.
    let ticks = stat
        .rsplit_once(')')?
        .1
        .split_whitespace()
        .nth(19)?
        .parse::<u64>()
        .ok()?;
    let hz = nix::unistd::sysconf(nix::unistd::SysconfVar::CLK_TCK).ok()?? as u64;
    let boot = std::fs::read_to_string("/proc/uptime")
        .ok()?
        .split('.')
        .next()?
        .parse::<u64>()
        .ok()?;
    boot.checked_sub(ticks.checked_div(hz)?)
}

impl Query for VmQuery {
    fn name(&self) -> &'static str {
        "vm"
    }

    fn run(&self, params: &Value) -> Result<Value, Refusal> {
        let vms = &self.0;
        let name = param_str(params, "name")?;
        let (config, paths) = vms.find(name)?;
        let mut state = vms.state(name);
        if !vms.pool_mounted(&config.pool) {
            state = VmState::Unavailable;
        } else if state == VmState::Unavailable {
            state = VmState::Stopped;
        }
        let running = matches!(state, VmState::Running | VmState::Paused);
        let start_problem = if running {
            None
        } else {
            super::ops::start_checks(vms, &config, &paths)
                .err()
                .map(|r| r.1)
        };
        let live_usb = if running {
            vms.usb_sessions.attachments_for(&config.name)
        } else {
            Vec::new()
        };
        let details = VmDetails {
            uptime_seconds: if running { uptime(name) } else { None },
            addresses: addresses(vms, &config, state),
            snapshots: snapshots(&paths),
            backups: backups(vms, Some(name)),
            disk_usage: disk_usage(&config, &paths),
            clones: clones_of(&paths),
            start_problem,
            attention: super::attention(&config.name),
            state,
            config,
            live_usb,
        };
        serde_json::to_value(details).map_err(|e| Refusal("internal", e.to_string()))
    }
}

/// `vm-host`.
pub struct HostQuery(pub Vms);

impl Query for HostQuery {
    fn name(&self) -> &'static str {
        "vm-host"
    }

    fn run(&self, _params: &Value) -> Result<Value, Refusal> {
        serde_json::to_value(self.0.host()).map_err(|e| Refusal("internal", e.to_string()))
    }
}

/// `vm-stats`: `{name}`. Asking keeps sampling on for a minute.
pub struct StatsQuery(pub Vms);

impl Query for StatsQuery {
    fn name(&self) -> &'static str {
        "vm-stats"
    }

    fn run(&self, params: &Value) -> Result<Value, Refusal> {
        if params["latest"] == true {
            let state = self.0.stats.lock().expect("stats lock");
            let latest: BTreeMap<_, _> = state
                .history
                .iter()
                .filter_map(|(name, h)| Some((name, h.back()?)))
                .collect();
            return serde_json::to_value(latest).map_err(|e| Refusal("internal", e.to_string()));
        }
        let name = param_str(params, "name")?;
        let mut state = self.0.stats.lock().expect("stats lock");
        state.watched_until = Some(Instant::now() + WATCH);
        let samples = state
            .history
            .get(name)
            .map(|h| h.iter().cloned().collect())
            .unwrap_or_default();
        serde_json::to_value(VmStats { samples }).map_err(|e| Refusal("internal", e.to_string()))
    }
}

/// `vm-logs`: `{name, lines}`: the end of QEMU's log for the VM.
pub struct LogsQuery(pub Vms);

impl Query for LogsQuery {
    fn name(&self) -> &'static str {
        "vm-logs"
    }

    fn run(&self, params: &Value) -> Result<Value, Refusal> {
        let name = param_str(params, "name")?;
        self.0.find(name)?;
        let lines = params["lines"].as_u64().unwrap_or(200).clamp(1, 5000) as usize;
        let text = std::fs::read_to_string(format!("/var/log/libvirt/qemu/{name}.log"))
            .unwrap_or_default();
        let all: Vec<&str> = text.lines().collect();
        let tail = all[all.len().saturating_sub(lines)..].join("\n");
        Ok(json!({ "logs": tail }))
    }
}

/// `vm-media`: which VMs use each library image and ROM.
pub struct MediaQuery(pub Vms);

impl Query for MediaQuery {
    fn name(&self) -> &'static str {
        "vm-media"
    }

    fn run(&self, _params: &Value) -> Result<Value, Refusal> {
        let mut isos: BTreeMap<String, Vec<String>> = BTreeMap::new();
        let mut roms: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for (c, _) in self.0.configs() {
            for d in c.cdroms.iter().filter(|d| !d.iso.is_empty()) {
                isos.entry(d.iso.clone()).or_default().push(c.name.clone());
            }
            for p in c.pci.iter().filter(|p| !p.rom.is_empty()) {
                roms.entry(p.rom.clone()).or_default().push(c.name.clone());
            }
        }
        Ok(json!({ "isos": isos, "roms": roms }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use enzimos_server_protocol::VmOs;

    #[test]
    fn address_discovery_shares_pending_and_empty_results_until_expiry_or_state_change() {
        let mut stats = StatsState::default();
        let mut config = enzimos_server_vms::presets::preset(VmOs::Linux, "demo", "pool", "", &[]);
        let now = Instant::now();
        let mut lookup = |state, at| stats.address_lookup(&config, state, at);
        let first = lookup(VmState::Running, now).unwrap();
        assert!(Arc::ptr_eq(&first, &lookup(VmState::Running, now).unwrap()));
        first.result.set((now, Vec::new())).unwrap();
        assert!(
            lookup(VmState::Running, now)
                .unwrap()
                .result
                .get()
                .is_some()
        );
        let later = now + ADDRESS_TTL;
        let next = lookup(VmState::Running, later).unwrap();
        assert!(!Arc::ptr_eq(&first, &next));
        let paused = lookup(VmState::Paused, later).unwrap();
        assert!(!Arc::ptr_eq(&next, &paused));
        assert!(lookup(VmState::Stopped, later).is_none());
        let resumed = lookup(VmState::Paused, later).unwrap();
        assert!(!Arc::ptr_eq(&paused, &resumed));
        config.uuid = "replacement".into();
        let other = stats
            .address_lookup(&config, VmState::Paused, later)
            .unwrap();
        assert!(!Arc::ptr_eq(&resumed, &other));
    }
}
