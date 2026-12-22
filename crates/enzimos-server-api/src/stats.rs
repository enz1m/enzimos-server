//! Live system figures read from /proc, which needs no privileges.

use std::collections::HashMap;

use enzimos_server_protocol::{InterfaceStats, SystemStats};

/// CPU busy and total jiffies from the first line of /proc/stat.
pub fn cpu_times(stat: &str) -> Option<(u64, u64)> {
    let line = stat.lines().find(|l| l.starts_with("cpu "))?;
    let values: Vec<u64> = line
        .split_whitespace()
        .skip(1)
        .filter_map(|v| v.parse().ok())
        .collect();
    if values.len() < 4 {
        return None;
    }
    // user nice system idle iowait irq softirq steal; guest time is already in user.
    let idle = values[3] + values.get(4).copied().unwrap_or(0);
    let total: u64 = values.iter().take(8).sum();
    Some((total - idle, total))
}

pub fn cpu_count(stat: &str) -> u32 {
    stat.lines()
        .filter(|l| l.starts_with("cpu") && l.as_bytes().get(3).is_some_and(u8::is_ascii_digit))
        .count() as u32
}

/// Total and available memory in bytes from /proc/meminfo.
pub fn memory(meminfo: &str) -> (u64, u64) {
    let field = |name: &str| {
        meminfo
            .lines()
            .find(|l| l.starts_with(name))
            .and_then(|l| l.split_whitespace().nth(1))
            .and_then(|v| v.parse::<u64>().ok())
            .map_or(0, |kib| kib * 1024)
    };
    (field("MemTotal:"), field("MemAvailable:"))
}

/// Received and transmitted bytes per physical interface from /proc/net/dev.
pub fn interfaces(net_dev: &str) -> HashMap<String, (u64, u64)> {
    net_dev
        .lines()
        .skip(2)
        .filter_map(|line| {
            let (name, rest) = line.split_once(':')?;
            let name = name.trim();
            if name == "lo" || is_virtual(name) {
                return None;
            }
            let fields: Vec<u64> = rest
                .split_whitespace()
                .filter_map(|v| v.parse().ok())
                .collect();
            Some((name.to_owned(), (*fields.first()?, *fields.get(8)?)))
        })
        .collect()
}

fn is_virtual(name: &str) -> bool {
    crate::tls::is_virtual_bridge(name) || name.starts_with("wg") || name.starts_with("tun")
}

pub fn load(loadavg: &str) -> [f64; 3] {
    let mut parts = loadavg
        .split_whitespace()
        .map(|v| v.parse::<f64>().unwrap_or(0.0));
    [
        parts.next().unwrap_or(0.0),
        parts.next().unwrap_or(0.0),
        parts.next().unwrap_or(0.0),
    ]
}

pub fn uptime(text: &str) -> u64 {
    text.split_whitespace()
        .next()
        .and_then(|v| v.parse::<f64>().ok())
        .map_or(0, |s| s as u64)
}

/// Turns successive /proc readings into rates.
#[derive(Default)]
pub struct Sampler {
    previous_cpu: Option<(u64, u64)>,
    previous_net: HashMap<String, (u64, u64)>,
    previous_at: Option<std::time::Instant>,
}

/// One set of /proc files.
pub struct Reading {
    pub hostname: String,
    pub stat: String,
    pub meminfo: String,
    pub net_dev: String,
    pub loadavg: String,
    pub uptime: String,
}

impl Reading {
    pub fn read() -> Self {
        let read = |path: &str| std::fs::read_to_string(path).unwrap_or_default();
        Self {
            hostname: read("/proc/sys/kernel/hostname").trim().to_owned(),
            stat: read("/proc/stat"),
            meminfo: read("/proc/meminfo"),
            net_dev: read("/proc/net/dev"),
            loadavg: read("/proc/loadavg"),
            uptime: read("/proc/uptime"),
        }
    }
}

impl Sampler {
    pub fn sample(&mut self, reading: &Reading, now: std::time::Instant) -> SystemStats {
        let cpu = cpu_times(&reading.stat);
        let cpu_percent = match (self.previous_cpu, cpu) {
            (Some((busy0, total0)), Some((busy1, total1))) if total1 > total0 => {
                (busy1.saturating_sub(busy0)) as f64 * 100.0 / (total1 - total0) as f64
            }
            _ => 0.0,
        };
        self.previous_cpu = cpu;
        let elapsed = self
            .previous_at
            .map(|t| now.duration_since(t).as_secs_f64())
            .filter(|s| *s > 0.0);
        let current = interfaces(&reading.net_dev);
        let mut network: Vec<InterfaceStats> = current
            .iter()
            .map(|(name, (rx, tx))| {
                let (prx, ptx) = self.previous_net.get(name).copied().unwrap_or((*rx, *tx));
                let rate = |now: u64, before: u64| {
                    elapsed.map_or(0.0, |s| now.saturating_sub(before) as f64 / s)
                };
                InterfaceStats {
                    name: name.clone(),
                    receive_bytes_per_second: rate(*rx, prx),
                    transmit_bytes_per_second: rate(*tx, ptx),
                }
            })
            .collect();
        network.sort_by(|a, b| a.name.cmp(&b.name));
        self.previous_net = current;
        self.previous_at = Some(now);
        let (memory_total_bytes, memory_available_bytes) = memory(&reading.meminfo);
        SystemStats {
            hostname: reading.hostname.clone(),
            uptime_seconds: uptime(&reading.uptime),
            load: load(&reading.loadavg),
            cpu_count: cpu_count(&reading.stat),
            cpu_percent: (cpu_percent * 10.0).round() / 10.0,
            memory_total_bytes,
            memory_available_bytes,
            network,
        }
    }
}
