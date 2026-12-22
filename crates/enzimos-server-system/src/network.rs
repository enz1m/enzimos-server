//! The server's network through NetworkManager: interfaces and their
//! addresses, bonds, VLANs and the LAN bridge VMs and apps can share.
//!
//! Every change that could cut the dashboard off runs inside a NetworkManager
//! checkpoint covering all devices. The dashboard confirms the change from
//! wherever it reaches the server afterwards; until then the old setup comes
//! back by itself when the checkpoint's time runs out, and connections the
//! change added are deleted. One change waits for confirmation at a time.

use std::collections::BTreeMap;
use std::net::IpAddr;
pub mod discovery;
mod journal;
mod topology;
use journal::{pending, saved};
use tokio::sync::Mutex;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::operation::Refusal;
use crate::provider::{ProgressFn, Provider, RunFuture};
use crate::query::Query;
use crate::storage::{param_str, run, try_run};

/// The bridge on the home network that VMs and apps can share.
pub const LAN_BRIDGE: &str = "enzimos-lan";
/// How long a change waits for the dashboard before it is undone.
pub const REVERT_SECONDS: u32 = 120;
/// The longest a change takes to make (connections coming up).
const APPLY_SECONDS: u32 = 300;
const PREFIX: &str = "enzimOS Server";
/// In a bond's saved originals: the member that carried the address.
const CARRIER: &str = "@carrier";
const STATE: &str = "/var/lib/enzimos-server-system/network.json";
const BOND_MODES: &[&str] = &["active-backup", "802.3ad", "balance-alb"];

fn bad(what: impl Into<String>) -> Refusal {
    Refusal("request-invalid", what.into())
}

/// Undoes nmcli's terse escaping (`\:` and `\\`).
fn unescape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            if let Some(n) = chars.next() {
                out.push(n);
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// One record of `nmcli -t -m multiline` output: keys without their `[n]`
/// index, each with its values in order.
pub type Record = BTreeMap<String, Vec<String>>;

/// Splits `nmcli -t -m multiline` output into records; a record starts again
/// when `first` comes round.
pub fn parse_records(text: &str, first: &str) -> Vec<Record> {
    let mut records: Vec<Record> = Vec::new();
    for line in text.lines() {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let key = key.split('[').next().unwrap_or(key).to_owned();
        if key == first || records.is_empty() {
            records.push(Record::new());
        }
        let value = unescape(value);
        if value.is_empty() || value == "--" {
            records
                .last_mut()
                .expect("a record")
                .entry(key)
                .or_default();
            continue;
        }
        records
            .last_mut()
            .expect("a record")
            .entry(key)
            .or_default()
            .push(value);
    }
    records
}

fn one(r: &Record, key: &str) -> String {
    r.get(key)
        .and_then(|v| v.first())
        .cloned()
        .unwrap_or_default()
}

fn list(r: &Record, key: &str) -> Vec<String> {
    r.get(key)
        .map(|v| {
            v.iter()
                .flat_map(|s| s.split([',', ' ']))
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(String::from)
                .collect()
        })
        .unwrap_or_default()
}

/// Interfaces that come and go with apps and VMs, or aren't networks people
/// manage here.
/// Interfaces that come and go with apps and VMs, by name.
pub fn hidden_name(name: &str) -> bool {
    name == "lo"
        || [
            "docker", "br-", "veth", "virbr", "vnet", "macvtap", "tap", "podman", "cni", "flannel",
        ]
        .iter()
        .any(|p| name.starts_with(p))
}

fn hidden(name: &str, kind: &str) -> bool {
    hidden_name(name)
        || !["ethernet", "bond", "bridge", "vlan", "wifi", "wireguard"].contains(&kind)
}

/// The settings of one connection profile.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Profile {
    pub uuid: String,
    pub id: String,
    pub kind: String,
    pub master: String,
    pub ipv4_method: String,
    pub ipv4_addresses: Vec<String>,
    pub ipv4_gateway: String,
    pub ipv4_dns: Vec<String>,
    pub ipv6_method: String,
    pub ipv6_addresses: Vec<String>,
    pub ipv6_gateway: String,
    pub mac: String,
}

pub fn profile(r: &Record) -> Profile {
    Profile {
        uuid: one(r, "connection.uuid"),
        id: one(r, "connection.id"),
        kind: one(r, "connection.type"),
        master: one(r, "connection.master"),
        ipv4_method: one(r, "ipv4.method"),
        ipv4_addresses: list(r, "ipv4.addresses"),
        ipv4_gateway: one(r, "ipv4.gateway"),
        ipv4_dns: list(r, "ipv4.dns"),
        ipv6_method: one(r, "ipv6.method"),
        ipv6_addresses: list(r, "ipv6.addresses"),
        ipv6_gateway: one(r, "ipv6.gateway"),
        mac: one(r, "802-3-ethernet.cloned-mac-address"),
    }
}

fn load_profile(uuid: &str) -> Option<Profile> {
    let text = try_run(
        "nmcli",
        &["-t", "-m", "multiline", "connection", "show", uuid],
    )?;
    parse_records(&text, "connection.id").first().map(profile)
}

/// An interface as the dashboard shows it.
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Interface {
    pub name: String,
    /// `ethernet`, `bond`, `bridge`, `vlan`, `wifi` or `wireguard`.
    pub kind: String,
    pub state: String,
    pub mac: String,
    pub mtu: u32,
    pub speed_mbps: Option<u32>,
    pub carrier: Option<bool>,
    pub addresses: Vec<String>,
    pub gateway4: String,
    pub gateway6: String,
    pub dns: Vec<String>,
    /// The bond or bridge it is a port of.
    pub port_of: String,
    pub ports: Vec<String>,
    pub vlan: Option<Value>,
    /// Carries the default route.
    pub primary: bool,
    /// Made by this server (a bond, VLAN or bridge it can remove).
    pub managed: bool,
    pub profile: Option<Profile>,
}

/// The state the root service keeps: the member devices' own profiles from
/// before they became ports, restored when the bond or bridge goes.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Saved {
    pub originals: BTreeMap<String, BTreeMap<String, String>>,
}

fn default_route_device() -> String {
    try_run("ip", &["-j", "route", "show", "default"])
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .and_then(|v| v.as_array()?.first()?["dev"].as_str().map(String::from))
        .unwrap_or_default()
}

/// Each device's active connection, by device name. (`nmcli device show`
/// names the connection but not its UUID.)
fn active_connections() -> BTreeMap<String, String> {
    try_run(
        "nmcli",
        &["-t", "-f", "DEVICE,UUID", "connection", "show", "--active"],
    )
    .unwrap_or_default()
    .lines()
    .filter_map(|l| {
        let (dev, uuid) = l.rsplit_once(':')?;
        Some((unescape(dev), uuid.to_owned()))
    })
    .filter(|(dev, uuid)| !dev.is_empty() && !uuid.is_empty())
    .collect()
}

/// Every interface people manage here, with its profile.
pub fn interfaces() -> Vec<Interface> {
    let text = try_run("nmcli", &["-t", "-m", "multiline", "device", "show"]).unwrap_or_default();
    let primary = default_route_device();
    let records = parse_records(&text, "GENERAL.DEVICE");
    let active = active_connections();
    let mut out: Vec<Interface> = Vec::new();
    for r in &records {
        let name = one(r, "GENERAL.DEVICE");
        let kind = one(r, "GENERAL.TYPE");
        if hidden(&name, &kind) {
            continue;
        }
        let state = one(r, "GENERAL.STATE");
        let state = state
            .split_once('(')
            .map(|(_, s)| s.trim_end_matches(')').to_owned())
            .unwrap_or(state);
        let con_uuid = active.get(&name).cloned().unwrap_or_default();
        let profile = (!con_uuid.is_empty())
            .then(|| load_profile(&con_uuid))
            .flatten();
        let speed = std::fs::read_to_string(format!("/sys/class/net/{name}/speed"))
            .ok()
            .and_then(|s| s.trim().parse::<i64>().ok())
            .filter(|s| *s > 0)
            .map(|s| s as u32);
        let carrier = std::fs::read_to_string(format!("/sys/class/net/{name}/carrier"))
            .ok()
            .map(|s| s.trim() == "1");
        let vlan = (kind == "vlan").then(|| {
            let parent = std::fs::read_to_string(format!("/proc/net/vlan/{name}")).ok();
            let id = parent
                .as_deref()
                .and_then(|t| t.split("VID:").nth(1))
                .and_then(|t| t.split_whitespace().next())
                .and_then(|t| t.parse::<u32>().ok());
            let dev = parent
                .as_deref()
                .and_then(|t| t.split("Device:").nth(1))
                .and_then(|t| t.split_whitespace().next())
                .map(String::from);
            json!({ "id": id, "parent": dev })
        });
        let port_of = std::fs::read_link(format!("/sys/class/net/{name}/master"))
            .ok()
            .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
            .unwrap_or_default();
        out.push(Interface {
            managed: name.starts_with("enzimos-")
                || profile
                    .as_ref()
                    .is_some_and(|p| p.id.starts_with(PREFIX) && kind != "ethernet"),
            primary: name == primary,
            mac: one(r, "GENERAL.HWADDR"),
            mtu: one(r, "GENERAL.MTU").parse().unwrap_or(0),
            addresses: [list(r, "IP4.ADDRESS"), list(r, "IP6.ADDRESS")].concat(),
            gateway4: one(r, "IP4.GATEWAY"),
            gateway6: one(r, "IP6.GATEWAY"),
            dns: [list(r, "IP4.DNS"), list(r, "IP6.DNS")].concat(),
            name,
            kind,
            state,
            speed_mbps: speed,
            carrier,
            port_of,
            ports: Vec::new(),
            vlan,
            profile,
        });
    }
    let ports: Vec<(String, String)> = out
        .iter()
        .filter(|i| !i.port_of.is_empty())
        .map(|i| (i.port_of.clone(), i.name.clone()))
        .collect();
    for (master, port) in ports {
        if let Some(m) = out.iter_mut().find(|i| i.name == master) {
            m.ports.push(port);
        }
    }
    out
}

/// What the VM manager and apps choose from: each bridge, its ports and
/// addresses, what it is for, and whether this server made it.
pub fn bridges(all: &[Interface]) -> Vec<Value> {
    all.iter()
        .filter(|i| i.kind == "bridge")
        .map(|b| {
            let purpose = if b.name == LAN_BRIDGE {
                "lan"
            } else if b
                .ports
                .iter()
                .any(|p| all.iter().any(|i| &i.name == p && i.kind == "vlan"))
            {
                "vlan"
            } else {
                "other"
            };
            json!({
                "name": b.name,
                "ports": b.ports,
                "addresses": b.addresses,
                "purpose": purpose,
                "managed": b.managed,
            })
        })
        .collect()
}

// ---- Checking requests ----

fn valid_cidr(s: &str, v6: bool) -> bool {
    let Some((ip, prefix)) = s.split_once('/') else {
        return false;
    };
    let Ok(ip) = ip.parse::<IpAddr>() else {
        return false;
    };
    let max = if ip.is_ipv6() { 128 } else { 32 };
    ip.is_ipv6() == v6 && prefix.parse::<u8>().is_ok_and(|p| p >= 1 && p <= max)
}

fn valid_ip(s: &str, v6: bool) -> bool {
    s.parse::<IpAddr>().is_ok_and(|ip| ip.is_ipv6() == v6)
}

/// Whether `gateway` is inside `cidr` (IPv4).
pub fn same_network(cidr: &str, gateway: &str) -> bool {
    let (Some((ip, prefix)), Ok(gw)) =
        (cidr.split_once('/'), gateway.parse::<std::net::Ipv4Addr>())
    else {
        return false;
    };
    let (Ok(ip), Ok(prefix)) = (ip.parse::<std::net::Ipv4Addr>(), prefix.parse::<u32>()) else {
        return false;
    };
    let mask = if prefix == 0 {
        0
    } else {
        u32::MAX << (32 - prefix.min(32))
    };
    u32::from(ip) & mask == u32::from(gw) & mask && ip != gw
}

/// The IP settings of a request: `{ipv4: {method, address, gateway, dns},
/// ipv6: {method, address, gateway}, mtu}`, checked, as nmcli arguments.
pub fn ip_args(params: &Value) -> Result<Vec<String>, Refusal> {
    let mut args: Vec<String> = Vec::new();
    let mut set = |k: &str, v: String| {
        args.push(k.to_owned());
        args.push(v);
    };
    let v4 = &params["ipv4"];
    let dns: Vec<String> = v4["dns"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|d| d.as_str())
                .map(|d| d.trim().to_owned())
                .filter(|d| !d.is_empty())
                .collect()
        })
        .unwrap_or_default();
    if dns.len() > 3 || dns.iter().any(|d| !d.parse::<IpAddr>().is_ok()) {
        return Err(bad("up to three DNS servers, as addresses"));
    }
    match v4["method"].as_str().unwrap_or("auto") {
        "auto" => {
            set("ipv4.method", "auto".into());
            set("ipv4.addresses", String::new());
            set("ipv4.gateway", String::new());
        }
        "manual" => {
            let address = v4["address"].as_str().unwrap_or("").trim();
            let gateway = v4["gateway"].as_str().unwrap_or("").trim();
            validate_cidr(address, false)?;
            if !gateway.is_empty() && !same_network(address, gateway) {
                return Err(bad(
                    "the gateway must be another address in the same network",
                ));
            }
            set("ipv4.method", "manual".into());
            set("ipv4.addresses", address.to_owned());
            set("ipv4.gateway", gateway.to_owned());
        }
        _ => return Err(bad("IPv4 is automatic or fixed")),
    }
    set(
        "ipv4.ignore-auto-dns",
        if dns.is_empty() { "no" } else { "yes" }.into(),
    );
    set("ipv4.dns", dns.join(","));
    let v6 = &params["ipv6"];
    match v6["method"].as_str().unwrap_or("auto") {
        "auto" => {
            set("ipv6.method", "auto".into());
            set("ipv6.addresses", String::new());
            set("ipv6.gateway", String::new());
        }
        "off" => {
            set("ipv6.method", "disabled".into());
            set("ipv6.addresses", String::new());
            set("ipv6.gateway", String::new());
        }
        "manual" => {
            let address = v6["address"].as_str().unwrap_or("").trim();
            let gateway = v6["gateway"].as_str().unwrap_or("").trim();
            validate_cidr(address, true)?;
            if !gateway.is_empty() && !valid_ip(gateway, true) {
                return Err(bad("Enter a valid IPv6 gateway address."));
            }
            set("ipv6.method", "manual".into());
            set("ipv6.addresses", address.to_owned());
            set("ipv6.gateway", gateway.to_owned());
        }
        _ => return Err(bad("IPv6 is automatic, fixed or off")),
    }
    Ok(args)
}

fn mtu(params: &Value) -> Result<Option<u32>, Refusal> {
    match params["mtu"].as_u64() {
        None => Ok(None),
        Some(0) => Ok(Some(0)),
        Some(m) if (1280..=9000).contains(&m) => Ok(Some(m as u32)),
        Some(_) => Err(bad(
            "the MTU is between 1280 and 9000 (1500 is usual; 9000 for jumbo frames)",
        )),
    }
}

/// The profile's IP settings, to move onto a bond or bridge as they are.
pub fn carry_ip(p: &Profile) -> Vec<String> {
    let v4 = if p.ipv4_method == "manual" {
        "manual"
    } else {
        "auto"
    };
    let v6 = match p.ipv6_method.as_str() {
        "manual" => "manual",
        "disabled" | "ignore" => "disabled",
        _ => "auto",
    };
    [
        ("ipv4.method", v4.to_owned()),
        (
            "ipv4.addresses",
            if v4 == "manual" {
                p.ipv4_addresses.join(",")
            } else {
                String::new()
            },
        ),
        (
            "ipv4.gateway",
            if v4 == "manual" {
                p.ipv4_gateway.clone()
            } else {
                String::new()
            },
        ),
        ("ipv4.dns", p.ipv4_dns.join(",")),
        ("ipv6.method", v6.to_owned()),
        (
            "ipv6.addresses",
            if v6 == "manual" {
                p.ipv6_addresses.join(",")
            } else {
                String::new()
            },
        ),
        (
            "ipv6.gateway",
            if v6 == "manual" {
                p.ipv6_gateway.clone()
            } else {
                String::new()
            },
        ),
    ]
    .into_iter()
    .flat_map(|(k, v)| [k.to_owned(), v])
    .collect()
}

/// A VLAN interface's name: `PARENT.ID` when it fits in 15 bytes.
pub fn vlan_name(parent: &str, id: u32) -> String {
    let name = format!("{parent}.{id}");
    if name.len() <= 15 {
        name
    } else {
        format!("vlan{id}")
    }
}

fn find<'a>(all: &'a [Interface], name: &str) -> Result<&'a Interface, Refusal> {
    all.iter()
        .find(|i| i.name == name)
        .ok_or_else(|| Refusal("not-found", format!("no interface {name}")))
}

// ---- Pending changes ----

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Pending {
    pub checkpoint: String,
    id: String,
    before: Saved,
    lan: Vec<(String, String)>,
    profiles: BTreeMap<String, Vec<u8>>,
    pub what: String,
    pub expires: i64,
    /// What to record once the change is kept.
    pub keep: Saved,
}

static LOCK: Mutex<()> = Mutex::const_new(());

/// Executed before NetworkManager is allowed to activate persisted profiles.
pub fn recover_boot() -> Result<(), Refusal> {
    if let Some(p) = pending()? {
        journal::restore_files(&p)?;
        journal::clear()?;
    }
    Ok(())
}

pub(crate) fn trial_active() -> Result<bool, Refusal> {
    Ok(pending()?.is_some())
}

pub(crate) fn confirmed_lan() -> Result<bool, Refusal> {
    Ok(!trial_active()? && saved()?.originals.contains_key(LAN_BRIDGE))
}

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

const NM: &str = "org.freedesktop.NetworkManager";
const NM_PATH: &str = "/org/freedesktop/NetworkManager";

async fn checkpoint_create(plan: &Value) -> Result<String, Refusal> {
    let failed = |e: zbus::Error| Refusal("network-failed", format!("NetworkManager: {e}"));
    let bus = zbus::Connection::system().await.map_err(failed)?;
    // An address change affects a single existing link. Topology changes
    // can create devices, so they require the all-device checkpoint for
    // which NetworkManager permits DISCONNECT_NEW_DEVICES.
    let mut devices: Vec<zbus::OwnedObjectPath> = Vec::new();
    if plan["change"] == "address" {
        let interface = param_str(plan, "interface")?;
        let reply = bus
            .call_method(
                Some(NM),
                NM_PATH,
                Some(NM),
                "GetDeviceByIpIface",
                &(interface,),
            )
            .await
            .map_err(failed)?;
        devices.push(reply.body().deserialize().map_err(failed)?);
    }
    let flags = if devices.is_empty() {
        2u32 | 4u32
    } else {
        2u32
    };
    let reply = bus
        .call_method(
            Some(NM),
            NM_PATH,
            Some(NM),
            "CheckpointCreate",
            // Room for the change itself; the countdown proper starts
            // once it is in (`checkpoint_adjust`).
            &(devices, REVERT_SECONDS + APPLY_SECONDS, flags),
        )
        .await
        .map_err(failed)?;
    let path: zbus::OwnedObjectPath = reply.body().deserialize().map_err(failed)?;
    Ok(path.as_str().to_owned())
}

async fn checkpoint_call(method: &str, path: &str) -> Result<(), Refusal> {
    let failed = |e: zbus::Error| Refusal("network-failed", format!("NetworkManager: {e}"));
    let bus = zbus::Connection::system().await.map_err(failed)?;
    let path = zbus::ObjectPath::try_from(path).map_err(|e| Refusal("internal", e.to_string()))?;
    let reply = bus
        .call_method(Some(NM), NM_PATH, Some(NM), method, &(path,))
        .await
        .map_err(failed)?;
    if method == "CheckpointRollback" {
        let results: BTreeMap<String, u32> = reply.body().deserialize().map_err(failed)?;
        if results.values().any(|r| *r != 0) {
            return Err(Refusal(
                "network-failed",
                format!("Incomplete rollback: {results:?}"),
            ));
        }
    }
    Ok(())
}

fn waiting(id: &str) -> Result<Pending, Refusal> {
    pending()?
        .filter(|p| p.id == id && p.expires > now())
        .ok_or_else(|| Refusal("not-found", "No matching change is waiting".into()))
}

async fn rollback(p: &Pending) -> Result<(), Refusal> {
    let result = checkpoint_call("CheckpointRollback", &p.checkpoint).await;
    journal::restore_files(p)?;
    topology::bridge_rule(p.before.originals.contains_key(LAN_BRIDGE))?;
    nmcli(&s(&["connection", "reload"]))?;
    // NetworkManager may have fired its own timer already. If it cannot
    // verify rollback, restart it against the durable confirmed profiles.
    if result.is_err() {
        run(
            "network-failed",
            "systemctl",
            &["restart", "NetworkManager.service"],
        )?;
        run("network-failed", "nm-online", &["-q", "-t", "30"])?;
    }
    // CheckpointRollback acknowledges reactivation before the address and
    // default route necessarily exist. Keep the trial barrier until readback.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while !p.lan.is_empty() && crate::vpn::lan_links() != p.lan {
        if std::time::Instant::now() >= deadline {
            return Err(bad("The confirmed LAN is not ready after rollback"));
        }
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
    }
    if pending()?.is_some() {
        journal::clear()?;
    }
    crate::vpn::refresh()
}

pub async fn recover_expired() -> Result<(), Refusal> {
    let _guard = LOCK.lock().await;
    if let Some(p) = pending()?
        && p.expires <= now()
    {
        rollback(&p).await?;
    }
    Ok(())
}

pub async fn decide(id: &str, keep: bool) -> Result<Value, Refusal> {
    let _guard = LOCK.lock().await;
    let p = waiting(id)?;
    if !keep {
        rollback(&p).await?;
        return Ok(json!({"undone":p.what}));
    }
    let mut confirmed = p.before.clone();
    for (name, originals) in &p.keep.originals {
        if originals.is_empty() {
            confirmed.originals.remove(name);
        } else {
            confirmed.originals.insert(name.clone(), originals.clone());
        }
    }
    topology::bridge_rule(confirmed.originals.contains_key(LAN_BRIDGE))?;
    journal::sync_profiles()?;
    journal::save(&confirmed)?;
    waiting(id)?;
    checkpoint_call("CheckpointDestroy", &p.checkpoint).await?;
    journal::clear()?;
    crate::vpn::network_changed()?;
    Ok(json!({"kept":p.what}))
}

fn nmcli(args: &[String]) -> Result<String, Refusal> {
    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
    run("network-failed", "nmcli", &refs)
}

fn s(v: &[&str]) -> Vec<String> {
    v.iter().map(|x| (*x).to_owned()).collect()
}

/// The plan of a change, checked against the interfaces now.
pub fn plan_change(params: &Value) -> Result<Value, Refusal> {
    if let Some(p) = pending()? {
        return Err(Refusal(
            "network-pending",
            format!("confirm or undo the last change first ({})", p.what),
        ));
    }
    let all = interfaces();
    crate::apps::custom::check_network_change(params)?;
    let change = param_str(params, "change")?;
    let mut plan = json!({ "change": change, "revertSeconds": REVERT_SECONDS });
    match change {
        "address" => {
            let name = param_str(params, "interface")?;
            let i = find(&all, name)?;
            if !i.port_of.is_empty() {
                return Err(bad(format!(
                    "{name} is part of {}; change the address there",
                    i.port_of
                )));
            }
            if i.profile.is_none() {
                return Err(bad(format!("{name} has no connection to change")));
            }
            ip_args(params)?;
            if i.primary
                && params["ipv4"]["method"].as_str() == Some("manual")
                && params["ipv4"]["gateway"]
                    .as_str()
                    .unwrap_or("")
                    .trim()
                    .is_empty()
            {
                return Err(bad(
                    "a gateway is required on the primary interface so the server keeps its default route",
                ));
            }
            let mtu = mtu(params)?;
            if mtu.is_some() && !["ethernet", "bond"].contains(&i.kind.as_str()) {
                return Err(bad("the MTU can be set on wired connections and bonds"));
            }
            plan["interface"] = json!(name);
            plan["ipv4"] = params["ipv4"].clone();
            plan["ipv6"] = params["ipv6"].clone();
            plan["mtu"] = json!(mtu);
            plan["cutsOff"] = json!(i.primary);
        }
        "bond" => {
            let name = param_str(params, "name")?;
            let mode = param_str(params, "mode")?;
            if !(name.starts_with("bond")
                && name.len() <= 15
                && name[4..].bytes().all(|b| b.is_ascii_digit())
                && name.len() > 4)
            {
                return Err(bad("a bond is named bond0, bond1, …"));
            }
            if all.iter().any(|i| i.name == name) {
                return Err(Refusal("name-taken", format!("{name} exists")));
            }
            if !BOND_MODES.contains(&mode) {
                return Err(bad("the mode is active-backup, 802.3ad or balance-alb"));
            }
            let members: Vec<String> = params["members"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|m| m.as_str().map(String::from))
                        .collect()
                })
                .unwrap_or_default();
            if members.len() < 2 {
                return Err(bad("a bond needs two wired interfaces"));
            }
            for m in &members {
                let i = find(&all, m)?;
                if i.kind != "ethernet" || !i.port_of.is_empty() {
                    return Err(bad(format!("{m} is not a free wired interface")));
                }
            }
            let carries = members
                .iter()
                .find(|m| all.iter().any(|i| &i.name == *m && i.primary))
                .cloned();
            plan["name"] = json!(name);
            plan["mode"] = json!(mode);
            plan["members"] = json!(members);
            plan["takesAddressFrom"] = json!(carries);
            plan["cutsOff"] = json!(carries.is_some());
        }
        "vlan" => {
            let parent = param_str(params, "parent")?;
            let id = params["id"]
                .as_u64()
                .filter(|i| (1..=4094).contains(i))
                .ok_or_else(|| bad("the VLAN id is 1 to 4094"))? as u32;
            let p = find(&all, parent)?;
            if !["ethernet", "bond", "bridge"].contains(&p.kind.as_str()) || !p.port_of.is_empty() {
                return Err(bad(format!("a VLAN can't go on {parent}")));
            }
            let name = vlan_name(parent, id);
            if all.iter().any(|i| i.name == name) {
                return Err(Refusal("name-taken", format!("{name} exists")));
            }
            ip_args(params)?;
            plan["name"] = json!(name);
            plan["parent"] = json!(parent);
            plan["id"] = json!(id);
            plan["ipv4"] = params["ipv4"].clone();
            plan["ipv6"] = params["ipv6"].clone();
            plan["cutsOff"] = json!(false);
        }
        "lan-bridge" => {
            if all.iter().any(|i| i.name == LAN_BRIDGE) {
                return Err(Refusal(
                    "already-set-up",
                    "the network connection is already shared".into(),
                ));
            }
            let primary = all
                .iter()
                .find(|i| i.primary)
                .ok_or_else(|| bad("no connection carries the default route"))?;
            if !["ethernet", "bond"].contains(&primary.kind.as_str()) {
                return Err(bad(format!(
                    "{} is not wired; Wi-Fi can't be shared with a bridge",
                    primary.name
                )));
            }
            plan["name"] = json!(LAN_BRIDGE);
            plan["port"] = json!(primary.name);
            plan["mac"] = json!(primary.mac);
            plan["cutsOff"] = json!(true);
        }
        "remove" => {
            let name = param_str(params, "interface")?;
            let i = find(&all, name)?;
            if !i.managed {
                return Err(bad(format!("{name} wasn't made here")));
            }
            topology::removable(i)?;
            plan["interface"] = json!(name);
            plan["kind"] = json!(i.kind);
            plan["ports"] = json!(i.ports);
            plan["cutsOff"] = json!(i.primary);
        }
        _ => return Err(bad("unknown change")),
    }
    Ok(plan)
}

/// The profile active on a device, or any profile bound to it.
fn device_profile(all: &[Interface], dev: &str) -> Result<Profile, Refusal> {
    find(all, dev)?
        .profile
        .clone()
        .ok_or_else(|| Refusal("network-failed", format!("{dev} has no connection")))
}

fn apply(plan: &Value) -> Result<Saved, Refusal> {
    let all = interfaces();
    let mut keep = Saved::default();
    let change = param_str(plan, "change")?;
    match change {
        "address" => {
            let name = param_str(plan, "interface")?;
            let p = device_profile(&all, name)?;
            let mut args = s(&["connection", "modify", &p.uuid]);
            args.extend(ip_args(plan)?);
            if let Some(m) = mtu(plan)? {
                args.extend(s(&["802-3-ethernet.mtu", &m.to_string()]));
            }
            nmcli(&args)?;
            nmcli(&s(&["--wait", "60", "connection", "up", &p.uuid]))?;
        }
        "bond" => {
            let name = param_str(plan, "name")?;
            let mode = param_str(plan, "mode")?;
            let members: Vec<String> =
                serde_json::from_value(plan["members"].clone()).unwrap_or_default();
            let from = plan["takesAddressFrom"].as_str().unwrap_or(&members[0]);
            let carried = device_profile(&all, from)?;
            let mut args = s(&[
                "connection",
                "add",
                "type",
                "bond",
                "con-name",
                &format!("{PREFIX} {name}"),
                "ifname",
                name,
                "bond.options",
                &format!("mode={mode},miimon=100"),
                "connection.autoconnect",
                "yes",
            ]);
            args.extend(carry_ip(&carried));
            nmcli(&args)?;
            let mut originals = BTreeMap::new();
            for m in &members {
                if let Ok(old) = device_profile(&all, m) {
                    nmcli(&s(&[
                        "connection",
                        "modify",
                        &old.uuid,
                        "connection.autoconnect",
                        "no",
                    ]))?;
                    originals.insert(m.clone(), old.uuid);
                }
                nmcli(&s(&[
                    "connection",
                    "add",
                    "type",
                    "ethernet",
                    "con-name",
                    &format!("{PREFIX} {name} port {m}"),
                    "ifname",
                    m,
                    "master",
                    name,
                    "slave-type",
                    "bond",
                    "connection.autoconnect",
                    "yes",
                ]))?;
            }
            nmcli(&s(&[
                "--wait",
                "60",
                "connection",
                "up",
                &format!("{PREFIX} {name}"),
            ]))?;
            for m in &members {
                let _ = nmcli(&s(&[
                    "--wait",
                    "30",
                    "connection",
                    "up",
                    &format!("{PREFIX} {name} port {m}"),
                ]));
            }
            // Which cable carried the address, to give it back there.
            originals.insert(CARRIER.to_owned(), from.to_owned());
            keep.originals.insert(name.to_owned(), originals);
        }
        "vlan" => {
            let name = param_str(plan, "name")?;
            let parent = param_str(plan, "parent")?;
            let id = plan["id"].as_u64().unwrap_or(0).to_string();
            let mut args = s(&[
                "connection",
                "add",
                "type",
                "vlan",
                "con-name",
                &format!("{PREFIX} {name}"),
                "ifname",
                name,
                "dev",
                parent,
                "id",
                &id,
                "connection.autoconnect",
                "yes",
            ]);
            args.extend(ip_args(plan)?);
            nmcli(&args)?;
            nmcli(&s(&[
                "--wait",
                "60",
                "connection",
                "up",
                &format!("{PREFIX} {name}"),
            ]))?;
        }
        "lan-bridge" => {
            let port = param_str(plan, "port")?;
            let mac = plan["mac"].as_str().unwrap_or("");
            let carried = device_profile(&all, port)?;
            // The bridge takes the port's MAC address, so the router hands
            // the server the same address as before.
            let mut args = s(&[
                "connection",
                "add",
                "type",
                "bridge",
                "con-name",
                &format!("{PREFIX} LAN bridge"),
                "ifname",
                LAN_BRIDGE,
                "bridge.stp",
                "no",
                "connection.autoconnect",
                "yes",
            ]);
            if !mac.is_empty() {
                args.extend(s(&["bridge.mac-address", mac]));
            }
            args.extend(carry_ip(&carried));
            nmcli(&args)?;
            nmcli(&s(&[
                "connection",
                "modify",
                &carried.uuid,
                "connection.autoconnect",
                "no",
            ]))?;
            let kind = if carried.kind.contains("bond") {
                "bond"
            } else {
                "ethernet"
            };
            if kind == "bond" {
                nmcli(&s(&[
                    "connection",
                    "modify",
                    &carried.uuid,
                    "master",
                    LAN_BRIDGE,
                    "slave-type",
                    "bridge",
                    "connection.autoconnect",
                    "yes",
                ]))?;
            } else {
                nmcli(&s(&[
                    "connection",
                    "add",
                    "type",
                    "ethernet",
                    "con-name",
                    &format!("{PREFIX} LAN bridge port {port}"),
                    "ifname",
                    port,
                    "master",
                    LAN_BRIDGE,
                    "slave-type",
                    "bridge",
                    "connection.autoconnect",
                    "yes",
                ]))?;
            }
            nmcli(&s(&[
                "--wait",
                "60",
                "connection",
                "up",
                &format!("{PREFIX} LAN bridge"),
            ]))?;
            if kind == "ethernet" {
                let _ = nmcli(&s(&[
                    "--wait",
                    "30",
                    "connection",
                    "up",
                    &format!("{PREFIX} LAN bridge port {port}"),
                ]));
            } else {
                let _ = nmcli(&s(&["--wait", "30", "connection", "up", &carried.uuid]));
            }

            keep.originals.insert(
                LAN_BRIDGE.to_owned(),
                BTreeMap::from([(port.to_owned(), carried.uuid)]),
            );
        }
        "remove" => {
            let name = param_str(plan, "interface")?;
            let i = find(&all, name)?.clone();
            topology::removable(&i)?;
            let mut originals = saved()?.originals.get(name).cloned().unwrap_or_default();
            let carrier = originals
                .remove(CARRIER)
                .or_else(|| i.ports.first().cloned())
                .unwrap_or_default();
            // Only a bond reuses its own profile as a bridge port. The
            // ethernet port profiles are temporary and will be deleted.
            // nmcli treats an empty "master" shorthand as a missing argument.
            if name == LAN_BRIDGE {
                for uuid in originals.values() {
                    let profile = load_profile(uuid)
                        .ok_or_else(|| bad("the original connection no longer exists"))?;
                    if profile.kind == "bond" {
                        nmcli(&s(&[
                            "connection",
                            "modify",
                            uuid,
                            "connection.controller",
                            "",
                            "connection.port-type",
                            "",
                        ]))?;
                    }
                }
            }
            // The owner's own connections come back first, carrying the
            // address the bond or bridge had.
            let carried = i.profile.clone();
            for (dev, uuid) in &originals {
                let mut args = s(&[
                    "connection",
                    "modify",
                    uuid,
                    "connection.autoconnect",
                    "yes",
                ]);
                if let (Some(c), true) = (&carried, *dev == carrier) {
                    args.extend(carry_ip(c));
                }
                nmcli(&args)?;
            }
            let ours: Vec<Profile> = connections()
                .into_iter()
                .filter(|p| {
                    p.id == format!("{PREFIX} {name}")
                        || p.id.starts_with(&format!("{PREFIX} {name} port"))
                        || (name == LAN_BRIDGE && p.id.starts_with(&format!("{PREFIX} LAN bridge")))
                })
                .collect();
            for p in &ours {
                nmcli(&s(&["connection", "delete", &p.uuid]))?;
            }
            // Restore the dashboard before asking other cables for DHCP.
            // A spare port might never receive a lease.
            if let Some(uuid) = originals.get(&carrier) {
                nmcli(&s(&["--wait", "60", "connection", "up", uuid]))?;
            }
            for (dev, uuid) in &originals {
                if *dev != carrier {
                    let _ = nmcli(&s(&["--wait", "0", "connection", "up", uuid]));
                }
            }
            keep.originals.insert(name.to_owned(), BTreeMap::new());
        }
        _ => return Err(bad("unknown change")),
    }
    Ok(keep)
}

fn connections() -> Vec<Profile> {
    try_run("nmcli", &["-t", "-f", "UUID", "connection", "show"])
        .unwrap_or_default()
        .lines()
        .filter_map(|u| load_profile(u.trim()))
        .collect()
}

pub async fn maintain_bridge() -> Result<(), Refusal> {
    let _guard = LOCK.lock().await;
    if pending()?.is_none() {
        let managed = saved()?.originals.contains_key(LAN_BRIDGE);
        topology::bridge_rule(
            managed && std::path::Path::new("/sys/class/net/enzimos-lan/bridge").exists(),
        )?;
    }
    Ok(())
}

/// `network-change`: `{change: address | bond | vlan | lan-bridge | remove, …}`.
/// Runs inside a checkpoint the dashboard must confirm within
/// [`REVERT_SECONDS`].
pub struct Change;

impl Provider for Change {
    fn name(&self) -> &'static str {
        "network-change"
    }

    fn plan(&self, params: &Value) -> Result<Value, Refusal> {
        plan_change(params)
    }

    fn run(&self, plan: Value, progress: ProgressFn) -> RunFuture {
        Box::pin(async move {
            let _guard = LOCK.lock().await;
            if pending()?.is_some() {
                return Err(Refusal(
                    "network-pending",
                    "another network change is waiting".into(),
                ));
            }
            let mut p = Pending {
                id: std::fs::read_to_string("/proc/sys/kernel/random/uuid")
                    .map_err(|e| bad(e.to_string()))?
                    .trim()
                    .to_owned(),
                profiles: journal::capture()?,
                before: saved()?,
                lan: crate::vpn::lan_links(),
                checkpoint: String::new(),
                what: describe(&plan),
                expires: 0,
                keep: Saved::default(),
            };
            progress("network-checkpoint");
            p.checkpoint = checkpoint_create(&plan).await?;
            {
                let _shared = crate::apps::custom::network_guard()?;
                crate::apps::custom::check_network_change(&plan)?;
                journal::write(&p)?;
            }
            crate::vpn::network_changed()?;
            discovery::refresh(false)?;
            progress("network-apply");
            let result=async {
                p.keep=tokio::task::spawn_blocking(move ||apply(&plan)).await.map_err(|e|Refusal("internal",e.to_string()))??;
                let expires=now()+i64::from(REVERT_SECONDS);
                checkpoint_adjust(&p.checkpoint).await?;
                p.expires=expires;
                journal::write(&p)?;
                Ok(json!({"pending":p.what,"id":p.id,"revertAt":expires,"revertSeconds":REVERT_SECONDS}))
            }.await;
            if result.is_err() {
                rollback(&p).await?;
            }
            result
        })
    }
}

async fn checkpoint_adjust(path: &str) -> Result<(), Refusal> {
    let failed = |e: zbus::Error| Refusal("network-failed", format!("NetworkManager: {e}"));
    let bus = zbus::Connection::system().await.map_err(failed)?;
    let path = zbus::ObjectPath::try_from(path).map_err(|e| Refusal("internal", e.to_string()))?;
    bus.call_method(
        Some(NM),
        NM_PATH,
        Some(NM),
        "CheckpointAdjustRollbackTimeout",
        &(path, REVERT_SECONDS),
    )
    .await
    .map_err(failed)?;
    Ok(())
}

/// A short account of a change, for the dashboard and the logs.
pub fn describe(plan: &Value) -> String {
    let t = |k: &str| plan[k].as_str().unwrap_or("").to_owned();
    match plan["change"].as_str().unwrap_or("") {
        "address" => format!("address settings of {}", t("interface")),
        "bond" => format!("bond {}", t("name")),
        "vlan" => format!("VLAN {}", t("name")),
        "lan-bridge" => "sharing the network connection".into(),
        "remove" => format!("removing {}", t("interface")),
        other => other.to_owned(),
    }
}

/// `network`: interfaces, the host name, and a change waiting to be kept.
pub struct NetworkQuery;

impl Query for NetworkQuery {
    fn name(&self) -> &'static str {
        "network"
    }

    fn run(&self, _params: &Value) -> Result<Value, Refusal> {
        let all = interfaces();
        Ok(json!({
            "hostname": std::fs::read_to_string("/proc/sys/kernel/hostname").map(|h| h.trim().to_owned()).unwrap_or_default(),
            "interfaces": all,
            "bridges": bridges(&all),
            "pending": pending()?.filter(|p| p.expires>now()).map(|p| json!({ "id":p.id,"what": p.what, "revertAt": p.expires, "remaining":(p.expires-now()).max(0) })),
        }))
    }
}

/// `network-bridges`: the bridges VMs and apps can attach to.
pub struct BridgesQuery;

impl Query for BridgesQuery {
    fn name(&self) -> &'static str {
        "network-bridges"
    }

    fn run(&self, _params: &Value) -> Result<Value, Refusal> {
        Ok(Value::Array(bridges(&interfaces())))
    }
}

/// A host name: one lower-case label of letters, digits and hyphens, as
/// the installer accepts.
pub fn valid_hostname(name: &str) -> bool {
    (1..=63).contains(&name.len())
        && !name.starts_with('-')
        && !name.ends_with('-')
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && !name.bytes().all(|b| b.is_ascii_digit())
        && name != "localhost"
}

/// Renames the server. Avahi starts again to announce the new name, and
/// Samba reloads (its NetBIOS name follows the host name).
pub fn set_hostname(name: &str) -> Result<(), Refusal> {
    if !valid_hostname(name) {
        return Err(bad(
            "use lower-case letters, digits and hyphens, such as tower",
        ));
    }
    run("network-failed", "hostnamectl", &["set-hostname", name])?;
    // The running name follows the static one unless something else set it
    // (a DHCP host name); the owner's choice wins.
    let running = std::fs::read_to_string("/proc/sys/kernel/hostname").unwrap_or_default();
    if running.trim() != name {
        tracing::warn!(
            running = running.trim(),
            "the running host name didn't follow; setting it"
        );
        run(
            "network-failed",
            "hostnamectl",
            &["set-hostname", "--transient", name],
        )?;
    }
    if std::fs::read_to_string("/proc/sys/kernel/hostname")
        .map_err(|e| bad(e.to_string()))?
        .trim()
        != name
    {
        return Err(bad("host name did not change"));
    }
    for unit in ["avahi-daemon.service", "smb.service", "wsdd.service"] {
        if try_run("systemctl", &["is-active", "--quiet", unit]).is_some() {
            run("network-failed", "systemctl", &["restart", unit])?;
            run(
                "network-failed",
                "systemctl",
                &["is-active", "--quiet", unit],
            )?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const DEVICES: &str = "GENERAL.DEVICE:enp1s0\nGENERAL.TYPE:ethernet\nGENERAL.HWADDR:52\\:54\\:00\\:12\\:34\\:56\nGENERAL.MTU:1500\nGENERAL.STATE:100 (connected)\nGENERAL.CONNECTION:Wired connection 1\nGENERAL.CON-UUID:aaaa\nIP4.ADDRESS[1]:10.0.2.15/24\nIP4.GATEWAY:10.0.2.2\nIP4.DNS[1]:10.0.2.3\nIP6.ADDRESS[1]:fec0\\:\\:5054\\:ff\\:fe12\\:3456/64\nIP6.ADDRESS[2]:fe80\\:\\:1/64\nIP6.GATEWAY:fe80\\:\\:2\nGENERAL.DEVICE:lo\nGENERAL.TYPE:loopback\nGENERAL.HWADDR:00\\:00\\:00\\:00\\:00\\:00\nIP4.GATEWAY:--\n";

    #[test]
    fn host_names() {
        assert!(valid_hostname("attic") && valid_hostname("nas-2"));
        for bad in ["", "Attic", "-x", "x-", "123", "localhost", "a.b", "a_b"] {
            assert!(!valid_hostname(bad), "{bad}");
        }
    }

    #[test]
    fn nmcli_records_split_and_unescape() {
        let r = parse_records(DEVICES, "GENERAL.DEVICE");
        assert_eq!(r.len(), 2);
        assert_eq!(one(&r[0], "GENERAL.HWADDR"), "52:54:00:12:34:56");
        assert_eq!(
            list(&r[0], "IP6.ADDRESS"),
            ["fec0::5054:ff:fe12:3456/64", "fe80::1/64"]
        );
        assert_eq!(one(&r[1], "IP4.GATEWAY"), "");
        assert!(
            hidden("lo", "loopback") && hidden("docker0", "bridge") && hidden("veth1", "ethernet")
        );
        assert!(!hidden(LAN_BRIDGE, "bridge") && !hidden("bond0", "bond"));
    }

    #[test]
    fn ip_settings_are_checked() {
        let fixed = |a: &str, g: &str| json!({"ipv4": {"method": "manual", "address": a, "gateway": g, "dns": ["1.1.1.1"]}, "ipv6": {"method": "off"}});
        let args = ip_args(&fixed("192.168.1.20/24", "192.168.1.1")).unwrap();
        let pairs: BTreeMap<&str, &str> = args
            .chunks(2)
            .map(|c| (c[0].as_str(), c[1].as_str()))
            .collect();
        assert_eq!(pairs["ipv4.method"], "manual");
        assert_eq!(pairs["ipv4.addresses"], "192.168.1.20/24");
        assert_eq!(pairs["ipv4.ignore-auto-dns"], "yes");
        assert_eq!(pairs["ipv6.method"], "disabled");
        assert!(ip_args(&fixed("192.168.1.20", "192.168.1.1")).is_err());
        assert!(ip_args(&fixed("192.168.1.20/24", "192.168.2.1")).is_err());
        assert!(ip_args(&fixed("192.168.1.20/24", "192.168.1.20")).is_err());
        assert!(ip_args(&json!({"ipv4": {"method": "auto", "dns": ["nope"]}})).is_err());
        assert!(ip_args(&json!({"ipv6": {"method": "manual", "address": "fd00::20/64"}})).is_ok());
        assert!(ip_args(&json!({"ipv6": {"method": "manual", "address": "10.0.0.1/24"}})).is_err());
        assert!(mtu(&json!({"mtu": 9000})).is_ok() && mtu(&json!({"mtu": 100})).is_err());
    }

    #[test]
    fn carried_settings_and_names() {
        let p = Profile {
            ipv4_method: "manual".into(),
            ipv4_addresses: vec!["192.168.1.20/24".into()],
            ipv4_gateway: "192.168.1.1".into(),
            ipv6_method: "ignore".into(),
            ..Profile::default()
        };
        let args = carry_ip(&p);
        assert!(
            args.windows(2)
                .any(|w| w == ["ipv4.addresses", "192.168.1.20/24"])
        );
        assert!(args.windows(2).any(|w| w == ["ipv6.method", "disabled"]));
        assert_eq!(vlan_name("enp1s0", 20), "enp1s0.20");
        assert_eq!(vlan_name("enp100s0f1np1", 4000), "vlan4000");
        assert!(
            same_network("10.0.2.15/24", "10.0.2.2") && !same_network("10.0.2.15/24", "10.0.3.2")
        );
    }

    #[test]
    fn bridges_say_what_they_are_for() {
        let i = |name: &str, kind: &str, ports: &[&str], managed: bool| Interface {
            name: name.into(),
            kind: kind.into(),
            ports: ports.iter().map(|p| (*p).to_owned()).collect(),
            managed,
            ..Interface::default()
        };
        let all = [
            i(LAN_BRIDGE, "bridge", &["enp1s0"], true),
            i("br20", "bridge", &["enp1s0.20"], false),
            i("enp1s0.20", "vlan", &[], true),
            i("brx", "bridge", &[], false),
        ];
        let b = bridges(&all);
        assert_eq!(
            b.iter()
                .map(|b| b["purpose"].as_str().unwrap())
                .collect::<Vec<_>>(),
            ["lan", "vlan", "other"]
        );
        assert_eq!(b[0]["managed"], true);
    }
}

fn validate_cidr(address: &str, v6: bool) -> Result<(), Refusal> {
    if valid_cidr(address, v6) {
        return Ok(());
    }
    let Some((ip, _prefix)) = address.split_once('/') else {
        return Err(bad(if v6 {
            "Include the IPv6 prefix length, such as fd00::20/64."
        } else {
            "Include the prefix length, such as 192.168.1.20/24."
        }));
    };
    if !valid_ip(ip, v6) {
        return Err(bad(if v6 {
            "Enter a valid IPv6 address, such as fd00::20/64."
        } else {
            "Enter a valid IPv4 address, such as 192.168.1.20/24."
        }));
    }
    Err(bad(if v6 {
        "Enter a valid IPv6 prefix length between 1 and 128."
    } else {
        "Enter a valid IPv4 prefix length between 1 and 32."
    }))
}

#[cfg(test)]
mod cidr_error_tests {
    use super::validate_cidr;

    #[test]
    fn distinguishes_missing_prefix_from_invalid_ip_and_prefix() {
        assert!(validate_cidr("192.168.1.20/24", false).is_ok());

        let invalid_octets = validate_cidr("999.999.1.1/24", false).unwrap_err().1;
        assert!(invalid_octets.contains("valid IPv4 address"), "{invalid_octets}");
        assert!(!invalid_octets.contains("prefix"), "{invalid_octets}");

        let missing_prefix = validate_cidr("192.168.1.20", false).unwrap_err().1;
        assert!(missing_prefix.contains("prefix"), "{missing_prefix}");

        let bad_prefix = validate_cidr("192.168.1.20/33", false).unwrap_err().1;
        assert!(bad_prefix.contains("1 and 32"), "{bad_prefix}");
    }
}
