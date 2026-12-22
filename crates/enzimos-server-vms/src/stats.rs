//! Live figures of running VMs from `virsh domstats --raw`, turned into
//! rates between two readings.

use std::collections::BTreeMap;

use enzimos_server_protocol::VmSample;

/// Counters of one domain at one moment.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Reading {
    /// Nanoseconds of CPU time used by all vCPUs.
    pub cpu_time_ns: u64,
    pub vcpus: u32,
    /// Bytes.
    pub memory_bytes: u64,
    /// Bytes the guest uses, when the balloon reports it.
    pub memory_used_bytes: Option<u64>,
    pub disk_read: u64,
    pub disk_write: u64,
    pub net_rx: u64,
    pub net_tx: u64,
    /// libvirt's state number: 1 running, 3 paused, 5 shut off, ...
    pub state: u32,
}

/// Parses the whole output of `virsh domstats --raw`, by domain name.
pub fn parse(output: &str) -> BTreeMap<String, Reading> {
    let mut out = BTreeMap::new();
    let mut name: Option<String> = None;
    let mut current = Reading::default();
    let mut available: Option<u64> = None;
    let mut unused: Option<u64> = None;
    let finish = |name: &mut Option<String>,
                  r: &mut Reading,
                  a: &mut Option<u64>,
                  u: &mut Option<u64>,
                  out: &mut BTreeMap<String, Reading>| {
        if let Some(n) = name.take() {
            if let (Some(a), Some(u)) = (*a, *u) {
                r.memory_used_bytes = Some(a.saturating_sub(u) * 1024);
            }
            out.insert(n, std::mem::take(r));
        }
        *a = None;
        *u = None;
    };
    for line in output.lines() {
        let line = line.trim();
        if let Some(rest) = line.strip_prefix("Domain: ") {
            finish(
                &mut name,
                &mut current,
                &mut available,
                &mut unused,
                &mut out,
            );
            name = Some(rest.trim_matches(|c| c == '\'' || c == '"').to_owned());
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let Ok(v) = value.parse::<u64>() else {
            continue;
        };
        let parts: Vec<&str> = key.split('.').collect();
        match parts.as_slice() {
            ["state", "state"] => current.state = v as u32,
            ["cpu", "time"] => current.cpu_time_ns = v,
            ["vcpu", "current"] => current.vcpus = v as u32,
            ["balloon", "current"] => current.memory_bytes = v * 1024,
            ["balloon", "available"] => available = Some(v),
            ["balloon", "unused"] => unused = Some(v),
            ["block", _, "rd", "bytes"] => current.disk_read += v,
            ["block", _, "wr", "bytes"] => current.disk_write += v,
            ["net", _, "rx", "bytes"] => current.net_rx += v,
            ["net", _, "tx", "bytes"] => current.net_tx += v,
            _ => {}
        }
    }
    finish(
        &mut name,
        &mut current,
        &mut available,
        &mut unused,
        &mut out,
    );
    out
}

fn rate(now: u64, before: u64, seconds: f64) -> f64 {
    // Counters restart with the VM.
    if now < before || seconds <= 0.0 {
        0.0
    } else {
        (now - before) as f64 / seconds
    }
}

/// One sample from two readings `seconds` apart.
pub fn sample(at: i64, before: &Reading, now: &Reading, seconds: f64) -> VmSample {
    let vcpus = now.vcpus.max(1) as f64;
    let cpu = if now.cpu_time_ns >= before.cpu_time_ns && seconds > 0.0 {
        ((now.cpu_time_ns - before.cpu_time_ns) as f64 / (seconds * 1e9 * vcpus) * 100.0)
            .clamp(0.0, 100.0)
    } else {
        0.0
    };
    VmSample {
        at,
        cpu_percent: cpu,
        memory_used_bytes: now.memory_used_bytes.unwrap_or(now.memory_bytes),
        memory_bytes: now.memory_bytes,
        disk_read_bytes_per_second: rate(now.disk_read, before.disk_read, seconds),
        disk_write_bytes_per_second: rate(now.disk_write, before.disk_write, seconds),
        net_receive_bytes_per_second: rate(now.net_rx, before.net_rx, seconds),
        net_transmit_bytes_per_second: rate(now.net_tx, before.net_tx, seconds),
    }
}
