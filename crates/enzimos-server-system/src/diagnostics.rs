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
        let mut out = text.to_owned();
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
        ("README.txt".to_owned(), "enzimOS Server diagnostics. Names, accounts, serial numbers, MAC and IP addresses are replaced by placeholders.\n".to_owned()),
        ("versions.txt".into(), [out("uname", &["-a"]), out("pacman", &["-Q"]), std::fs::read_to_string("/etc/os-release").unwrap_or_default()].concat()),
        ("services.txt".into(), [out("systemctl", &["--failed", "--no-pager"]), out("systemctl", &["status", "--no-pager", "enzimos-server-*", "smb", "docker"])].concat()),
        ("journal-this-boot.txt".into(), out("journalctl", &["-b", "--no-pager", "-o", "short-iso", "-n", "20000"])),
        ("journal-previous-boot.txt".into(), out("journalctl", &["-b", "-1", "--no-pager", "-o", "short-iso", "-n", "5000"])),
        ("kernel.txt".into(), out("journalctl", &["-k", "-b", "--no-pager", "-o", "short-iso"])),
        ("storage/lsblk.txt".into(), out("lsblk", &["-o", "NAME,SIZE,TYPE,FSTYPE,MOUNTPOINTS,MODEL,TRAN,ROTA,SERIAL"])),
        ("storage/zpool-status.txt".into(), out("zpool", &["status", "-v", "-P"])),
        ("storage/zpool-list.txt".into(), out("zpool", &["list", "-v"])),
        ("storage/zfs-list.txt".into(), out("zfs", &["list", "-o", "name,used,avail,refer,mountpoint,compression"])),
        ("storage/btrfs.txt".into(), out("btrfs", &["filesystem", "show"])),
        ("storage/mounts.txt".into(), std::fs::read_to_string("/proc/self/mountinfo").unwrap_or_default()),
        ("storage/state.json".into(), serde_json::to_string_pretty(&durable).unwrap_or_default()),
        ("storage/runtime.json".into(), serde_json::to_string_pretty(&state.runtime()).unwrap_or_default()),
        ("network.txt".into(), [out("ip", &["-br", "address"]), out("ip", &["route"]), out("nmcli", &["-t", "device"])].concat()),
        ("apps.txt".into(), [out("docker", &["ps", "-a", "--format", "{{.Names}}\t{{.Image}}\t{{.Status}}"]), out("docker", &["system", "df"])].concat()),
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

/// `diagnostics`: the bundle, base64-encoded, with its file name.
pub struct DiagnosticsQuery {
    pub state: StateFiles,
}

impl Query for DiagnosticsQuery {
    fn name(&self) -> &'static str {
        "diagnostics"
    }

    fn run(&self, _params: &Value) -> Result<Value, Refusal> {
        let files = collect(&self.state);
        let dir = Path::new("/run/enzimos-server-system")
            .join(format!("diagnostics-{}", std::process::id()));
        let fail = |e: std::io::Error| Refusal("command-failed", e.to_string());
        let _ = std::fs::remove_dir_all(&dir);
        for (name, text) in &files {
            let path = dir.join("diagnostics").join(name);
            std::fs::create_dir_all(path.parent().expect("parent")).map_err(fail)?;
            std::fs::write(&path, text).map_err(fail)?;
        }
        let tar = Command::new("tar")
            .args(["-czf", "-", "-C"])
            .arg(&dir)
            .arg("diagnostics")
            .output()
            .map_err(fail);
        let _ = std::fs::remove_dir_all(&dir);
        let tar = tar?;
        if !tar.status.success() {
            return Err(Refusal(
                "command-failed",
                String::from_utf8_lossy(&tar.stderr).trim().to_owned(),
            ));
        }
        let stamp = jiff::Zoned::now().strftime("%Y%m%d-%H%M").to_string();
        Ok(
            json!({ "name": format!("enzimos-server-diagnostics-{stamp}.tar.gz"), "data": data_encoding::BASE64.encode(&tar.stdout) }),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identifying_text_becomes_placeholders() {
        let mut s = Scrubber::default()
            .with("HOST", ["harbor".to_owned(), "harbor.local".to_owned()])
            .with("USER", ["alex".to_owned()])
            .with("SERIAL", ["WD-WCC7K1234567".to_owned()]);
        let text = "harbor.local alex mounted WD-WCC7K1234567 from 192.168.1.20 via 52:54:00:12:34:56, again 192.168.1.20 and fe80::5054:ff:fe12:3456; local 127.0.0.1, version 2.4.5, time 12:30:45. Listening on 192.168.1.20:443, peer 10.0.2.2:51234 inet 192.168.1.20/24 dev2 a10.0.2.2.";
        let clean = s.scrub(text);
        assert!(!clean.contains("harbor") && !clean.contains("alex") && !clean.contains("WCC7K"));
        assert!(
            !clean.contains("192.168")
                && !clean.contains("52:54:00")
                && !clean.contains("fe80::5054")
        );
        assert!(
            clean.contains("HOST USER-1 mounted SERIAL-1 from IP-2 via MAC-1, again IP-2 and IP-1"),
            "{clean}"
        );
        assert!(
            clean.contains("127.0.0.1") && clean.contains("2.4.5") && clean.contains("12:30:45")
        );
        // Ports and prefixes don't hide an address.
        assert!(
            clean.contains("on IP-2:443, peer IP-3:51234 inet IP-2/24")
                && !clean.contains("10.0.2.2"),
            "{clean}"
        );
    }
}
