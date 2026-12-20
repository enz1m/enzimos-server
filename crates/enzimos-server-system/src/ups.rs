//! The UPS: a battery the server runs on when the power fails, watched
//! through NUT. The server either talks to a UPS on its own USB port or
//! follows one another machine (a NAS, a router) shares over the network.
//! When the battery gets low by the owner's rules, the server shuts down
//! cleanly; paired desktops are told so they can shut down too. It can also
//! share its UPS with other machines on the home network, with a password.
//!
//! The settings hold passwords, so they live in their own root-only file,
//! never in the storage state that the diagnostics bundle includes.

use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::operation::Refusal;
use crate::query::Query;
use crate::storage::{param_str, try_run};

const NUT: &str = "/etc/nut";
/// Where `upsd` listens when it shares the UPS.
pub const NUT_PORT: u16 = 3493;
const MONITOR_USER: &str = "enzimos-monitor";
const SHARE_USER: &str = "enzimos-share";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    /// `off`, `usb` or `network`.
    pub mode: String,
    /// A network UPS: the NUT server and the UPS's name there.
    pub host: String,
    pub port: u16,
    pub name: String,
    pub user: String,
    pub password: String,
    /// Shut down at this battery charge, percent (0 for never).
    pub charge: u8,
    /// … or with this many minutes of battery left (0 for never).
    pub runtime_minutes: u32,
    /// … or after this long on battery (0 for never).
    pub after_minutes: u32,
    /// Share this server's UPS with other machines on the network.
    pub share: bool,
    pub share_password: String,
    /// The password `upsmon` uses with the local `upsd`.
    pub monitor_password: String,
    /// Paired computers on the same UPS, by device id: they shut down with
    /// the server.
    pub devices: Vec<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            mode: "off".into(),
            host: String::new(),
            port: NUT_PORT,
            name: "ups".into(),
            user: String::new(),
            password: String::new(),
            charge: 30,
            runtime_minutes: 5,
            after_minutes: 0,
            share: false,
            share_password: String::new(),
            monitor_password: String::new(),
            devices: Vec::new(),
        }
    }
}

impl Settings {
    /// The settings for the dashboard: no passwords, except the share
    /// password the owner types into other machines.
    pub fn view(&self) -> Value {
        json!({
            "mode": self.mode, "host": self.host, "port": self.port, "name": self.name, "user": self.user,
            "passwordSet": !self.password.is_empty(), "charge": self.charge, "runtimeMinutes": self.runtime_minutes,
            "afterMinutes": self.after_minutes, "share": self.share, "shareUser": SHARE_USER,
            "sharePassword": if self.share { Value::String(self.share_password.clone()) } else { Value::Null },
            "devices": self.devices,
        })
    }

    /// `ups@localhost` or `name@host:port`.
    pub fn target(&self) -> Option<String> {
        match self.mode.as_str() {
            "usb" => Some("ups@localhost".into()),
            "network" => Some(format!("{}@{}:{}", self.name, self.host, self.port)),
            _ => None,
        }
    }
}

pub struct Store {
    path: PathBuf,
}

impl Store {
    pub fn system() -> Self {
        Self {
            path: PathBuf::from("/var/lib/enzimos-server-system/ups.json"),
        }
    }

    pub fn at(path: &Path) -> Self {
        Self {
            path: path.to_owned(),
        }
    }

    pub fn read(&self) -> Settings {
        self.read_checked().unwrap_or_default()
    }

    /// The settings, the defaults when none were saved, or why they can't
    /// be read.
    pub fn read_checked(&self) -> Result<Settings, String> {
        match std::fs::read(&self.path) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(|e| e.to_string()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Settings::default()),
            Err(e) => Err(e.to_string()),
        }
    }

    pub fn write(&self, settings: &Settings) -> Result<(), Refusal> {
        write_private(
            &self.path,
            &serde_json::to_vec_pretty(settings).expect("json"),
            0o600,
        )
    }
}

pub(crate) fn write_private(path: &Path, body: &[u8], mode: u32) -> Result<(), Refusal> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let fail =
        |e: std::io::Error| Refusal("state-write-failed", format!("{}: {e}", path.display()));
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(fail)?;
    }
    let temporary = path.with_extension("tmp");
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(mode)
        .open(&temporary)
        .map_err(fail)?;
    file.write_all(body)
        .and_then(|()| file.sync_all())
        .map_err(fail)?;
    std::fs::rename(&temporary, path).map_err(fail)
}

fn random_secret() -> Result<String, Refusal> {
    let mut bytes = [0u8; 12];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut bytes))
        .map_err(|e| Refusal("internal", e.to_string()))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

fn valid_word(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
}

/// NUT's configuration files for these settings.
pub fn config_files(s: &Settings, share_on: &[String]) -> BTreeMap<&'static str, String> {
    let mut files = BTreeMap::new();
    let header = "# Written by enzimOS Server; changes here are replaced.\n";
    let mode = match (s.mode.as_str(), s.share) {
        ("usb", false) => "standalone",
        ("usb", true) => "netserver",
        ("network", _) => "netclient",
        _ => "none",
    };
    files.insert("nut.conf", format!("{header}MODE={mode}\n"));
    if s.mode == "usb" {
        files.insert("ups.conf", format!("{header}maxretry = 3\n\n[ups]\n\tdriver = usbhid-ups\n\tport = auto\n\tdesc = \"UPS\"\n"));
        // The loopback for this server's own monitor and, when shared, the
        // server's own addresses on the home network only: never a wildcard,
        // so another network the server is on (a second uplink, a public
        // IPv6 address) can't reach it, firewall or not.
        let mut listen = format!("LISTEN 127.0.0.1 {NUT_PORT}\nLISTEN ::1 {NUT_PORT}\n");
        if s.share {
            for address in share_on {
                listen.push_str(&format!("LISTEN {address} {NUT_PORT}\n"));
            }
        }
        files.insert("upsd.conf", format!("{header}{listen}"));
        let mut users = format!(
            "{header}[{MONITOR_USER}]\n\tpassword = {}\n\tupsmon primary\n\tinstcmds = test.battery.start.quick\n",
            s.monitor_password
        );
        if s.share {
            users.push_str(&format!(
                "\n[{SHARE_USER}]\n\tpassword = {}\n\tupsmon secondary\n",
                s.share_password
            ));
        }
        files.insert("upsd.users", users);
    }
    if let Some(target) = s.target() {
        let (user, password, role) = if s.mode == "usb" {
            (
                MONITOR_USER.to_owned(),
                s.monitor_password.clone(),
                "primary",
            )
        } else {
            (s.user.clone(), s.password.clone(), "secondary")
        };
        files.insert(
            "upsmon.conf",
            format!(
                "{header}MONITOR {target} 1 {user} {password} {role}\nMINSUPPLIES 1\nSHUTDOWNCMD \"/usr/bin/systemctl poweroff\"\nPOLLFREQ 5\nPOLLFREQALERT 5\nDEADTIME 25\nFINALDELAY 5\n{}",
                ["ONLINE", "ONBATT", "LOWBATT", "FSD", "COMMOK", "COMMBAD", "SHUTDOWN", "REPLBATT", "NOCOMM"]
                    .iter()
                    .map(|f| format!("NOTIFYFLAG {f} SYSLOG\n"))
                    .collect::<String>()
            ),
        );
    }
    files
}

pub(crate) fn test_battery() -> Result<(), Refusal> {
    use std::io::Write;
    use std::process::Stdio;
    const QUICK: &str = "test.battery.start.quick";
    let s = Store::system().read();
    let target = s
        .target()
        .ok_or_else(|| Refusal("ups-off", "Configure a UPS first".into()))?;
    let vars = read_status(&target)
        .ok_or_else(|| Refusal("ups-unreachable", "Cannot reach the UPS".into()))?;
    let status = summary(&vars);
    if status["state"] != "mains" || status["testing"] == true {
        return Err(Refusal(
            "ups-not-ready",
            "The UPS must be idle and on mains power".into(),
        ));
    }
    let unavailable = || {
        Refusal(
            "ups-test-unsupported",
            "This UPS does not offer a quick battery test".into(),
        )
    };
    let list = Command::new("timeout")
        .args(["10", "upscmd", "-l", &target])
        .output()
        .map_err(|_| unavailable())?;
    if !list.status.success()
        || !String::from_utf8_lossy(&list.stdout)
            .lines()
            .any(|line| line.split_whitespace().next() == Some(QUICK))
    {
        return Err(unavailable());
    }
    let (user, password) = if s.mode == "usb" {
        (MONITOR_USER, &s.monitor_password)
    } else {
        (s.user.as_str(), &s.password)
    };
    let failed = || {
        Refusal(
            "ups-test-failed",
            "UPS refused the test or timed out. Check command permissions".into(),
        )
    };
    let mut child = Command::new("timeout")
        .args(["15", "upscmd", "-u", user, "-w", "-t", "10", &target, QUICK])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| failed())?;
    let sent = writeln!(child.stdin.take().unwrap(), "{password}");
    if !child.wait().map_err(|_| failed())?.success() || sent.is_err() {
        return Err(failed());
    }
    Ok(())
}

/// The UPS's variables, from `upsc`.
pub fn read_status(target: &str) -> Option<BTreeMap<String, String>> {
    // A UPS on the network that stops answering mustn't hold up the
    // shutdown checks.
    let out = Command::new("timeout")
        .args(["10", "upsc", target])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    Some(
        String::from_utf8_lossy(&out.stdout)
            .lines()
            .filter_map(|l| {
                l.split_once(": ")
                    .map(|(k, v)| (k.trim().to_owned(), v.trim().to_owned()))
            })
            .collect(),
    )
}

/// What the dashboard shows, from the variables.
pub fn summary(vars: &BTreeMap<String, String>) -> Value {
    let status = vars.get("ups.status").cloned().unwrap_or_default();
    let flags: Vec<&str> = status.split_whitespace().collect();
    let state = if flags.contains(&"OB") {
        if flags.contains(&"LB") {
            "low"
        } else {
            "battery"
        }
    } else if flags.contains(&"OL") {
        "mains"
    } else {
        "unknown"
    };
    let testing = flags.contains(&"TEST")
        || vars
            .get("ups.test.result")
            .is_some_and(|v| v.to_ascii_lowercase().contains("in progress"));
    let number = |k: &str| vars.get(k).and_then(|v| v.parse::<f64>().ok());
    let model = [
        vars.get("device.mfr").or(vars.get("ups.mfr")),
        vars.get("device.model").or(vars.get("ups.model")),
    ]
    .into_iter()
    .flatten()
    .cloned()
    .collect::<Vec<_>>()
    .join(" ");
    json!({
        "state": state,
        "testing": testing,
        "status": status,
        "charge": number("battery.charge"),
        "runtimeSeconds": number("battery.runtime"),
        "load": number("ups.load"),
        "model": model,
        "replaceBattery": flags.contains(&"RB"),
    })
}

/// Whether the owner's rules say to shut down now.
pub fn should_shut_down(
    s: &Settings,
    status: &Value,
    on_battery_since: Option<i64>,
    now: i64,
) -> Option<String> {
    let state = status["state"].as_str().unwrap_or("");
    if state != "battery" && state != "low" {
        return None;
    }
    if state == "low" {
        return Some("the UPS reports its battery is low".into());
    }
    if s.charge > 0
        && status["charge"]
            .as_f64()
            .is_some_and(|c| c <= f64::from(s.charge))
    {
        return Some(format!(
            "the battery is down to {}%",
            status["charge"].as_f64().unwrap_or(0.0)
        ));
    }
    if s.runtime_minutes > 0
        && status["runtimeSeconds"]
            .as_f64()
            .is_some_and(|r| r <= f64::from(s.runtime_minutes) * 60.0)
    {
        return Some(format!(
            "{} minutes of battery left",
            (status["runtimeSeconds"].as_f64().unwrap_or(0.0) / 60.0).round()
        ));
    }
    if s.after_minutes > 0
        && on_battery_since.is_some_and(|t| now - t >= i64::from(s.after_minutes) * 60)
    {
        return Some(format!("on battery for {} minutes", s.after_minutes));
    }
    None
}

/// The server's own addresses on its home network, for sharing the UPS: the
/// private IPv4 and unique-local IPv6 addresses of the interface carrying
/// the default route. Never a public or link-local address.
pub fn home_addresses() -> Vec<String> {
    let route = try_run("ip", &["-j", "route", "show", "default"]).unwrap_or_default();
    let route: Value = serde_json::from_str(&route).unwrap_or(Value::Null);
    let Some(dev) = route
        .as_array()
        .and_then(|r| r.first())
        .and_then(|r| r["dev"].as_str())
        .map(String::from)
    else {
        return Vec::new();
    };
    let addrs = try_run("ip", &["-j", "address", "show", "dev", &dev]).unwrap_or_default();
    let addrs: Value = serde_json::from_str(&addrs).unwrap_or(Value::Null);
    let mut out: Vec<String> = addrs
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|a| a["addr_info"].as_array().cloned().unwrap_or_default())
        .filter_map(|i| i["local"].as_str().map(String::from))
        .filter(|a| home_address(a))
        .collect();
    out.sort();
    out.dedup();
    out
}

/// Private IPv4 (RFC 1918) or unique-local IPv6.
pub fn home_address(address: &str) -> bool {
    match address.parse::<std::net::IpAddr>() {
        Ok(std::net::IpAddr::V4(v4)) => v4.is_private(),
        Ok(std::net::IpAddr::V6(v6)) => (v6.segments()[0] & 0xfe00) == 0xfc00,
        Err(_) => false,
    }
}

/// Held while NUT's files are written and NUT restarted, so a refresh with
/// old settings can't follow a change that turned sharing off.
static NUT_CONFIG: Mutex<()> = Mutex::new(());

/// The settings a refresh of the shared addresses may apply: read again
/// under [`NUT_CONFIG`], and only while a USB UPS is still shared.
fn refresh_settings(store: &Store) -> Option<Settings> {
    let s = store.read();
    (s.share && s.mode == "usb").then_some(s)
}

/// The addresses NUT listens on now, to notice when they change.
static LISTENING: Mutex<Vec<String>> = Mutex::new(Vec::new());

fn apply(s: &Settings) -> Result<(), Refusal> {
    let share_on = if s.share {
        home_addresses()
    } else {
        Vec::new()
    };
    if s.share && share_on.is_empty() {
        return Err(Refusal(
            "ups-failed",
            "the server has no home network address to share the UPS on".into(),
        ));
    }
    apply_on(s, &share_on)
}

fn upgraded_users(s: &Settings, current: &str) -> Option<String> {
    let expected = config_files(s, &[]).remove("upsd.users")?;
    (current == expected.replace("\tinstcmds = test.battery.start.quick\n", "")
        && current != expected)
        .then_some(expected)
}

/// Only migrate our previous generated USB credentials, preserving any
/// secondary monitor and leaving custom files alone.
pub fn migrate_users() -> Result<(), Refusal> {
    let _config = NUT_CONFIG.lock().expect("nut lock");
    let s = Store::system()
        .read_checked()
        .map_err(|e| Refusal("ups-failed", e))?;
    if s.mode != "usb" {
        return Ok(());
    }
    let current = std::fs::read_to_string(Path::new(NUT).join("upsd.users"))
        .map_err(|e| Refusal("ups-failed", e.to_string()))?;
    if let Some(users) = upgraded_users(&s, &current) {
        write_nut("upsd.users", &users)?;
        try_run(
            "systemctl",
            &["try-reload-or-restart", "nut-server.service"],
        )
        .ok_or_else(|| Refusal("ups-failed", "Cannot reload NUT permissions".into()))?;
    }
    Ok(())
}

fn write_nut(name: &str, body: &str) -> Result<(), Refusal> {
    let path = Path::new(NUT).join(name);
    write_private(&path, body.as_bytes(), 0o640)?;
    if let Some(group) = nix::unistd::Group::from_name("nut").ok().flatten() {
        nix::unistd::chown(&path, None, Some(group.gid))
            .map_err(|e| Refusal("ups-failed", e.to_string()))?;
    }
    Ok(())
}

/// Writes NUT's files for sharing on `share_on` (only the loopback when
/// empty) and restarts it; the addresses count as in use once it has.
fn apply_on(s: &Settings, share_on: &[String]) -> Result<(), Refusal> {
    let files = config_files(s, share_on);
    for (name, body) in &files {
        write_nut(name, body)?;
    }
    let units: &[&str] = match s.mode.as_str() {
        "usb" => &[
            "nut-driver-enumerator.service",
            "nut-server.service",
            "nut-monitor.service",
        ],
        "network" => &["nut-monitor.service"],
        _ => &[],
    };
    for unit in [
        "nut-monitor.service",
        "nut-server.service",
        "nut-driver-enumerator.service",
        "nut-driver.target",
    ] {
        if !units.contains(&unit) {
            let _ = try_run("systemctl", &["disable", "--now", unit]);
        }
    }
    for unit in units {
        let _ = try_run("systemctl", &["enable", unit]);
        try_run("systemctl", &["restart", unit])
            .ok_or_else(|| Refusal("ups-failed", format!("{unit} did not start; see the logs")))?;
    }
    *LISTENING.lock().expect("ups lock") = share_on.to_vec();
    Ok(())
}

pub(crate) fn parse(params: &Value, old: &Settings) -> Result<Settings, Refusal> {
    let bad = |what: &str| Refusal("request-invalid", what.into());
    let mut s = old.clone();
    s.mode = param_str(params, "mode")?.to_owned();
    if !["off", "usb", "network"].contains(&s.mode.as_str()) {
        return Err(bad("mode is off, usb or network"));
    }
    let text = |k: &str| params[k].as_str().unwrap_or("").trim().to_owned();
    if s.mode == "network" {
        s.host = text("host");
        s.name = if text("name").is_empty() {
            "ups".into()
        } else {
            text("name")
        };
        s.user = text("user");
        s.port = params["port"].as_u64().map_or(NUT_PORT, |p| p as u16);
        // The saved password goes only to the UPS it was entered for.
        let moved = old.mode != "network"
            || old.host != s.host
            || old.port != s.port
            || old.name != s.name
            || old.user != s.user;
        if moved {
            s.password = String::new();
        }
        if !text("password").is_empty() {
            s.password = text("password");
        }
        let host_ok = !s.host.is_empty()
            && s.host.len() <= 253
            && s.host
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || ".-:".contains(c));
        if !host_ok
            || !valid_word(&s.name)
            || !valid_word(&s.user)
            || s.password.is_empty()
            || s.password.contains(char::is_whitespace)
        {
            return Err(bad(
                "a network UPS needs its server, name, user and password",
            ));
        }
    }
    s.charge = params["charge"].as_u64().map_or(s.charge, |c| c as u8);
    s.runtime_minutes = params["runtimeMinutes"]
        .as_u64()
        .map_or(s.runtime_minutes, |m| m as u32);
    s.after_minutes = params["afterMinutes"]
        .as_u64()
        .map_or(s.after_minutes, |m| m as u32);
    if s.charge > 90 || s.runtime_minutes > 120 || s.after_minutes > 1440 {
        return Err(bad(
            "a charge up to 90%, up to 120 minutes left, or up to a day on battery",
        ));
    }
    s.share = params["share"] == true && s.mode == "usb";
    if let Some(devices) = params["devices"].as_array() {
        s.devices = devices
            .iter()
            .filter_map(|d| d.as_str())
            .filter(|d| d.len() <= 64 && valid_word(d))
            .map(String::from)
            .collect();
    }
    Ok(s)
}

/// Changes the UPS settings and restarts NUT. A direct call, not an
/// operation, so the network UPS's password is never kept in an operation
/// record. An empty password keeps the stored one.
pub fn configure(store: &Store, params: &Value) -> Result<Value, Refusal> {
    let mut s = parse(params, &store.read())?;
    if s.monitor_password.is_empty() {
        s.monitor_password = random_secret()?;
    }
    if s.share && s.share_password.is_empty() {
        s.share_password = random_secret()?;
    }
    // With NUT's files and the watch held, so neither a refresh nor a
    // decision runs between the old settings and the new.
    let _config = NUT_CONFIG.lock().expect("nut lock");
    let mut watch = WATCH.lock().expect("ups lock");
    apply(&s)?;
    store.write(&s)?;
    watch.follow(s.target());
    keep(&mut watch);
    Ok(s.view())
}

/// Brings back settings from a configuration backup.
pub fn restore(store: &Store, mut s: Settings) -> Result<(), Refusal> {
    // This system's own secrets, never the backup's.
    s.monitor_password = random_secret()?;
    s.share_password = if s.share {
        random_secret()?
    } else {
        String::new()
    };
    let _config = NUT_CONFIG.lock().expect("nut lock");
    let mut watch = WATCH.lock().expect("ups lock");
    if s.mode != "off" {
        apply(&s)?;
    }
    store.write(&s)?;
    watch.follow(s.target());
    keep(&mut watch);
    Ok(())
}

/// `ups`: the settings (without passwords) and, when a UPS is set, its
/// state now, a shutdown on its way (`shuttingDown: {reason, at,
/// emergency}`) and the last one called off (`cancelledAt`).
pub struct StatusQuery(pub std::sync::Arc<Store>);

impl Query for StatusQuery {
    fn name(&self) -> &'static str {
        "ups"
    }

    fn run(&self, _params: &Value) -> Result<Value, Refusal> {
        let s = self.0.read();
        let mut out = json!({ "settings": s.view() });
        if let Some(target) = s.target() {
            out["status"] =
                read_status(&target).map_or(json!({ "state": "unreachable" }), |v| summary(&v));
            let watch = WATCH.lock().expect("ups lock");
            if let Some(shutdown) = &watch.shutdown {
                out["shuttingDown"] = json!({ "reason": shutdown.reason, "at": shutdown.at, "emergency": shutdown.emergency });
            }
            if let Some(at) = watch.cancelled_at {
                out["cancelledAt"] = json!(at);
            }
        }
        Ok(out)
    }
}

/// A shutdown on its way.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Shutdown {
    pub reason: String,
    /// When the server powers off.
    pub at: i64,
    /// The UPS itself says its battery is low: NUT shuts down at once.
    pub emergency: bool,
}

struct Watch {
    /// Whether this start's clean-up is done.
    loaded: bool,
    /// The UPS the countdown and the battery time belong to.
    target: Option<String>,
    /// When NUT was asked to shut everything down.
    fsd_at: Option<i64>,
    on_battery_since: Option<i64>,
    shutdown: Option<Shutdown>,
    cancelled_at: Option<i64>,
    /// The addresses' last check, to follow a changed home address.
    checked: i64,
    swept: bool,
    /// A saved shutdown that couldn't be read stays on disk for a later
    /// start until a new one replaces it.
    saved_unreadable: bool,
}

impl Watch {
    /// A countdown and a battery time belong to one UPS: watching another,
    /// or none, starts from nothing.
    fn follow(&mut self, target: Option<String>) {
        if self.target != target {
            self.target = target;
            self.shutdown = None;
            self.on_battery_since = None;
            self.fsd_at = None;
        }
    }
}

static WATCH: Mutex<Watch> = Mutex::new(Watch {
    loaded: false,
    target: None,
    fsd_at: None,
    on_battery_since: None,
    shutdown: None,
    cancelled_at: None,
    checked: 0,
    swept: false,
    saved_unreadable: false,
});

/// How long desktops and the dashboard get before the owner's rule powers
/// the server off.
pub const WARNING_SECONDS: i64 = 60;
/// NUT's own delay after the UPS reports a low battery (`FINALDELAY`).
pub const EMERGENCY_SECONDS: i64 = 5;

/// What the watch decides from the UPS's state now. Pure, for tests:
/// returns the shutdown to start, whether a pending one is called off, and
/// whether its time has come.
pub fn decide(
    s: &Settings,
    status: &Value,
    on_battery_since: Option<i64>,
    pending: Option<&Shutdown>,
    now: i64,
) -> (Option<Shutdown>, bool, bool) {
    let state = status["state"].as_str().unwrap_or("");
    if state == "low" {
        // NUT's monitor powers off on its own; say so with its real deadline.
        // Never later than a shutdown already on its way.
        let start = pending.is_none_or(|p| !p.emergency).then(|| Shutdown {
            reason: "the UPS reports its battery is low".into(),
            at: pending.map_or(now + EMERGENCY_SECONDS, |p| {
                p.at.min(now + EMERGENCY_SECONDS)
            }),
            emergency: true,
        });
        // Due against the deadline in force from this sample on.
        let due = start
            .as_ref()
            .or(pending)
            .is_some_and(|p| now >= p.at + EMERGENCY_GRACE_SECONDS);
        return (start, false, due);
    }
    match pending {
        // Power back in time calls it off, an emergency included.
        Some(_) if state == "mains" => (None, true, false),
        // Otherwise the deadline holds, also when the UPS can't be read
        // (`unknown`): it may be gone with the power. An emergency is NUT's
        // to carry out; if it hasn't, the server powers off itself.
        Some(p) if p.emergency => (None, false, now >= p.at + EMERGENCY_GRACE_SECONDS),
        Some(p) => (None, false, now >= p.at),
        None => match should_shut_down(s, status, on_battery_since, now) {
            Some(reason) => (
                Some(Shutdown {
                    reason,
                    at: now + WARNING_SECONDS,
                    emergency: false,
                }),
                false,
                false,
            ),
            None => (None, false, false),
        },
    }
}

/// How long after NUT's own deadline the server powers off by itself when
/// NUT hasn't.
const EMERGENCY_GRACE_SECONDS: i64 = 60;

/// Where a shutdown on its way is kept for a restart of this service.
const PENDING: &str = "/run/enzimos-server-system/ups-shutdown.json";

/// A shutdown on its way, as kept: for one UPS, in one boot.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Kept {
    boot: String,
    target: String,
    shutdown: Shutdown,
    on_battery_since: Option<i64>,
    fsd_at: Option<i64>,
}

fn boot_id() -> Option<String> {
    std::fs::read_to_string("/proc/sys/kernel/random/boot_id")
        .ok()
        .map(|b| b.trim().to_owned())
        .filter(|b| !b.is_empty())
}

/// What the saved shutdown file holds.
#[derive(Debug)]
enum Saved {
    Missing,
    Unreadable(String),
    Found(Kept),
}

fn read_saved(path: &Path) -> Saved {
    match std::fs::read(path) {
        Ok(bytes) => match serde_json::from_slice(&bytes) {
            Ok(kept) => Saved::Found(kept),
            Err(e) => Saved::Unreadable(e.to_string()),
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Saved::Missing,
        Err(e) => Saved::Unreadable(e.to_string()),
    }
}

/// At start, before anything can change the settings: a shutdown kept by
/// this service before a restart, in this boot and for this UPS, goes on;
/// anything else kept is dropped, except a file that can't be read, which
/// stays. Later calls do nothing.
pub fn load_pending(store: &Store) {
    let mut watch = WATCH.lock().expect("ups lock");
    if watch.loaded {
        return;
    }
    let boot = boot_id();
    let settings = store.read_checked();
    let saved = judgeable(read_saved(Path::new(PENDING)), boot.as_deref(), &settings);
    if let Saved::Unreadable(why) = &saved {
        tracing::error!(error = %why, path = PENDING, "the saved UPS shutdown can't be read; it is left in place");
    }
    let target = settings.ok().and_then(|s| s.target());
    if load_saved(
        &mut watch,
        saved,
        boot.as_deref().unwrap_or_default(),
        target.as_deref(),
    ) {
        forget_kept();
    }
}

/// Without the boot or the settings a saved shutdown can't be judged: it
/// stays as if unreadable.
fn judgeable(saved: Saved, boot: Option<&str>, settings: &Result<Settings, String>) -> Saved {
    match (saved, boot, settings) {
        (Saved::Found(_), None, _) => Saved::Unreadable("the boot id can't be read".into()),
        (Saved::Found(_), _, Err(e)) => {
            Saved::Unreadable(format!("the UPS settings can't be read: {e}"))
        }
        (saved, _, _) => saved,
    }
}

/// Loads what was saved; true when the saved file should go.
fn load_saved(watch: &mut Watch, saved: Saved, boot: &str, target: Option<&str>) -> bool {
    match saved {
        Saved::Missing => {
            load_into(watch, None, boot, target);
            false
        }
        Saved::Unreadable(_) => {
            watch.saved_unreadable = true;
            load_into(watch, None, boot, target);
            false
        }
        Saved::Found(kept) => {
            load_into(watch, Some(kept), boot, target);
            watch.shutdown.is_none()
        }
    }
}

fn load_into(watch: &mut Watch, kept: Option<Kept>, boot: &str, target: Option<&str>) {
    watch.loaded = true;
    if let Some(k) = kept.filter(|k| kept_applies(k, boot, target)) {
        watch.target = Some(k.target);
        watch.shutdown = Some(k.shutdown);
        watch.on_battery_since = k.on_battery_since;
        watch.fsd_at = k.fsd_at;
    }
}

fn forget_kept() {
    match std::fs::remove_file(PENDING) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => tracing::warn!(error = %e, "the saved UPS shutdown couldn't be removed"),
    }
}

/// What [`keep`] does with the saved shutdown.
#[derive(Debug, PartialEq)]
enum Keeping {
    Save(Kept),
    Forget,
    /// An unreadable file stays until a new shutdown replaces it.
    Leave,
}

fn keeping(watch: &Watch, boot: Option<String>) -> Keeping {
    match (&watch.shutdown, &watch.target, boot) {
        // Saved for no boot, it would never apply: what is saved stays.
        (Some(_), Some(_), None) => Keeping::Leave,
        (Some(shutdown), Some(target), Some(boot)) => Keeping::Save(Kept {
            boot,
            target: target.clone(),
            shutdown: shutdown.clone(),
            on_battery_since: watch.on_battery_since,
            fsd_at: watch.fsd_at,
        }),
        _ if watch.saved_unreadable => Keeping::Leave,
        _ => Keeping::Forget,
    }
}

/// Saves the shutdown on its way, or forgets the saved one.
fn keep(watch: &mut Watch) {
    match keeping(watch, boot_id()) {
        Keeping::Save(kept) => match write_private(
            Path::new(PENDING),
            &serde_json::to_vec(&kept).expect("json"),
            0o600,
        ) {
            Ok(()) => watch.saved_unreadable = false,
            Err(e) => {
                tracing::warn!(error = %e.1, "the UPS shutdown on its way couldn't be saved")
            }
        },
        Keeping::Forget => forget_kept(),
        Keeping::Leave => {}
    }
}

/// Whether a kept shutdown still belongs here: this boot, this UPS. What
/// the UPS says next then decides it (mains calls it off, silence lets the
/// deadline stand).
fn kept_applies(kept: &Kept, boot: &str, target: Option<&str>) -> bool {
    !boot.is_empty() && kept.boot == boot && Some(kept.target.as_str()) == target
}

/// How a due shutdown is carried out.
#[derive(Debug, PartialEq, Eq)]
pub enum PowerOff {
    /// NUT's forced shutdown, so machines sharing a USB UPS go first.
    Fsd,
    /// NUT has the shutdown in hand; give it time.
    Wait,
    /// Straight to the system's own power-off, whatever NUT does.
    Direct,
}

/// The way to power off now. NUT goes first with a USB UPS; if the server
/// still runs [`EMERGENCY_GRACE_SECONDS`] later (the monitor took the
/// command and did nothing), the server powers itself off. An emergency is
/// only due once NUT's own deadline has passed, so it goes straight there.
pub fn power_action(usb: bool, emergency: bool, fsd_at: Option<i64>, now: i64) -> PowerOff {
    match (usb && !emergency, fsd_at) {
        (true, None) => PowerOff::Fsd,
        (true, Some(t)) if now < t + EMERGENCY_GRACE_SECONDS => PowerOff::Wait,
        _ => PowerOff::Direct,
    }
}

/// Every few seconds: applies the owner's rules. When they say so, the
/// server says why (for the dashboard and paired desktops, which watch the
/// `ups` query), waits [`WARNING_SECONDS`] and powers off, trying again if
/// that fails. Power coming back before then calls it off.
pub fn tick(store: &Store, now: i64) {
    // Settings that can't be read change nothing, a countdown included.
    let s = match store.read_checked() {
        Ok(s) => s,
        Err(e) => {
            tracing::error!(error = %e, "the UPS settings can't be read; nothing changes");
            return;
        }
    };
    {
        let mut watch = WATCH.lock().expect("ups lock");
        // A timer an earlier version may have left behind.
        if !watch.swept {
            watch.swept = true;
            let _ = try_run("systemctl", &["stop", "enzimos-server-ups-shutdown.timer"]);
        }
        // The home address can change (DHCP, the network page): NUT follows.
        if s.share && s.mode == "usb" && now - watch.checked >= 60 {
            watch.checked = now;
            // No home address any more (the network went away): only the
            // loopback, never an address that may now belong elsewhere. A
            // failed restart leaves the old addresses recorded, so the next
            // check tries again.
            let now_on = home_addresses();
            if *LISTENING.lock().expect("ups lock") != now_on {
                drop(watch);
                let _config = NUT_CONFIG.lock().expect("nut lock");
                if let Some(current) = refresh_settings(store) {
                    tracing::info!(?now_on, "the home address changed; NUT listens there now");
                    if let Err(e) = apply_on(&current, &now_on) {
                        tracing::warn!(message = %e.1, "NUT not moved to the new address");
                    }
                }
            }
        }
    }
    load_pending(store);
    // Read before deciding, outside the lock: a slow UPS holds up nothing.
    let read = s.target().and_then(|t| read_status(&t).map(|v| (t, v)));
    let mut watch = WATCH.lock().expect("ups lock");
    // The settings may have changed while the UPS was read.
    let Ok(s) = store.read_checked() else {
        return;
    };
    watch.follow(s.target());
    let Some(target) = s.target() else {
        keep(&mut watch);
        return;
    };
    // A UPS that can't be read is `unknown`: nothing new starts, and a
    // shutdown already on its way still happens.
    let status = match read.filter(|(t, _)| *t == target) {
        Some((_, vars)) => {
            let status = summary(&vars);
            match status["state"].as_str() {
                Some("battery" | "low") => {
                    watch.on_battery_since.get_or_insert(now);
                }
                _ => watch.on_battery_since = None,
            }
            status
        }
        None if watch.shutdown.is_some() => json!({ "state": "unknown" }),
        None => {
            keep(&mut watch);
            return;
        }
    };
    let (start, cancel, due) = decide(
        &s,
        &status,
        watch.on_battery_since,
        watch.shutdown.as_ref(),
        now,
    );
    if let Some(start) = start {
        tracing::warn!(reason = %start.reason, at = start.at, "shutting down on UPS battery");
        watch.shutdown = Some(start);
    }
    if cancel {
        tracing::info!("power is back; the shutdown is called off");
        watch.shutdown = None;
        watch.fsd_at = None;
        watch.cancelled_at = Some(now);
    }
    if due {
        let emergency = watch.shutdown.as_ref().is_some_and(|p| p.emergency);
        match power_action(s.mode == "usb", emergency, watch.fsd_at, now) {
            PowerOff::Fsd => {
                if try_run("upsmon", &["-c", "fsd"]).is_some() {
                    watch.fsd_at = Some(now);
                } else if try_run("systemctl", &["poweroff"]).is_none() {
                    // Neither took it: both again on the next tick.
                    tracing::error!("powering off failed; trying again");
                }
            }
            PowerOff::Wait => {}
            PowerOff::Direct => {
                if try_run("systemctl", &["poweroff"]).is_none() {
                    // Left due: the next tick tries again.
                    tracing::error!("powering off failed; trying again");
                }
            }
        }
    }
    keep(&mut watch);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migrate_only_legacy_usb_permissions() {
        for share in [true, false] {
            let s = Settings {
                mode: "usb".into(),
                share,
                monitor_password: "secret".into(),
                share_password: "shared".into(),
                ..Default::default()
            };
            let users = &config_files(&s, &[])["upsd.users"];
            let old = users.replace("\tinstcmds = test.battery.start.quick\n", "");
            assert_eq!(upgraded_users(&s, &old).as_ref(), Some(users));
            assert!(upgraded_users(&s, users).is_none());
            assert!(upgraded_users(&s, "custom").is_none());
        }
    }
    #[test]
    fn nut_files_for_each_mode() {
        let mut s = Settings {
            mode: "usb".into(),
            monitor_password: "m0n".into(),
            ..Settings::default()
        };
        let f = config_files(&s, &[]);
        assert_eq!(f["nut.conf"].lines().last(), Some("MODE=standalone"));
        assert!(
            f["upsd.conf"].contains("LISTEN 127.0.0.1 3493") && !f["upsd.conf"].contains("0.0.0.0")
        );
        assert!(f["upsmon.conf"].contains("MONITOR ups@localhost 1 enzimos-monitor m0n primary"));
        assert!(!f["upsd.users"].contains("enzimos-share"));
        s.share = true;
        s.share_password = "sh4re".into();
        let f = config_files(&s, &["192.168.1.20".to_owned(), "fd00::20".to_owned()]);
        assert!(
            f["nut.conf"].contains("MODE=netserver")
                && f["upsd.conf"].contains("LISTEN 192.168.1.20 3493\nLISTEN fd00::20 3493")
                && !f["upsd.conf"].contains("0.0.0.0")
                && !f["upsd.conf"].contains("LISTEN :: ")
        );
        assert!(
            f["upsd.users"].contains("[enzimos-share]\n\tpassword = sh4re\n\tupsmon secondary")
        );
        let net = Settings {
            mode: "network".into(),
            host: "nas.local".into(),
            name: "apc".into(),
            user: "monuser".into(),
            password: "secret".into(),
            ..Settings::default()
        };
        let f = config_files(&net, &[]);
        assert!(f["nut.conf"].contains("MODE=netclient") && !f.contains_key("upsd.conf"));
        assert!(f["upsmon.conf"].contains("MONITOR apc@nas.local:3493 1 monuser secret secondary"));
        assert_eq!(
            config_files(&Settings::default(), &[])["nut.conf"]
                .lines()
                .last(),
            Some("MODE=none")
        );
    }

    #[test]
    fn the_rules_decide_when_to_shut_down() {
        let s = Settings {
            charge: 30,
            runtime_minutes: 5,
            after_minutes: 10,
            ..Settings::default()
        };
        let vars = |status: &str, charge: &str, runtime: &str| -> Value {
            summary(
                &[
                    ("ups.status", status),
                    ("battery.charge", charge),
                    ("battery.runtime", runtime),
                ]
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
            )
        };
        assert!(should_shut_down(&s, &vars("OL", "20", "60"), None, 0).is_none());
        assert!(should_shut_down(&s, &vars("OB DISCHRG", "80", "3000"), Some(0), 60).is_none());
        assert!(
            should_shut_down(&s, &vars("OB DISCHRG", "29", "3000"), Some(0), 60)
                .unwrap()
                .contains("29%")
        );
        assert!(
            should_shut_down(&s, &vars("OB DISCHRG", "80", "240"), Some(0), 60)
                .unwrap()
                .contains("4 minutes")
        );
        assert!(
            should_shut_down(&s, &vars("OB DISCHRG", "80", "3000"), Some(0), 600)
                .unwrap()
                .contains("10 minutes")
        );
        assert!(
            should_shut_down(&s, &vars("OB LB", "80", "3000"), Some(0), 1)
                .unwrap()
                .contains("low")
        );
        assert_eq!(vars("OL CHRG RB", "100", "3000")["replaceBattery"], true);
    }

    #[test]
    fn settings_are_checked() {
        let old = Settings::default();
        assert!(
            parse(
                &json!({"mode": "network", "host": "nas.local", "user": "u", "password": "p"}),
                &old
            )
            .is_ok()
        );
        assert!(
            parse(
                &json!({"mode": "network", "host": "nas.local; rm", "user": "u", "password": "p"}),
                &old
            )
            .is_err()
        );
        assert!(
            parse(
                &json!({"mode": "network", "host": "nas", "user": "u", "password": ""}),
                &old
            )
            .is_err()
        );
        assert!(parse(&json!({"mode": "usb", "charge": 95}), &old).is_err());
        let s = parse(
            &json!({"mode": "network", "host": "nas", "user": "u", "password": "p", "share": true}),
            &old,
        )
        .unwrap();
        assert!(!s.share, "only a USB UPS is shared");
    }

    #[test]
    fn a_new_network_ups_needs_its_password_again() {
        let old = parse(
            &json!({"mode": "network", "host": "nas.lan", "user": "mon", "password": "pw"}),
            &Settings::default(),
        )
        .unwrap();
        let same = parse(
            &json!({"mode": "network", "host": "nas.lan", "user": "mon", "password": ""}),
            &old,
        )
        .unwrap();
        assert_eq!(same.password, "pw");
        assert!(
            parse(
                &json!({"mode": "network", "host": "other.lan", "user": "mon", "password": ""}),
                &old
            )
            .is_err()
        );
        assert!(
            parse(
                &json!({"mode": "network", "host": "nas.lan", "user": "admin", "password": ""}),
                &old
            )
            .is_err()
        );
    }

    #[test]
    fn only_home_addresses_are_shared_on() {
        assert!(
            home_address("192.168.1.20") && home_address("10.0.0.5") && home_address("fd12::5")
        );
        assert!(
            !home_address("203.0.113.7")
                && !home_address("2001:db8::1")
                && !home_address("fe80::1")
                && !home_address("0.0.0.0")
        );
    }

    #[test]
    fn one_shutdown_decision_with_a_real_deadline() {
        let s = Settings {
            mode: "usb".into(),
            charge: 50,
            runtime_minutes: 0,
            ..Settings::default()
        };
        let battery = json!({"state": "battery", "charge": 40.0});
        let (start, cancel, due) = decide(&s, &battery, Some(0), None, 100);
        let start = start.unwrap();
        assert_eq!(
            (start.at, start.emergency, cancel, due),
            (160, false, false, false)
        );
        // Not yet, then due, and due again if powering off failed.
        assert_eq!(
            decide(&s, &battery, Some(0), Some(&start), 159),
            (None, false, false)
        );
        assert_eq!(
            decide(&s, &battery, Some(0), Some(&start), 160),
            (None, false, true)
        );
        assert_eq!(
            decide(&s, &battery, Some(0), Some(&start), 175),
            (None, false, true)
        );
        // Mains back before the deadline calls it off.
        assert_eq!(
            decide(&s, &json!({"state": "mains"}), None, Some(&start), 130),
            (None, true, false)
        );
        // A low battery is NUT's emergency: five seconds, nothing for us to run.
        let (low, _, _) = decide(&s, &json!({"state": "low"}), Some(0), Some(&start), 140);
        let low = low.unwrap();
        assert!(low.emergency && low.at == 145);
        assert_eq!(
            decide(&s, &json!({"state": "low"}), Some(0), Some(&low), 200),
            (None, false, false)
        );
    }

    #[test]
    fn the_server_powers_off_even_when_nut_does_nothing() {
        // NUT first with a USB UPS; if the server still runs a minute after
        // the monitor took the command, the system's own power-off.
        assert_eq!(power_action(true, false, None, 100), PowerOff::Fsd);
        assert_eq!(power_action(true, false, Some(100), 159), PowerOff::Wait);
        assert_eq!(power_action(true, false, Some(100), 160), PowerOff::Direct);
        assert_eq!(power_action(true, false, Some(100), 400), PowerOff::Direct);
        // An emergency is due only after NUT's own deadline: no NUT again.
        assert_eq!(power_action(true, true, None, 100), PowerOff::Direct);
        assert_eq!(power_action(false, false, None, 100), PowerOff::Direct);
    }

    #[test]
    fn a_kept_shutdown_belongs_to_its_boot_and_ups() {
        let kept = Kept {
            boot: "b1".into(),
            target: "apc@nas:3493".into(),
            shutdown: Shutdown {
                reason: "battery at 40%".into(),
                at: 160,
                emergency: false,
            },
            on_battery_since: Some(100),
            fsd_at: None,
        };
        // A restart of the service in the same boot, same UPS: it goes on,
        // and what the UPS says next decides it.
        assert!(kept_applies(&kept, "b1", Some("apc@nas:3493")));
        let s = Settings::default();
        assert_eq!(
            decide(
                &s,
                &json!({"state": "unknown"}),
                None,
                Some(&kept.shutdown),
                160
            ),
            (None, false, true)
        );
        assert_eq!(
            decide(
                &s,
                &json!({"state": "mains"}),
                None,
                Some(&kept.shutdown),
                150
            ),
            (None, true, false)
        );
        // A new boot, another UPS, or none: dropped.
        assert!(!kept_applies(&kept, "b2", Some("apc@nas:3493")));
        assert!(!kept_applies(&kept, "b1", Some("ups@localhost")));
        assert!(!kept_applies(&kept, "b1", None));
        assert!(!kept_applies(&kept, "", Some("apc@nas:3493")));
    }

    #[test]
    fn a_saved_shutdown_is_kept_when_the_boot_or_settings_cant_be_read() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::at(&dir.path().join("ups.json"));
        assert_eq!(store.read_checked().unwrap().mode, "off");
        std::fs::write(dir.path().join("ups.json"), b"{ broken").unwrap();
        let broken = store.read_checked();
        assert!(broken.is_err());
        let found = || {
            Saved::Found(Kept {
                boot: "b1".into(),
                target: "ups@localhost".into(),
                shutdown: Shutdown {
                    reason: "battery at 10%".into(),
                    at: 60,
                    emergency: false,
                },
                on_battery_since: Some(1),
                fsd_at: None,
            })
        };
        let fine = Ok(Settings::default());
        assert!(matches!(
            judgeable(found(), Some("b1"), &fine),
            Saved::Found(_)
        ));
        assert!(matches!(
            judgeable(found(), None, &fine),
            Saved::Unreadable(_)
        ));
        assert!(matches!(
            judgeable(found(), Some("b1"), &broken),
            Saved::Unreadable(_)
        ));
        assert!(matches!(
            judgeable(Saved::Missing, None, &broken),
            Saved::Missing
        ));
    }

    #[test]
    fn an_unreadable_saved_shutdown_stays_until_a_new_one_replaces_it() {
        let dir = std::env::temp_dir().join(format!("ups-saved-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("ups-shutdown.json");
        assert!(matches!(read_saved(&path), Saved::Missing));
        std::fs::write(&path, b"{ not json").unwrap();
        let saved = read_saved(&path);
        assert!(matches!(saved, Saved::Unreadable(_)), "{saved:?}");
        // A directory where the file should be can't be read either.
        assert!(matches!(read_saved(&dir), Saved::Unreadable(_)));
        std::fs::remove_file(&path).unwrap();
        std::fs::remove_dir(&dir).unwrap();
        let mut watch = Watch {
            loaded: false,
            target: None,
            fsd_at: None,
            on_battery_since: None,
            shutdown: None,
            cancelled_at: None,
            checked: 0,
            swept: false,
            saved_unreadable: false,
        };
        assert!(!load_saved(&mut watch, saved, "b1", Some("ups@localhost")));
        assert!(watch.loaded && watch.saved_unreadable && watch.shutdown.is_none());
        // With nothing on its way, saving leaves the unreadable file alone;
        // a shutdown on its way replaces it.
        assert_eq!(keeping(&watch, Some("b1".into())), Keeping::Leave);
        let mut due = Watch {
            target: Some("ups@localhost".into()),
            shutdown: Some(Shutdown {
                reason: "battery at 10%".into(),
                at: 60,
                emergency: false,
            }),
            ..watch
        };
        assert!(matches!(keeping(&due, Some("b1".into())), Keeping::Save(_)));
        due.shutdown = None;
        let mut fresh = Watch {
            saved_unreadable: false,
            loaded: false,
            ..due
        };
        assert!(!load_saved(&mut fresh, Saved::Missing, "b1", None));
        assert!(!fresh.saved_unreadable);
        assert_eq!(keeping(&fresh, Some("b1".into())), Keeping::Forget);
        // With the boot unknown, a shutdown on its way leaves what is saved.
        let unknown_boot = Watch {
            target: Some("ups@localhost".into()),
            shutdown: Some(Shutdown {
                reason: "battery at 10%".into(),
                at: 60,
                emergency: false,
            }),
            ..fresh
        };
        assert_eq!(keeping(&unknown_boot, None), Keeping::Leave);
    }

    #[test]
    fn a_save_before_the_first_tick_keeps_the_shutdown() {
        let target = "apc@nas:3493";
        let kept = Kept {
            boot: "b1".into(),
            target: target.into(),
            shutdown: Shutdown {
                reason: "battery at 40%".into(),
                at: 160,
                emergency: false,
            },
            on_battery_since: Some(100),
            fsd_at: None,
        };
        let mut watch = Watch {
            loaded: false,
            target: None,
            fsd_at: None,
            on_battery_since: None,
            shutdown: None,
            cancelled_at: None,
            checked: 0,
            swept: false,
            saved_unreadable: false,
        };
        // Loaded at start; then the owner saves the same UPS before the
        // watcher's first look.
        load_into(&mut watch, Some(kept.clone()), "b1", Some(target));
        watch.follow(Some(target.into()));
        assert_eq!(watch.shutdown.as_ref(), Some(&kept.shutdown));
        // The UPS stays silent: the deadline still comes.
        let s = Settings::default();
        assert_eq!(
            decide(
                &s,
                &json!({"state": "unknown"}),
                None,
                watch.shutdown.as_ref(),
                160
            ),
            (None, false, true)
        );
        // Another UPS saved instead drops it.
        watch.follow(Some("ups@localhost".into()));
        assert!(watch.shutdown.is_none());
    }

    #[test]
    fn testing_does_not_mask_a_power_failure() {
        let mut vars = BTreeMap::from([
            ("ups.status".to_string(), "OL".to_string()),
            (
                "ups.test.result".to_string(),
                "Test in progress".to_string(),
            ),
        ]);
        let s = Settings::default();
        vars.insert("ups.status".into(), "OB LB".into());
        let low = summary(&vars);
        assert_eq!(low["state"], "low");
        assert_eq!(low["testing"], true);
        let pending = decide(&s, &low, None, None, 10).0.unwrap();
        vars.insert("ups.status".into(), "OL".into());
        for source in ["ups.test.result", "ups.status"] {
            if source == "ups.status" {
                vars.remove("ups.test.result");
                vars.insert("ups.status".into(), "OL TEST".into());
            }
            let restored = summary(&vars);
            assert_eq!(restored["state"], "mains");
            assert_eq!(restored["testing"], true);
            let (start, cancel, due) = decide(&s, &restored, None, Some(&pending), pending.at);
            assert!(start.is_none() && cancel && !due);
        }
    }
    #[test]
    fn a_low_battery_at_the_end_of_the_grace_powers_off_at_once() {
        let s = Settings::default();
        let warned = Shutdown {
            reason: "battery at 40%".into(),
            at: 100,
            emergency: false,
        };
        // NUT was asked at 100; at 160 its grace is over and the UPS reports
        // a low battery for the first time.
        let (start, _, due) = decide(&s, &json!({"state": "low"}), Some(0), Some(&warned), 160);
        assert_eq!(start.map(|p| (p.at, p.emergency)), Some((100, true)));
        assert!(due);
        assert_eq!(power_action(true, true, Some(100), 160), PowerOff::Direct);
    }

    #[test]
    fn a_low_battery_never_pushes_a_shutdown_back() {
        let s = Settings::default();
        let soon = Shutdown {
            reason: "battery at 40%".into(),
            at: 102,
            emergency: false,
        };
        let (low, _, _) = decide(&s, &json!({"state": "low"}), Some(0), Some(&soon), 100);
        assert_eq!(low.unwrap().at, 102);
    }

    #[test]
    fn a_refresh_applies_only_current_sharing() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::at(&dir.path().join("ups.json"));
        store
            .write(&Settings {
                mode: "usb".into(),
                share: true,
                ..Settings::default()
            })
            .unwrap();
        assert!(refresh_settings(&store).is_some());
        // Turned off, or moved to a network UPS, while a refresh waited.
        store.write(&Settings::default()).unwrap();
        assert!(refresh_settings(&store).is_none());
        store
            .write(&Settings {
                mode: "network".into(),
                host: "nas".into(),
                ..Settings::default()
            })
            .unwrap();
        assert!(refresh_settings(&store).is_none());
    }

    #[test]
    fn another_ups_starts_from_nothing() {
        let mut watch = Watch {
            loaded: true,
            target: Some("ups@localhost".into()),
            fsd_at: Some(5),
            on_battery_since: Some(1),
            shutdown: Some(Shutdown {
                reason: "battery at 40%".into(),
                at: 60,
                emergency: false,
            }),
            cancelled_at: None,
            checked: 0,
            swept: true,
            saved_unreadable: false,
        };
        // The same UPS keeps its countdown, also through silence.
        watch.follow(Some("ups@localhost".into()));
        assert!(watch.shutdown.is_some() && watch.on_battery_since == Some(1));
        // Another UPS, or none, can't inherit it.
        watch.follow(Some("ups@nas:3493".into()));
        assert!(
            watch.shutdown.is_none() && watch.on_battery_since.is_none() && watch.fsd_at.is_none()
        );
        watch.shutdown = Some(Shutdown {
            reason: "x".into(),
            at: 1,
            emergency: true,
        });
        watch.follow(None);
        assert!(watch.shutdown.is_none() && watch.target.is_none());
    }

    #[test]
    fn a_shutdown_happens_even_when_the_ups_goes_quiet() {
        let s = Settings {
            mode: "network".into(),
            charge: 50,
            ..Settings::default()
        };
        let start = Shutdown {
            reason: "battery at 40%".into(),
            at: 160,
            emergency: false,
        };
        let unknown = json!({"state": "unknown"});
        // The UPS stops answering during the countdown: the deadline holds.
        assert_eq!(
            decide(&s, &unknown, None, Some(&start), 150),
            (None, false, false)
        );
        assert_eq!(
            decide(&s, &unknown, None, Some(&start), 160),
            (None, false, true)
        );
        // Without a shutdown on its way, silence starts nothing.
        assert_eq!(decide(&s, &unknown, None, None, 160).0, None);
        // An emergency NUT didn't carry out: the server powers off itself a
        // minute after NUT's deadline, also with the UPS gone quiet.
        let low = Shutdown {
            reason: "low".into(),
            at: 145,
            emergency: true,
        };
        assert_eq!(
            decide(&s, &unknown, None, Some(&low), 204),
            (None, false, false)
        );
        assert_eq!(
            decide(&s, &unknown, None, Some(&low), 205),
            (None, false, true)
        );
        assert_eq!(
            decide(&s, &json!({"state": "low"}), Some(0), Some(&low), 205),
            (None, false, true)
        );
        // Power back before then calls an emergency off too.
        assert_eq!(
            decide(&s, &json!({"state": "mains"}), None, Some(&low), 150),
            (None, true, false)
        );
    }
}
