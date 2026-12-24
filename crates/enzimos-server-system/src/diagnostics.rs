//! The diagnostics bundle: what someone helping with a problem needs, as one
//! `.tar.gz`, with what identifies the owner taken out. The server's name,
//! account names, disk serial numbers and WWNs, MAC addresses and IP
//! addresses are replaced by stable placeholders (`HOST`, `USER-1`,
//! `SERIAL-2`, `MAC-1`, `IP-3`), so the same thing reads the same across
//! files. Apps' compose files are left out: they hold apps' passwords.

use std::collections::BTreeMap;
use std::path::Path;
use std::process::Command;

use serde_json::{Value, json};

use crate::operation::Refusal;
use crate::query::Query;
use crate::storage::shares::GROUP;
use crate::storage::state::StateFiles;
use crate::storage::{inventory, try_run};

/// Replaces identifying text with placeholders, the same one each time.
#[derive(Default)]
pub struct Scrubber {
    words: Vec<(String, String)>,
    seen: BTreeMap<String, String>,
}

impl Scrubber {
    /// Words to replace wherever they appear, longest first.
    pub fn with(mut self, kind: &str, words: impl IntoIterator<Item = String>) -> Self {
        let mut n = self
            .words
            .iter()
            .filter(|(_, p)| p.starts_with(kind))
            .count();
        for word in words {
            if word.len() < 3 || self.words.iter().any(|(w, _)| *w == word) {
                continue;
            }
            n += 1;
            self.words.push((
                word,
                if kind == "HOST" {
                    "HOST".into()
                } else {
                    format!("{kind}-{n}")
                },
            ));
        }
        self.words.sort_by_key(|(w, _)| std::cmp::Reverse(w.len()));
        self
    }

    fn placeholder(&mut self, kind: &str, value: &str) -> String {
        let count = self.seen.values().filter(|p| p.starts_with(kind)).count();
        self.seen
            .entry(value.to_owned())
            .or_insert_with(|| format!("{kind}-{}", count + 1))
            .clone()
    }

    pub fn scrub(&mut self, text: &str) -> String {
        let mut out = redact_secrets(text);
        for (word, placeholder) in &self.words {
            out = out.replace(word.as_str(), placeholder);
        }
        let out = self.pattern(&out, "MAC", is_mac, |c| c.is_ascii_hexdigit() || c == ':');
        let out = self.pattern(&out, "IP", is_ipv6, |c| {
            c.is_ascii_hexdigit() || c == ':' || c == '.'
        });
        // Digits and dots alone, so a port (`10.0.0.5:443`) or a prefix
        // (`/24`) next to an address doesn't hide it.
        self.pattern(&out, "IP", is_ipv4, |c| c.is_ascii_digit() || c == '.')
    }

    /// Replaces each token of `token_char`s that `matches` accepts.
    fn pattern(
        &mut self,
        text: &str,
        kind: &str,
        matches: fn(&str) -> bool,
        token_char: fn(char) -> bool,
    ) -> String {
        let mut out = String::with_capacity(text.len());
        let mut token = String::new();
        for c in text.chars().chain(std::iter::once('\0')) {
            if token_char(c) {
                token.push(c);
                continue;
            }
            if !token.is_empty() {
                let trimmed = token.trim_end_matches(['.', ':']);
                if matches(trimmed) {
                    let p = self.placeholder(kind, trimmed);
                    out.push_str(&p);
                    out.push_str(&token[trimmed.len()..]);
                } else {
                    out.push_str(&token);
                }
                token.clear();
            }
            if c != '\0' {
                out.push(c);
            }
        }
        out
    }
}

fn is_mac(s: &str) -> bool {
    let parts: Vec<&str> = s.split(':').collect();
    parts.len() == 6
        && parts
            .iter()
            .all(|p| p.len() == 2 && p.chars().all(|c| c.is_ascii_hexdigit()))
}

fn is_ipv4(s: &str) -> bool {
    s.parse::<std::net::Ipv4Addr>()
        .is_ok_and(|v4| !v4.is_loopback() && !v4.is_unspecified())
}

fn is_ipv6(s: &str) -> bool {
    s.matches(':').count() >= 2
        && s.parse::<std::net::Ipv6Addr>()
            .is_ok_and(|v6| !v6.is_loopback() && !v6.is_unspecified())
}

fn out(program: &str, args: &[&str]) -> String {
    match Command::new(program).args(args).output() {
        Ok(o) => format!(
            "$ {program} {}\n{}{}",
            args.join(" "),
            String::from_utf8_lossy(&o.stdout),
            String::from_utf8_lossy(&o.stderr)
        ),
        Err(e) => format!("$ {program} {}\n({e})\n", args.join(" ")),
    }
}

/// Account names: the share logins this server made (by their comment), or
/// whose primary group is the share group.
fn accounts() -> Vec<String> {
    let gid = try_run("getent", &["group", GROUP])
        .and_then(|l| l.split(':').nth(2).map(|g| g.trim().to_owned()));
    std::fs::read_to_string("/etc/passwd")
        .unwrap_or_default()
        .lines()
        .filter_map(|l| {
            let f: Vec<&str> = l.split(':').collect();
            let ours = f.len() >= 5
                && !f[0].starts_with("enzimos-")
                && (f[4] == crate::storage::shares::COMMENT || gid.as_deref() == Some(f[3]));
            ours.then(|| f[0].to_owned())
        })
        .collect()
}

/// Every file of the bundle, scrubbed, by name.
pub fn collect(state: &StateFiles) -> Vec<(String, String)> {
    collect_with_smart_pools(state, None)
}

/// Every file of the bundle, scrubbed, by name, including read-only Smart pools
/// state when configured.
pub fn collect_with_smart_pools(
    state: &StateFiles,
    smart_status: Option<&Value>,
) -> Vec<(String, String)> {
    let durable = state.durable();
    let disks = inventory::gather(&durable).unwrap_or_default();
    let host = std::fs::read_to_string("/proc/sys/kernel/hostname")
        .unwrap_or_default()
        .trim()
        .to_owned();
    let mut scrubber = Scrubber::default()
        .with(
            "HOST",
            [host.clone(), format!("{host}.local")]
                .into_iter()
                .filter(|h| h.len() > 2),
        )
        .with("USER", accounts())
        .with(
            "SERIAL",
            disks
                .iter()
                .flat_map(|d| {
                    [
                        d.disk.serial.clone(),
                        d.disk
                            .id
                            .trim_start_matches("wwn-")
                            .trim_start_matches("serial-")
                            .to_owned(),
                    ]
                })
                .filter(|s| !s.is_empty()),
        );
    let mut files = vec![
        ("README.txt".to_owned(), "enzimOS Server diagnostics. Names, accounts, serial numbers, MAC and IP addresses are replaced by placeholders. Logs hold the messages of enzimOS Server's own services, with passwords, tokens, keys and the paths of web addresses removed; other services appear only as counts of warnings and errors, and the kernel log only with its disk and hardware lines.\n".to_owned()),
        ("versions.txt".into(), [out("uname", &["-a"]), out("pacman", &["-Q"]), std::fs::read_to_string("/etc/os-release").unwrap_or_default()].concat()),
        // States only: `systemctl status` would add every process's command
        // line.
        ("services.txt".into(), [out("systemctl", &["--failed", "--no-pager", "--plain"]), out("systemctl", &["list-units", "--no-pager", "--plain", "--all", "enzimos-server-*", "smb.service", "docker.service", "zfs-*", "nut-*", "NetworkManager.service"])].concat()),
        // The server's own services and the system services it runs, not
        // everything else on the machine.
        // Messages only from the server's own services, whose logging it
        // controls. Other services' free-form messages can carry anything
        // (a password in a failed command line), so only how many warnings
        // and errors each logged is included.
        ("journal-this-boot.txt".into(), out("journalctl", &["-b", "--no-pager", "-o", "short-iso", "-n", "20000", "-u", "enzimos-server-*"])),
        ("journal-previous-boot.txt".into(), out("journalctl", &["-b", "-1", "--no-pager", "-o", "short-iso", "-n", "5000", "-u", "enzimos-server-*"])),
        ("journal-other-services.txt".into(), OTHER_UNITS.iter().map(|unit| {
            let warnings = out("journalctl", &["-b", "--no-pager", "-o", "cat", "-p", "warning", "-u", unit]).lines().count();
            let errors = out("journalctl", &["-b", "--no-pager", "-o", "cat", "-p", "err", "-u", unit]).lines().count();
            format!("{unit}: {warnings} warnings or worse, {errors} errors or worse\n")
        }).collect()),
        ("kernel.txt".into(), kernel_lines(&out("journalctl", &["-k", "-b", "--no-pager", "-o", "short-iso"]))),
        ("storage/lsblk.txt".into(), out("lsblk", &["-o", "NAME,SIZE,TYPE,FSTYPE,MOUNTPOINTS,MODEL,TRAN,ROTA,SERIAL"])),
        ("storage/zpool-status.txt".into(), out("zpool", &["status", "-v", "-P"])),
        ("storage/zpool-list.txt".into(), out("zpool", &["list", "-v"])),
        ("storage/zfs-list.txt".into(), out("zfs", &["list", "-o", "name,used,avail,refer,mountpoint,compression"])),
        ("storage/btrfs.txt".into(), if crate::storage::silent::disks().is_empty() {
            out("btrfs", &["filesystem", "show"])
        } else {
            // Without reading the disks.
            out("btrfs", &["filesystem", "show", "--mounted"])
        }),
        ("storage/mounts.txt".into(), std::fs::read_to_string("/proc/self/mountinfo").unwrap_or_default()),
        ("storage/state.json".into(), serde_json::to_string_pretty(&durable).unwrap_or_default()),
        ("storage/runtime.json".into(), serde_json::to_string_pretty(&state.runtime()).unwrap_or_default()),
        ("network.txt".into(), [out("ip", &["-br", "address"]), out("ip", &["route"]), out("nmcli", &["-t", "device"])].concat()),
        ("network-vpn.txt".into(), [out("wg", &["show", "interfaces"]), out("wg", &["show", "all", "latest-handshakes"]), out("wg", &["show", "all", "transfer"]), out("tailscale", &["status", "--peers=false"])].concat()),
        ("apps.txt".into(), [out("docker", &["ps", "-a", "--format", "{{.Names}}\t{{.Image}}\t{{.Status}}"]), out("docker", &["system", "df"])].concat()),
        ("custom-apps.txt".into(), custom_apps_summary()),
        ("vms.txt".into(), [out("virsh", &["list", "--all"]), out("systemctl", &["list-units", "--no-pager", "--plain", "--all", "libvirtd*", "virtqemud*"])].concat()),
        ("replication.txt".into(), replication_summary()),
        ("smart-pools.txt".into(), smart_pools_summary(smart_status)),
        ("memory-and-load.txt".into(), [std::fs::read_to_string("/proc/meminfo").unwrap_or_default(), std::fs::read_to_string("/proc/loadavg").unwrap_or_default()].concat()),
    ];
    for disk in &disks {
        files.push((
            format!("smart/{}.txt", disk.disk.name),
            out("smartctl", &["-x", &format!("/dev/{}", disk.disk.name)]),
        ));
    }
    files
        .into_iter()
        .map(|(name, text)| (name, scrubber.scrub(&text)))
        .collect()
}

/// The system services the server runs, counted but not quoted.
const OTHER_UNITS: [&str; 14] = [
    "smb.service",
    "nmb.service",
    "wsdd.service",
    "docker.service",
    "zfs-*",
    "nut-*",
    "NetworkManager.service",
    "systemd-logind.service",
    "nfs-server.service",
    "avahi-daemon.service",
    "enzimos-vpn*",
    "tailscaled.service",
    "libvirtd.service",
    "virtqemud.service",
];

/// Summary of custom apps without compose files, environment values, or secrets.
fn custom_apps_summary() -> String {
    let Ok(text) = std::fs::read_to_string("/var/lib/enzimos-server-system/custom-apps/state.json")
    else {
        return "no custom apps\n".into();
    };
    let Ok(val) = serde_json::from_str::<Value>(&text) else {
        return "custom-apps state unreadable\n".into();
    };
    let mut lines = Vec::new();
    if let Some(apps) = val["apps"].as_object() {
        for (id, app) in apps {
            let name = app["stack"]["name"].as_str().unwrap_or("?");
            let pool = app["stack"]["pool"].as_str().unwrap_or("?");
            let full = app["plan"]["full"].as_bool().unwrap_or(false);
            let desired = app["desired"].as_bool().unwrap_or(false);
            let status = app["status"].as_str().unwrap_or("?");
            lines.push(format!(
                "{id}\tname={name}\tpool={pool}\tmode={}\tdesired={desired}\tstatus={status}\n",
                if full { "full" } else { "standard" }
            ));
        }
    }
    if lines.is_empty() {
        "no custom apps\n".into()
    } else {
        lines.concat()
    }
}

/// Summary of replication schedules and grants without tokens or keys.
fn replication_summary() -> String {
    let Ok(text) = std::fs::read_to_string("/var/lib/enzimos-server-system/replication/state.json")
    else {
        return "no replication configured\n".into();
    };
    let Ok(val) = serde_json::from_str::<Value>(&text) else {
        return "replication state unreadable\n".into();
    };
    let mut lines = Vec::new();
    if let Some(schedules) = val["schedules"].as_object() {
        for (id, s) in schedules {
            let dataset = s["dataset"].as_str().unwrap_or("?");
            let enabled = s["enabled"].as_bool().unwrap_or(false);
            let last = s["lastStatus"].as_str().unwrap_or("none");
            lines.push(format!(
                "schedule {id}\tdataset={dataset}\tenabled={enabled}\tlast={last}\n"
            ));
        }
    }
    if let Some(grants) = val["grants"].as_object() {
        lines.push(format!("grants: {}\n", grants.len()));
    }
    if lines.is_empty() {
        "no replication configured\n".into()
    } else {
        lines.concat()
    }
}

/// Kernel lines about disks, file systems and hardware faults: what helps
/// with a storage problem, and nothing else.
const KERNEL_WORDS: &[&str] = &[
    "i/o error",
    "ata",
    "nvme",
    "sd ",
    "scsi",
    "zfs",
    "btrfs",
    "ext4",
    "xfs",
    "md/",
    "blk_",
    "buffer i/o",
    "mce",
    "hardware error",
    "edac",
    "thermal",
    "out of memory",
    "oom-kill",
    "usb disconnect",
    "link is down",
    "link is up",
];

fn kernel_lines(text: &str) -> String {
    text.lines()
        .filter(|l| {
            let lower = l.to_ascii_lowercase();
            KERNEL_WORDS.iter().any(|w| lower.contains(w))
        })
        .map(|l| format!("{l}\n"))
        .collect()
}

/// Words that, before `=` or `:`, name a secret value.
const SECRET_KEYS: &[&str] = &[
    "password",
    "passwd",
    "passphrase",
    "pass",
    "pwd",
    "secret",
    "token",
    "apikey",
    "api_key",
    "api-key",
    "key",
    "auth",
    "authorization",
    "credential",
    "credentials",
    "signature",
    "sig",
    "session",
    "cookie",
];

/// Whether a setting with this name may hold a secret.
pub(crate) fn names_secret(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    SECRET_KEYS.iter().any(|key| name.contains(key))
}

/// Removes secrets a log line may carry: private keys, credentials in URLs,
/// bearer and basic tokens, `key=value` pairs naming a secret, and long
/// opaque tokens.
pub fn redact_secrets(text: &str) -> String {
    let text = &without_controls(text);
    let mut out = String::with_capacity(text.len());
    let mut in_key = false;
    for line in text.split_inclusive('\n') {
        if line.contains("-----BEGIN") && line.contains("PRIVATE KEY") {
            in_key = !line.contains("-----END");
            out.push_str("[PRIVATE KEY]\n");
            continue;
        }
        if in_key {
            if line.contains("-----END") {
                in_key = false;
            }
            continue;
        }
        out.push_str(&redact_line(line));
    }
    out
}

/// Takes out colour codes and control characters other than line breaks and
/// tabs: they can stand between a name and its secret.
pub(crate) fn without_controls(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    let mut left_out = false;
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            if chars.next_if_eq(&'[').is_some() {
                while chars.next_if(|c| matches!(c, ' '..='?')).is_some() {}
                chars.next_if(|c| matches!(c, '@'..='~'));
            }
            left_out = true;
        } else if c.is_control() && c != '\n' && c != '\t' {
            left_out = true;
        } else {
            // Two words stay two words.
            if left_out && c.is_alphanumeric() && out.ends_with(char::is_alphanumeric) {
                out.push(' ');
            }
            left_out = false;
            out.push(c);
        }
    }
    out
}

/// Where a quoted value ends whose opening quote has `escapes` backslashes
/// before it, as in JSON inside JSON.
fn closing_quote(value: &str, quote: char, escapes: usize) -> usize {
    for (at, _) in value.match_indices(quote) {
        let before = &value[..at];
        let run = before.len() - before.trim_end_matches('\\').len();
        if run < escapes || (run - escapes).is_multiple_of(2 * (escapes + 1)) {
            return at - run.min(escapes);
        }
    }
    value.len()
}

fn redact_line(line: &str) -> String {
    let mut s = line.to_owned();
    // scheme://user:password@host
    let mut from = 0;
    while let Some(at) = s[from..].find("://").map(|i| i + from + 3) {
        let end = s[at..]
            .find(|c: char| c.is_whitespace() || c == '/' || c == '"' || c == '\'')
            .map_or(s.len(), |i| i + at);
        let mut host_end = end;
        if let Some(cred) = s[at..end].rfind('@') {
            s.replace_range(at..at + cred, "[CREDENTIALS]");
            host_end = end - cred + "[CREDENTIALS]".len();
        }
        // A URL's path and query can hold a token (a webhook's secret path,
        // a topic name): only the host stays.
        let url_end = s[host_end..]
            .find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '>' | ')'))
            .map_or(s.len(), |i| i + host_end);
        if url_end > host_end + 1 {
            s.replace_range(host_end..url_end, "/[PATH]");
        }
        from = at.min(s.len());
    }
    // Bearer / Basic tokens.
    for scheme in ["Bearer ", "bearer ", "Basic ", "basic ", "Token ", "token "] {
        let mut from = 0;
        while let Some(i) = s[from..].find(scheme).map(|i| i + from + scheme.len()) {
            let end = s[i..]
                .find(|c: char| c.is_whitespace() || c == '"' || c == '\'' || c == ',')
                .map_or(s.len(), |e| e + i);
            from = i;
            if end > i {
                s.replace_range(i..end, "[TOKEN]");
                from += "[TOKEN]".len();
            }
        }
    }
    // key=value, key: value, "key": "value" (including camelCase like privateKey=)
    let lower = s.to_ascii_lowercase();
    let orig_bytes = s.as_bytes();
    let mut spans: Vec<(usize, usize)> = Vec::new();
    for key in SECRET_KEYS {
        let mut from = 0;
        while let Some(pos) = lower[from..].find(key).map(|i| i + from) {
            from = pos + key.len();
            let before_ok = pos == 0
                || !lower.as_bytes()[pos - 1].is_ascii_alphanumeric()
                || (orig_bytes[pos - 1].is_ascii_lowercase()
                    && orig_bytes[pos].is_ascii_uppercase())
                || ["\\n", "\\r", "\\t"]
                    .iter()
                    .any(|c| lower[..pos].ends_with(c));
            let mut i = pos + key.len();
            // Allow a suffix such as `_hash`? No: only the word itself, then
            // an optional closing quote.
            let bytes = lower.as_bytes();
            while i < bytes.len() && bytes[i] == b'\\' {
                i += 1;
            }
            if i < bytes.len() && (bytes[i] == b'"' || bytes[i] == b'\'') {
                i += 1;
            }
            while i < bytes.len() && matches!(bytes[i], b' ' | b'\t') {
                i += 1;
            }
            if !before_ok || i >= bytes.len() || !(bytes[i] == b'=' || bytes[i] == b':') {
                continue;
            }
            i += 1;
            while i < bytes.len() && matches!(bytes[i], b' ' | b'\t') {
                i += 1;
            }
            // A quoted value ends at its closing quote, spaces and all. It can
            // be in a list, or be bytes as Python writes them.
            let quoted = |rest: &str| rest.trim_start_matches('\\').starts_with(['"', '\'']);
            let list = lower[i..].starts_with('[') && quoted(&lower[i + 1..]);
            if list || lower[i..].starts_with('b') && quoted(&lower[i + 1..]) {
                i += 1;
            }
            let escapes = bytes[i..].iter().take_while(|b| **b == b'\\').count();
            let quote = bytes
                .get(i + escapes)
                .copied()
                .filter(|b| matches!(b, b'"' | b'\''));
            if quote.is_some() {
                i += escapes + 1;
            }
            let end = match quote {
                Some(q) => {
                    let mut end = i + closing_quote(&s[i..], q as char, escapes);
                    while list
                        && let Some(rest) = s.get(end + escapes + 1..)
                        && let Some(next) = rest.trim_start().strip_prefix(',')
                        && quoted(next.trim_start())
                    {
                        let value = &next.trim_start().trim_start_matches('\\')[1..];
                        end = s.len() - value.len() + closing_quote(value, q as char, escapes);
                    }
                    end
                }
                // The kind of sign-in stands before the secret, and a cookie
                // can be one of several.
                None if matches!(*key, "authorization" | "cookie") => s.trim_end().len().max(i),
                None => s[i..]
                    .find(|c: char| {
                        c.is_whitespace() || matches!(c, '"' | '\'' | ',' | '&' | ';' | '}' | ')')
                    })
                    .map_or(s.len(), |e| e + i),
            };
            if end > i {
                spans.push((i, end));
            }
        }
    }
    spans.sort();
    let mut merged: Vec<(usize, usize)> = Vec::new();
    for (a, b) in spans {
        if let Some((_, last_b)) = merged.last_mut()
            && a <= *last_b
        {
            *last_b = (*last_b).max(b);
            continue;
        }
        merged.push((a, b));
    }
    for (a, b) in merged.into_iter().rev() {
        if b <= s.len() {
            s.replace_range(a..b, "[REDACTED]");
        }
    }
    // Long opaque tokens: base64-like runs with upper and lower case letters
    // and digits.
    let mut result = String::with_capacity(s.len());
    let mut run = String::new();
    let token_char =
        |c: char| c.is_ascii_alphanumeric() || matches!(c, '+' | '/' | '_' | '-' | '=');
    let flush = |run: &mut String, result: &mut String| {
        let opaque = run.len() >= 32
            && run.chars().any(|c| c.is_ascii_uppercase())
            && run.chars().any(|c| c.is_ascii_lowercase())
            && run.chars().any(|c| c.is_ascii_digit())
            && !run.contains("//");
        result.push_str(if opaque { "[TOKEN]" } else { run });
        run.clear();
    };
    for c in s.chars() {
        if token_char(c) {
            run.push(c);
        } else {
            flush(&mut run, &mut result);
            result.push(c);
        }
    }
    flush(&mut run, &mut result);
    result
}

/// Read-only summary of Smart pools: pool and parity health, frozen or
/// quarantined sets, and pending jobs, with no device secrets.
pub fn smart_pools_summary(status: Option<&Value>) -> String {
    let Some(status) = status else {
        return "smart pools not configured\n".into();
    };
    let Some(pools) = status["pools"].as_array() else {
        return "no smart pools\n".into();
    };
    if pools.is_empty() {
        return "no smart pools\n".into();
    }
    let mut lines = Vec::new();
    for p in pools {
        let id = p["pool"].as_str().unwrap_or("?");
        let state = p["recordState"].as_str().unwrap_or("?");
        let mut line = format!("pool={id}\tstate={state}");
        if let Some(job) = p["job"].as_object() {
            let jid = job.get("id").and_then(Value::as_str).unwrap_or("?");
            let jkind = job.get("kind").and_then(Value::as_str).unwrap_or("?");
            line.push_str(&format!("\tpending_job={jid}:{jkind}"));
        }
        if let Some(inv) = p["inventory"].as_object() {
            if let Some(deg) = inv.get("degraded").and_then(Value::as_bool) {
                line.push_str(&format!("\tdegraded={deg}"));
            }
            if let Some(q) = inv.get("quarantined").and_then(Value::as_bool) {
                line.push_str(&format!("\tquarantined={q}"));
            }
            if let Some(f) = inv.get("frozen").and_then(Value::as_bool) {
                line.push_str(&format!("\tfrozen={f}"));
            }
            if let Some(sets) = inv.get("paritySets").and_then(Value::as_array) {
                let unhealthy = sets
                    .iter()
                    .filter(|s| {
                        s["degraded"].as_bool() == Some(true)
                            || s["frozen"].as_bool() == Some(true)
                            || s["quarantined"].as_bool() == Some(true)
                    })
                    .count();
                line.push_str(&format!(
                    "\tparity_sets={}\tparity_unhealthy={unhealthy}",
                    sets.len()
                ));
            }
            if let Some(fms) = inv.get("fastMirrorStatus").and_then(Value::as_array)
                && !fms.is_empty()
            {
                let fm_deg = fms
                    .iter()
                    .filter(|f| {
                        f["degraded"].as_bool() == Some(true)
                            || f["mounted"].as_bool() == Some(false)
                    })
                    .count();
                let fm_reb = fms
                    .iter()
                    .filter(|f| f["rebuilding"].as_bool() == Some(true))
                    .count();
                let fm_rep = fms
                    .iter()
                    .filter(|f| f["nextAction"].as_str() == Some("replace-side"))
                    .count();
                line.push_str(&format!(
                    "\tfast_mirrors={}\tfast_mirror_degraded={fm_deg}\tfast_mirror_rebuilding={fm_reb}\tfast_mirror_replace_needed={fm_rep}",
                    fms.len()
                ));
            }
            if let Some(caches) = inv.get("cacheStatus").and_then(Value::as_array)
                && !caches.is_empty()
            {
                let c_deg = caches
                    .iter()
                    .filter(|c| c["degraded"].as_bool() == Some(true))
                    .count();
                let c_byp = caches
                    .iter()
                    .filter(|c| c["bypassed"].as_bool() == Some(true))
                    .count();
                let c_fen = caches
                    .iter()
                    .filter(|c| c["fenced"].as_bool() == Some(true))
                    .count();
                line.push_str(&format!(
                    "\tssd_caches={}\tssd_cache_degraded={c_deg}\tssd_cache_bypassed={c_byp}\tssd_cache_fenced={c_fen}",
                    caches.len()
                ));
            }
        }
        if let Some(next) = p["nextAction"].as_str() {
            line.push_str(&format!("\tnext_action={next}"));
        }
        line.push('\n');
        lines.push(line);
    }
    lines.concat()
}

/// Packages scrubbed files into a `.tar.gz` inside a fresh `0700` temp dir.
pub fn build_archive(files: &[(String, String)], parent: &Path) -> Result<Vec<u8>, Refusal> {
    use std::os::unix::fs::PermissionsExt;
    let fail = |e: std::io::Error| Refusal("command-failed", e.to_string());
    std::fs::create_dir_all(parent).map_err(fail)?;
    let dir = tempfile::Builder::new()
        .prefix("diagnostics-")
        .tempdir_in(parent)
        .map_err(fail)?;
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).map_err(fail)?;
    for (name, text) in files {
        let path = dir.path().join("diagnostics").join(name);
        std::fs::create_dir_all(path.parent().expect("parent")).map_err(fail)?;
        std::fs::write(&path, text).map_err(fail)?;
    }
    let tar = Command::new("tar")
        .args(["-czf", "-", "-C"])
        .arg(dir.path())
        .arg("diagnostics")
        .output()
        .map_err(fail);
    let close_res = dir.close();
    let tar = tar?;
    close_res.map_err(fail)?;
    if !tar.status.success() {
        return Err(Refusal(
            "command-failed",
            String::from_utf8_lossy(&tar.stderr).trim().to_owned(),
        ));
    }
    Ok(tar.stdout)
}

/// `diagnostics`: the bundle, base64-encoded, with its file name.
pub struct DiagnosticsQuery {
    pub state: StateFiles,
    pub smart_status: Option<std::sync::Arc<dyn Query>>,
}

impl Query for DiagnosticsQuery {
    fn name(&self) -> &'static str {
        "diagnostics"
    }

    fn run(&self, _params: &Value) -> Result<Value, Refusal> {
        let sp = self
            .smart_status
            .as_ref()
            .and_then(|q| q.run(&json!({})).ok());
        let files = collect_with_smart_pools(&self.state, sp.as_ref());
        let bytes = build_archive(&files, Path::new("/run/enzimos-server-system"))?;
        let stamp = jiff::Zoned::now().strftime("%Y%m%d-%H%M").to_string();
        Ok(
            json!({ "name": format!("enzimos-server-diagnostics-{stamp}.tar.gz"), "data": data_encoding::BASE64.encode(&bytes) }),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secrets_in_logs_are_removed() {
        let log = "\
Dec 18 10:00 api[1]: notify failed: POST https://ntfy.example/home?token=tk_live_9Zq secret leaked
Dec 18 10:00 api[1]: Authorization: Bearer eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0In0.sig
Dec 18 10:00 smb[2]: user anna password=hunter2 failed
Dec 18 10:00 x[3]: {\"password\": \"correct horse\", \"apiKey\": \"k\"}
Dec 18 10:00 x[3]: mirror https://bob:Sup3rS3cret@mirror.example/repo
Dec 18 10:00 x[3]: s3 https://bucket.example/obj?X-Amz-Signature=abcdef0123456789&X-Amz-Credential=AKIAXYZ
Dec 18 10:00 x[3]: telegram https://api.telegram.org/bot123456:AAHdqTcvCH1vGWJxfSeofSAs0K5PALDsaw/sendMessage
-----BEGIN OPENSSH PRIVATE KEY-----
b3BlbnNzaC1rZXktdjEAAAAABG5vbmUAAAAEbm9uZQAAAAAAAAABAAAAMwAAAAtzc2gtZW
-----END OPENSSH PRIVATE KEY-----
Dec 18 10:00 x[3]: login password=\"two secret words\" refused
Dec 18 10:00 x[3]: request X-Api-Key: sh0rtk3y sent
Dec 18 10:00 x[3]: webhook https://hooks.example/services/T0/B0/wh00k5 answered 404
\u{1b}[36mpassword \u{1b}[0m=c0lour1 \u{1b}[36mtoken=\u{1b}[0mc0lour2 INFO\u{1b}[0mpwd=c0lour3
Dec 18 10:00 x[3]: {\"msg\":\"{\\\"password\\\":\\\"n3sted1 \\\\\\\"n3sted2\\\"}\",\"next\":\"stays\"}
Dec 18 10:00 x[3]: {\"password\":\"ab\\\"r3st\"} passphrase:\tphr4se
Dec 18 10:00 x[3]: Authorization: ApiKey sch3me
Dec 18 10:00 x[3]: Set-Cookie: theme=dark; sid=c00kie
Dec 18 10:00 x[3]: {\"X-Api-Key\":[\"l1st1\", \"l1st2\"],\"next\":\"stays\"} {'password': b'byt3s'}
Dec 18 10:00 x[3]: Unexpected token \"aéééé\"
Dec 18 10:00 zfs[4]: pool tank guid 1234567890123456789 ONLINE sha256:0f1e2d3c4b5a69788796a5b4c3d2e1f00f1e2d3c4b5a69788796a5b4c3d2e1f0
";
        let clean = redact_secrets(log);
        for secret in [
            "tk_live_9Zq",
            "eyJhbGci",
            "hunter2",
            "correct horse",
            "Sup3rS3cret",
            "abcdef0123456789",
            "AKIAXYZ",
            "AAHdqTcvCH1vGWJxfSeofSAs0K5PALDsaw",
            "b3BlbnNzaC1rZXk",
            "secret words",
            "sh0rtk3y",
            "wh00k5",
            "c0lour",
            "n3sted",
            "r3st",
            "phr4se",
            "sch3me",
            "c00kie",
            "l1st",
            "byt3s",
        ] {
            assert!(!clean.contains(secret), "{secret} survived:\n{clean}");
        }
        assert!(
            clean.contains("[PRIVATE KEY]")
                && clean.contains("https://[CREDENTIALS]@mirror.example")
        );
        assert_eq!(clean.matches("\"next\":\"stays\"").count(), 2, "{clean}");
        // The host of a URL stays, to tell which service it was.
        assert!(clean.contains("https://hooks.example/[PATH]"), "{clean}");
        // What helps stays: pool state, numeric GUIDs, image digests.
        assert!(clean.contains("pool tank guid 1234567890123456789 ONLINE"));
        assert!(clean.contains("sha256:0f1e2d3c4b5a6978"), "{clean}");
    }

    #[test]
    fn generated_archive_contains_no_secrets_keys_or_tokens() {
        let tmp = tempfile::tempdir().unwrap();
        let mut scrubber = Scrubber::default()
            .with("HOST", ["nasbox".to_owned(), "nasbox.local".to_owned()])
            .with("USER", ["alice".to_owned()])
            .with("SERIAL", ["S3R1AL999".to_owned()]);
        let raw_files = vec![
            (
                "journal-this-boot.txt".to_owned(),
                "nasbox.local alice password=TopSecretPass99 Bearer TokEnAbCdEfGhIjKlMnOpQrStUvWxYz123456\n\
                 POST https://discord.com/api/webhooks/12345/SuperSecretWebhookToken99\n\
                 -----BEGIN PRIVATE KEY-----\n\
                 MIIEvQIBADANBgkqhkiG9w0BAQEFAASCBKcwggSjAgEAAoIBAQDummyPrivateKey\n\
                 -----END PRIVATE KEY-----\n"
                    .to_owned(),
            ),
            (
                "network-vpn.txt".to_owned(),
                "wg0\npeer 10.20.30.40 api_key=SecretApiKey42 privateKey=WgPrivKey88 presharedKey=WgPsk77 password=\"my secret=123 ümlaut\" serial S3R1AL999\n".to_owned(),
            ),
        ];
        let scrubbed: Vec<(String, String)> = raw_files
            .into_iter()
            .map(|(n, t)| (n, scrubber.scrub(&t)))
            .collect();
        let archive = build_archive(&scrubbed, tmp.path()).unwrap();
        let archive_path = tmp.path().join("bundle.tar.gz");
        std::fs::write(&archive_path, &archive).unwrap();

        let extracted = Command::new("tar")
            .args(["-xOzf", &archive_path.to_string_lossy()])
            .output()
            .unwrap();
        assert!(extracted.status.success());
        let text = String::from_utf8_lossy(&extracted.stdout);
        for forbidden in [
            "TopSecretPass99",
            "TokEnAbCdEfGhIjKlMnOpQrStUvWxYz123456",
            "SuperSecretWebhookToken99",
            "DummyPrivateKey",
            "SecretApiKey42",
            "WgPrivKey88",
            "WgPsk77",
            "secret=123",
            "nasbox",
            "alice",
            "S3R1AL999",
            "10.20.30.40",
        ] {
            assert!(
                !text.contains(forbidden),
                "forbidden string {forbidden} survived in diagnostics archive:\n{text}"
            );
        }
        assert!(text.contains("[PRIVATE KEY]"));
        assert!(text.contains("[REDACTED]"));
        assert!(text.contains("[TOKEN]"));
    }
}
