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

#[cfg(test)]
mod tests {
    use super::*;

    const ONE: &str = "Domain: 'win11'\n  state.state=1\n  state.reason=1\n  cpu.time=10000000000\n  balloon.current=8388608\n  balloon.maximum=8388608\n  balloon.available=8000000\n  balloon.unused=6000000\n  vcpu.current=4\n  block.count=2\n  block.0.name=vda\n  block.0.rd.bytes=1000\n  block.0.wr.bytes=2000\n  block.1.name=sda\n  block.1.rd.bytes=500\n  net.count=1\n  net.0.name=vnet0\n  net.0.rx.bytes=300\n  net.0.tx.bytes=400\n\nDomain: 'deb'\n  state.state=3\n  cpu.time=5\n  balloon.current=2097152\n";

    #[test]
    fn parses_every_domain() {
        let r = parse(ONE);
        let w = &r["win11"];
        assert_eq!((w.state, w.vcpus, w.cpu_time_ns), (1, 4, 10_000_000_000));
        assert_eq!(w.memory_bytes, 8 * 1024 * 1024 * 1024);
        assert_eq!(w.memory_used_bytes, Some(2_000_000 * 1024));
        assert_eq!(
            (w.disk_read, w.disk_write, w.net_rx, w.net_tx),
            (1500, 2000, 300, 400)
        );
        assert_eq!(r["deb"].state, 3);
        assert_eq!(r["deb"].memory_used_bytes, None);
    }

    #[test]
    fn rates_between_readings() {
        let before = parse(ONE)["win11"].clone();
        let mut now = before.clone();
        now.cpu_time_ns += 4_000_000_000; // two of four CPUs busy for two seconds
        now.disk_read += 4096;
        now.net_tx += 1000;
        let s = sample(10, &before, &now, 2.0);
        assert!((s.cpu_percent - 50.0).abs() < 1e-9);
        assert_eq!(s.disk_read_bytes_per_second, 2048.0);
        assert_eq!(s.net_transmit_bytes_per_second, 500.0);
        // A restarted VM's counters went down: no negative rates.
        let s = sample(12, &now, &before, 2.0);
        assert_eq!((s.cpu_percent, s.disk_read_bytes_per_second), (0.0, 0.0));
    }
}
