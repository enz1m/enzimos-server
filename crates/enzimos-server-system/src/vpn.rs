//! The server's WireGuard VPN: `enzimos-vpn`, run by `wg-quick`, so phones
//! and laptops away from home reach the server, and with the owner's choice
//! the home network behind it.
//!
//! The server's private key and the peers live in a root-only file. A peer's
//! private key is made here only to hand it out once (as a configuration and
//! QR code); it is never kept. Peers for paired computers are tied to the
//! device and go when the device is removed.
//!
//! Reaching the home network needs forwarding and masquerading, which the
//! service sets up with its own nftables table and, when Docker runs, accept
//! rules in Docker's `DOCKER-USER` chain (Docker drops forwarded traffic it
//! doesn't know). Without it, peers reach the server only.

use std::io::Write;
use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::operation::Refusal;
use crate::provider::{ProgressFn, Provider, RunFuture};
use crate::query::Query;
use crate::storage::{param_str, run, try_run};

pub const INTERFACE: &str = "enzimos-vpn";
const UNIT: &str = "wg-quick@enzimos-vpn.service";
const CONFIG: &str = "/etc/wireguard/enzimos-vpn.conf";
static WRITER: std::sync::Mutex<()> = std::sync::Mutex::new(());
fn writer() -> Result<std::sync::MutexGuard<'static, ()>, Refusal> {
    WRITER.lock().map_err(|_| bad("VPN writer unavailable"))
}
const TABLE: &str = "enzimos_vpn";

fn bad(what: impl Into<String>) -> Refusal {
    Refusal("request-invalid", what.into())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Peer {
    pub id: String,
    pub name: String,
    pub public_key: String,
    /// Its address inside the VPN, such as `10.77.0.2`.
    pub address: String,
    pub created: i64,
    /// The paired device it belongs to, if any.
    #[serde(default)]
    pub device: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    pub generation: u64,
    pub revoked: std::collections::BTreeSet<String>,
    pub enabled: bool,
    pub port: u16,
    /// The address peers dial: a name or address on the internet that
    /// reaches the home router, which forwards the port here.
    pub endpoint: String,
    /// Peers may reach the home network, not only the server.
    pub lan_access: bool,
    /// The VPN's own network; the server is `.1`.
    pub subnet: String,
    pub private_key: String,
    pub public_key: String,
    pub peers: Vec<Peer>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            generation: 0,
            revoked: Default::default(),
            enabled: false,
            port: 51820,
            endpoint: String::new(),
            lan_access: false,
            subnet: "10.77.0.0/24".into(),
            private_key: String::new(),
            public_key: String::new(),
            peers: Vec::new(),
        }
    }
}

impl Settings {
    /// The settings and peers without the server's private key.
    pub fn view(&self) -> Value {
        json!({
            "enabled": self.enabled, "port": self.port, "endpoint": self.endpoint, "lanAccess": self.lan_access,
            "subnet": self.subnet, "serverAddress": self.server_address(), "publicKey": self.public_key, "peers": self.peers,
        })
    }

    fn base(&self) -> [u8; 3] {
        let ip: Ipv4Addr = self
            .subnet
            .split('/')
            .next()
            .and_then(|s| s.parse().ok())
            .unwrap_or(Ipv4Addr::new(10, 77, 0, 0));
        let o = ip.octets();
        [o[0], o[1], o[2]]
    }

    pub fn server_address(&self) -> String {
        let [a, b, c] = self.base();
        format!("{a}.{b}.{c}.1")
    }

    /// The first free address for a new peer.
    pub fn free_address(&self) -> Option<String> {
        let [a, b, c] = self.base();
        (2..=254)
            .map(|d| format!("{a}.{b}.{c}.{d}"))
            .find(|addr| !self.peers.iter().any(|p| &p.address == addr))
    }
}

pub struct Store {
    path: PathBuf,
}

impl Store {
    pub fn system() -> Self {
        Self {
            path: PathBuf::from("/var/lib/enzimos-server-system/vpn.json"),
        }
    }

    pub fn at(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    pub fn read(&self) -> Result<Settings, Refusal> {
        match std::fs::read(&self.path) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(|_| bad("VPN state is unreadable")),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Settings::default()),
            Err(e) => Err(bad(e.to_string())),
        }
    }

    pub fn write(&self, s: &Settings) -> Result<(), Refusal> {
        write_private(&self.path, &serde_json::to_vec_pretty(s).expect("json"))
    }
}

fn write_private(path: &Path, body: &[u8]) -> Result<(), Refusal> {
    use std::os::unix::fs::OpenOptionsExt;
    let fail =
        |e: std::io::Error| Refusal("state-write-failed", format!("{}: {e}", path.display()));
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(fail)?;
    }
    let tmp = path.with_extension("new");
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&tmp)
        .map_err(fail)?;
    f.write_all(body).map_err(fail)?;
    f.sync_all().map_err(fail)?;
    std::fs::rename(&tmp, path).map_err(fail)?;
    std::fs::File::open(path.parent().unwrap())
        .and_then(|d| d.sync_all())
        .map_err(fail)
}

/// A new WireGuard key pair: (private, public), base64.
pub fn keypair() -> Result<(String, String), Refusal> {
    let private = run("vpn-failed", "wg", &["genkey"])?.trim().to_owned();
    let mut child = Command::new("wg")
        .arg("pubkey")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|e| Refusal("vpn-failed", format!("wg: {e}")))?;
    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(private.as_bytes())
        .map_err(|e| Refusal("vpn-failed", e.to_string()))?;
    let out = child
        .wait_with_output()
        .map_err(|e| Refusal("vpn-failed", e.to_string()))?;
    let public = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    if public.len() != 44 {
        return Err(Refusal("vpn-failed", "wg pubkey gave no key".into()));
    }
    Ok((private, public))
}

/// A WireGuard key as written: 32 bytes in base64.
pub fn valid_key(key: &str) -> bool {
    key.len() == 44
        && key.ends_with('=')
        && key[..43]
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'/')
}

/// The server's side: `wg-quick`'s file, with the address it adds.
pub fn server_config(s: &Settings) -> String {
    let prefix = s.subnet.split('/').nth(1).unwrap_or("24");
    let mut out = format!(
        "# Written by enzimOS Server; changes here are replaced.\n[Interface]\nAddress = {}/{prefix}\nListenPort = {}\nPrivateKey = {}\n",
        s.server_address(),
        s.port,
        s.private_key
    );
    for p in &s.peers {
        out.push_str(&format!(
            "\n[Peer]\n# {}\nPublicKey = {}\nAllowedIPs = {}/32\n",
            p.name.replace('\n', " "),
            p.public_key,
            p.address
        ));
    }
    out
}

/// The home networks peers can reach when allowed: the server's own IPv4
/// networks on its wired interfaces.
/// Only directly attached private IPv4 networks on the dashboard's
/// wired uplink. Never infer trust from an arbitrary route or a tunnel.
pub(crate) fn lan_links() -> Vec<(String, String)> {
    let mut links = Vec::new();
    for i in crate::network::interfaces() {
        if !i.primary
            || !matches!(i.kind.as_str(), "ethernet" | "bond" | "bridge" | "vlan")
            || !i.port_of.is_empty()
            || !i
                .name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
        {
            continue;
        }
        for address in i.addresses {
            if let Some(net) = private_net(&address) {
                links.push((i.name.clone(), net));
            }
        }
    }
    links.sort();
    links.dedup();
    links
}
fn private_net(address: &str) -> Option<String> {
    let (a, b) = address.split_once('/')?;
    let ip = a.parse::<Ipv4Addr>().ok()?;
    let bits = b.parse::<u32>().ok()?;
    if !(8..=30).contains(&bits) {
        return None;
    }
    let mask = u32::MAX << (32 - bits);
    let start = u32::from(ip) & mask;
    (Ipv4Addr::from(start).is_private() && Ipv4Addr::from(start | !mask).is_private())
        .then(|| format!("{}/{bits}", Ipv4Addr::from(start)))
}
pub fn lan_subnets() -> Vec<String> {
    lan_links().into_iter().map(|(_, n)| n).collect()
}

/// A peer's configuration file. `private_key` is `None` for a peer that
/// keeps its own key.
pub fn peer_config(
    s: &Settings,
    peer: &Peer,
    private_key: Option<&str>,
    lan: &[String],
    dns: &[String],
) -> String {
    let mut allowed = vec![format!("{}/32", s.server_address())];
    if s.lan_access {
        allowed.extend(lan.iter().cloned());
    }
    let mut out = format!(
        "[Interface]\nPrivateKey = {}\nAddress = {}/32\n",
        private_key.unwrap_or("(kept on this device)"),
        peer.address
    );
    if s.lan_access && !dns.is_empty() {
        out.push_str(&format!("DNS = {}\n", dns.join(", ")));
    }
    let host = if s.endpoint.contains(':') && !s.endpoint.starts_with('[') {
        format!("[{}]", s.endpoint)
    } else {
        s.endpoint.clone()
    };
    out.push_str(&format!(
        "\n[Peer]\nPublicKey = {}\nEndpoint = {host}:{}\nAllowedIPs = {}\nPersistentKeepalive = 25\n",
        s.public_key,
        s.port,
        allowed.join(", ")
    ));
    out
}

/// nftables rules: peers forwarded to the home network and masqueraded
/// there, or kept to the server.
fn rules(s: &Settings, links: &[(String, String)]) -> String {
    let mut out = format!("table inet {TABLE}\ndelete table inet {TABLE}\n");
    if !s.enabled {
        return out;
    }
    let mut nat = String::new();
    out.push_str(&format!("table inet {TABLE} {{\nchain forward {{ type filter hook forward priority -1; policy accept;\n"));
    if s.lan_access {
        for (dev, net) in links {
            let path = format!(
                "iifname \"{INTERFACE}\" oifname \"{dev}\" ip saddr {} ip daddr {net}",
                s.subnet
            );
            out.push_str(&format!("{path} ct state new,established,related accept\niifname \"{dev}\" oifname \"{INTERFACE}\" ip saddr {net} ip daddr {} ct state established,related accept\n",s.subnet));
            nat.push_str(&format!("{path} masquerade\n"));
        }
    }
    out.push_str(&format!(
        "iifname \"{INTERFACE}\" drop\noifname \"{INTERFACE}\" drop\n}}\n"
    ));
    if !nat.is_empty() {
        out.push_str(&format!(
            "chain postrouting {{ type nat hook postrouting priority 100; policy accept;\n{nat}}}\n"
        ))
    }
    out.push_str("}\n");
    out
}

pub(crate) fn nft(script: &str) -> Result<(), Refusal> {
    let mut child = Command::new("nft")
        .args(["-f", "-"])
        .stdin(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| Refusal("vpn-failed", format!("nft: {e}")))?;
    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(script.as_bytes())
        .map_err(|e| Refusal("vpn-failed", e.to_string()))?;
    let out = child
        .wait_with_output()
        .map_err(|e| Refusal("vpn-failed", e.to_string()))?;
    if out.status.success() {
        Ok(())
    } else {
        Err(Refusal(
            "vpn-failed",
            String::from_utf8_lossy(&out.stderr).trim().to_owned(),
        ))
    }
}

const FORWARDING: &str = "/run/enzimos-server-system/vpn-forwarding";
fn forwarding_file(dev: &str) -> Result<PathBuf, Refusal> {
    if dev.is_empty() || matches!(dev, "." | ".." | "all" | "default") || dev.contains('/') {
        return Err(bad("Invalid forwarding interface"));
    }
    Ok(Path::new("/proc/sys/net/ipv4/conf")
        .join(dev)
        .join("forwarding"))
}
// A Docker restart runs the same reconciliation from ExecStartPost.
// Serialize that process with every replacement of the nftables policy.
fn policy_lock() -> Result<std::fs::File, Refusal> {
    let file =
        std::fs::File::create("/run/enzimos-vpn-policy.lock").map_err(|e| bad(e.to_string()))?;
    file.lock().map_err(|e| bad(e.to_string()))?;
    Ok(file)
}
pub fn docker_started() -> Result<(), Refusal> {
    let _lock = policy_lock()?;
    let list = run("vpn-failed", "nft", &["list", "tables"])?;
    docker_rules(
        list.lines()
            .any(|line| line == format!("table inet {TABLE}")),
    )
}

// Our earlier nft hook has already dropped every other tunnel packet.
// These two exceptions bypass only Docker's later default DROP, following
// the administrator's rules and preceding Docker's trailing RETURN.
fn docker_rules(wanted: bool) -> Result<(), Refusal> {
    if try_run("iptables", &["-w", "5", "-S", "DOCKER-USER"]).is_none() {
        if try_run("systemctl", &["is-active", "--quiet", "docker.service"]).is_some() && wanted {
            return Err(bad("Docker forwarding chain unavailable"));
        }
        return Ok(());
    }
    for (direction, states) in [
        ("-i", "NEW,ESTABLISHED,RELATED"),
        ("-o", "ESTABLISHED,RELATED"),
    ] {
        let rule = [
            direction,
            INTERFACE,
            "-m",
            "conntrack",
            "--ctstate",
            states,
            "-m",
            "comment",
            "--comment",
            "enzimos-vpn-lan",
            "-j",
            "ACCEPT",
        ];
        let present = try_run(
            "iptables",
            &[&["-w", "5", "-C", "DOCKER-USER"][..], &rule].concat(),
        )
        .is_some();
        if present == wanted {
            continue;
        }
        let listing = run("vpn-failed", "iptables", &["-w", "5", "-S", "DOCKER-USER"])?;
        let lines: Vec<_> = listing
            .lines()
            .filter(|l| l.starts_with("-A DOCKER-USER "))
            .collect();
        let pos = (lines.len() + usize::from(lines.last() != Some(&"-A DOCKER-USER -j RETURN")))
            .to_string();
        let mut args = vec!["-w", "5", if wanted { "-I" } else { "-D" }, "DOCKER-USER"];
        if wanted {
            args.push(&pos);
        }
        args.extend(rule);
        run("vpn-failed", "iptables", &args)?;
    }
    Ok(())
}

pub(crate) fn network_changed() -> Result<(), Refusal> {
    let _writer = writer()?;
    let result = Store::system().read().and_then(|s| {
        if s.enabled {
            protect(&s)?;
        }
        Ok(())
    });
    if result.is_err() {
        stop()?;
    }
    result
}
fn protect(s: &Settings) -> Result<(), Refusal> {
    let _lock = policy_lock()?;
    let links = if s.enabled && s.lan_access && !crate::network::trial_active()? {
        lan_links()
    } else {
        Vec::new()
    };
    // Empty links close forwarding before a trial can change the
    // connected routes. Open only after the final confirmed read-back.
    nft(&rules(s, &links))?;
    docker_rules(s.enabled)?;
    let failed = |e: std::io::Error| bad(e.to_string());
    let old = match std::fs::read_to_string(FORWARDING) {
        Ok(name) => Some(name),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(failed(e)),
    };
    let lan = links.first().map(|(dev, _)| dev);
    let mut owned = false;
    if let Some(dev) = old {
        if lan == Some(&dev) {
            owned = true
        } else {
            let path = forwarding_file(&dev)?;
            if path.exists()
                && std::fs::read_to_string("/proc/sys/net/ipv4/ip_forward")
                    .map_err(failed)?
                    .trim()
                    == "0"
            {
                std::fs::write(path, "0").map_err(failed)?;
            }
            std::fs::remove_file(FORWARDING).map_err(failed)?;
        }
    }
    if let Some(dev) = lan {
        let path = forwarding_file(dev)?;
        if owned || std::fs::read_to_string(&path).map_err(failed)?.trim() == "0" {
            write_private(Path::new(FORWARDING), dev.as_bytes())?;
            std::fs::write(path, "1").map_err(failed)?;
        }
    }
    Ok(())
}
fn stop() -> Result<(), Refusal> {
    run("vpn-failed", "systemctl", &["stop", UNIT])?;
    if Path::new("/sys/class/net").join(INTERFACE).exists() {
        run("vpn-failed", "ip", &["link", "delete", "dev", INTERFACE])?;
    }
    if Path::new("/sys/class/net").join(INTERFACE).exists() {
        return Err(bad("VPN interface did not stop"));
    }
    Ok(())
}
fn verify(s: &Settings) -> Result<(), Refusal> {
    let live = run("vpn-failed", "wg", &["show", INTERFACE, "peers"])?;
    let actual: std::collections::BTreeSet<_> = live.split_whitespace().collect();
    if actual != s.peers.iter().map(|p| p.public_key.as_str()).collect() {
        return Err(bad("VPN peer verification failed"));
    }
    Ok(())
}
fn commit(store: &Store, s: &mut Settings) -> Result<(), Refusal> {
    s.generation = s
        .generation
        .checked_add(1)
        .ok_or_else(|| bad("VPN generation exhausted"))?;
    store.write(s).inspect_err(|_| {
        let _ = stop();
    })?;
    reconcile(s)
}
fn reconcile(s: &Settings) -> Result<(), Refusal> {
    if let Err(e) = apply(s) {
        stop()?;
        return Err(e);
    }
    Ok(())
}
pub fn refresh() -> Result<(), Refusal> {
    let _writer = writer()?;
    let s = Store::system().read().inspect_err(|_| {
        let _ = stop();
    })?;
    if s.enabled || Path::new(CONFIG).exists() || Path::new(FORWARDING).exists() {
        reconcile(&s)?;
    }
    Ok(())
}

/// Writes the configuration and starts, reloads or stops the VPN.
pub fn apply(s: &Settings) -> Result<(), Refusal> {
    if !s.enabled {
        stop()?;
        if Path::new(CONFIG).exists() {
            std::fs::remove_file(CONFIG).map_err(|e| bad(e.to_string()))?;
        }
        return protect(s);
    }
    // Never enable wg-quick independently of this guard on boot.
    protect(s)?;
    let config = server_config(s);
    write_private(Path::new(CONFIG), config.as_bytes())?;
    if std::fs::read_to_string(CONFIG).map_err(|e| bad(e.to_string()))? != config {
        return Err(bad("VPN configuration verification failed"));
    }
    let running = try_run("systemctl", &["is-active", "--quiet", UNIT]).is_some();
    if running {
        // Peers change without dropping the others' sessions.
        let stripped = run("vpn-failed", "wg-quick", &["strip", INTERFACE])?;
        let tmp = Path::new("/run/enzimos-server-system/vpn-sync.conf");
        write_private(tmp, stripped.as_bytes())?;
        let synced = run(
            "vpn-failed",
            "wg",
            &["syncconf", INTERFACE, tmp.to_str().expect("path")],
        );
        let _ = std::fs::remove_file(tmp);
        synced?;
    } else {
        run("vpn-failed", "systemctl", &["start", UNIT])?;
    }
    if s.lan_access {
        std::fs::write(forwarding_file(INTERFACE)?, "1").map_err(|e| bad(e.to_string()))?;
    }
    verify(s)
}

fn parse_settings(params: &Value, old: &Settings) -> Result<Settings, Refusal> {
    let mut s = old.clone();
    s.enabled = params["enabled"] == true;
    s.lan_access = params["lanAccess"] == true;
    if let Some(port) = params.get("port") {
        s.port = port
            .as_u64()
            .and_then(|p| u16::try_from(p).ok())
            .ok_or_else(|| bad("Invalid VPN port"))?;
    }
    if s.port < 1024 {
        return Err(bad("use a port from 1024 to 65535 (51820 is usual)"));
    }
    s.endpoint = params["endpoint"].as_str().unwrap_or("").trim().to_owned();
    let endpoint_ok = s.endpoint.len() <= 253
        && s.endpoint
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || ".-:[]".contains(c));
    if s.enabled && (s.endpoint.is_empty() || !endpoint_ok) {
        return Err(bad(
            "the VPN needs the address phones dial: your home's internet name or address",
        ));
    }
    Ok(s)
}

/// `vpn-set`: `{enabled, port, endpoint, lanAccess}`.
pub struct SettingsSet;

impl Provider for SettingsSet {
    fn name(&self) -> &'static str {
        "vpn-set"
    }

    fn plan(&self, params: &Value) -> Result<Value, Refusal> {
        let s = parse_settings(params, &Store::system().read()?)?;
        Ok(
            json!({ "generation":s.generation,"enabled": s.enabled, "port": s.port, "endpoint": s.endpoint, "lanAccess": s.lan_access }),
        )
    }

    fn run(&self, plan: Value, _progress: ProgressFn) -> RunFuture {
        Box::pin(async move {
            tokio::task::spawn_blocking(move || {
                let store = Store::system();
                let _writer = writer()?;
                let mut s = parse_settings(&plan, &store.read()?)?;
                if plan["generation"] != s.generation {
                    return Err(bad("VPN changed, review again"));
                }
                if s.private_key.is_empty() {
                    (s.private_key, s.public_key) = keypair()?;
                }
                commit(&store, &mut s)?;
                Ok(s.view())
            })
            .await
            .map_err(|e| Refusal("internal", e.to_string()))?
        })
    }
}

/// `vpn-peer-remove`: `{id}`.
pub struct PeerRemove;

impl Provider for PeerRemove {
    fn name(&self) -> &'static str {
        "vpn-peer-remove"
    }

    fn plan(&self, params: &Value) -> Result<Value, Refusal> {
        let id = param_str(params, "id")?;
        let s = Store::system().read()?;
        let p = s
            .peers
            .iter()
            .find(|p| p.id == id)
            .ok_or_else(|| Refusal("not-found", "no such VPN peer".into()))?;
        Ok(json!({ "id": id, "name": p.name }))
    }

    fn run(&self, plan: Value, _progress: ProgressFn) -> RunFuture {
        Box::pin(async move {
            tokio::task::spawn_blocking(move || {
                let id = param_str(&plan, "id")?.to_owned();
                remove_peers(None, |p| p.id == id)
            })
            .await
            .map_err(|e| Refusal("internal", e.to_string()))?
        })
    }
}

fn revoke(s: &mut Settings, device: Option<&str>, which: impl Fn(&Peer) -> bool) -> usize {
    if let Some(id) = device {
        s.revoked.insert(id.to_owned());
    }
    let before = s.peers.len();
    s.peers.retain(|p| {
        if !which(p) {
            return true;
        }
        if let Some(id) = &p.device {
            s.revoked.insert(id.clone());
        }
        false
    });
    before - s.peers.len()
}
fn remove_peers(device: Option<&str>, which: impl Fn(&Peer) -> bool) -> Result<Value, Refusal> {
    let _writer = writer()?;
    let store = Store::system();
    let mut s = store.read()?;
    let removed = revoke(&mut s, device, which);
    commit(&store, &mut s)?;
    Ok(json!({"removed":removed}))
}
pub fn forget_device(device: &str) -> Result<Value, Refusal> {
    remove_peers(Some(device), |p| p.device.as_deref() == Some(device))
}

fn random_id() -> Result<String, Refusal> {
    use std::io::Read;
    let mut bytes = [0u8; 8];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut bytes))
        .map_err(|e| Refusal("internal", e.to_string()))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn dns_servers() -> Vec<String> {
    std::fs::read_to_string("/run/NetworkManager/no-stub-resolv.conf")
        .or_else(|_| std::fs::read_to_string("/etc/resolv.conf"))
        .unwrap_or_default()
        .lines()
        .filter_map(|l| l.strip_prefix("nameserver "))
        .map(|s| s.trim().to_owned())
        .filter(|s| {
            s.parse::<std::net::IpAddr>()
                .is_ok_and(|ip| !ip.is_loopback())
        })
        .take(2)
        .collect()
}

/// Adds a peer. A device's peer replaces its earlier one. Without a public
/// key a key pair is made, and the reply carries its private key in the
/// configuration: shown once, never kept. A direct call, not an operation,
/// so that key never lands in an operation record.
pub fn add_peer(name: &str, public_key: &str, device: Option<&str>) -> Result<Value, Refusal> {
    let name = name.trim();
    if name.is_empty() || name.len() > 64 || name.contains(['\n', '\r']) {
        return Err(bad("give the peer a name, such as “Anna's phone”"));
    }
    if !public_key.is_empty() && !valid_key(public_key) {
        return Err(bad("not a WireGuard public key"));
    }
    let store = Store::system();
    let _writer = writer()?;
    let mut s = store.read()?;
    if !s.enabled {
        return Err(Refusal("vpn-off", "the VPN is off".into()));
    }
    if let Some(d) = device {
        if s.revoked.contains(d) {
            return Err(Refusal(
                "vpn-revoked",
                "Pair again to request VPN access".into(),
            ));
        }
        if !public_key.is_empty() {
            let peer = s
                .peers
                .iter()
                .find(|p| p.device.as_deref() == Some(d) && p.public_key == public_key)
                .ok_or_else(|| Refusal("vpn-revoked", "Peer no longer authorized".into()))?;
            return peer_reply(&s, peer, None);
        }
        s.peers.retain(|p| p.device.as_deref() != Some(d));
    }
    let (private, public) = if public_key.is_empty() {
        let (a, b) = keypair()?;
        (Some(a), b)
    } else {
        (None, public_key.to_owned())
    };
    if s.peers.iter().any(|p| p.public_key == public) {
        return Err(Refusal("name-taken", "that key is already a peer".into()));
    }
    let address = s
        .free_address()
        .ok_or_else(|| Refusal("vpn-full", "the VPN has no free addresses".into()))?;
    let peer = Peer {
        id: random_id()?,
        name: name.to_owned(),
        public_key: public,
        address,
        created: now(),
        device: device.map(String::from),
    };
    s.peers.push(peer.clone());
    commit(&store, &mut s)?;
    peer_reply(&s, &peer, private.as_deref())
}
fn peer_reply(s: &Settings, peer: &Peer, private: Option<&str>) -> Result<Value, Refusal> {
    let lan = lan_subnets();
    let dns = dns_servers();
    Ok(json!({
        "peer": peer,
        "config": peer_config(s,peer,private,&lan,&dns),
        "serverPublicKey": s.public_key,
        "endpoint": s.endpoint,
        "port": s.port,
        "allowedIps": if s.lan_access { [vec![format!("{}/32", s.server_address())], lan].concat() } else { vec![format!("{}/32", s.server_address())] },
    }))
}

/// `wg show enzimos-vpn dump`: each peer's last handshake and traffic.
pub fn status() -> Vec<Value> {
    try_run("wg", &["show", INTERFACE, "dump"])
        .unwrap_or_default()
        .lines()
        .skip(1)
        .filter_map(|l| {
            let f: Vec<&str> = l.split('\t').collect();
            (f.len() >= 7).then(|| {
                json!({
                    "publicKey": f[0],
                    "endpoint": if f[2] == "(none)" { Value::Null } else { Value::String(f[2].into()) },
                    "latestHandshake": f[4].parse::<i64>().ok().filter(|t| *t > 0),
                    "received": f[5].parse::<u64>().unwrap_or(0),
                    "sent": f[6].parse::<u64>().unwrap_or(0),
                })
            })
        })
        .collect()
}

/// `vpn`: the settings without the private key, each peer with its
/// traffic, and the home networks peers can reach.
pub struct VpnQuery;

impl Query for VpnQuery {
    fn name(&self) -> &'static str {
        "vpn"
    }

    fn run(&self, _params: &Value) -> Result<Value, Refusal> {
        let s = Store::system().read()?;
        let mut out = s.view();
        let live = status();
        if let Some(peers) = out["peers"].as_array_mut() {
            for p in peers {
                if let Some(l) = live.iter().find(|l| l["publicKey"] == p["publicKey"]) {
                    p["latestHandshake"] = l["latestHandshake"].clone();
                    p["received"] = l["received"].clone();
                    p["sent"] = l["sent"].clone();
                }
            }
        }
        out["running"] = json!(try_run("systemctl", &["is-active", "--quiet", UNIT]).is_some());
        out["lanSubnets"] = json!(lan_subnets());
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY_A: &str = "yAnz5TF+lXXJte14tji3zlMNq+hd2rYUIgJBgB3fBmk=";
    const KEY_B: &str = "xTIBA5rboUvnH4htodjb6e697QjLERt1NAB4mZqp8Dg=";

    fn settings() -> Settings {
        Settings {
            enabled: true,
            endpoint: "home.example.net".into(),
            private_key: KEY_A.into(),
            public_key: KEY_B.into(),
            peers: vec![Peer {
                id: "p1".into(),
                name: "Anna's phone".into(),
                public_key: KEY_B.into(),
                address: "10.77.0.2".into(),
                created: 1,
                device: None,
            }],
            ..Settings::default()
        }
    }

    #[test]
    fn server_and_peer_files() {
        let mut s = settings();
        let server = server_config(&s);
        assert!(server.contains("Address = 10.77.0.1/24\nListenPort = 51820\n"));
        assert!(
            server.contains("[Peer]\n# Anna's phone\nPublicKey = xTIB")
                && server.contains("AllowedIPs = 10.77.0.2/32")
        );
        let lan = vec!["192.168.1.0/24".to_owned()];
        let dns = vec!["192.168.1.1".to_owned()];
        let only_server = peer_config(&s, &s.peers[0], Some(KEY_A), &lan, &dns);
        assert!(
            only_server.contains("AllowedIPs = 10.77.0.1/32\n") && !only_server.contains("DNS")
        );
        assert!(only_server.contains("Endpoint = home.example.net:51820"));
        s.lan_access = true;
        s.endpoint = "2001:db8::1".into();
        let with_lan = peer_config(&s, &s.peers[0], None, &lan, &dns);
        assert!(with_lan.contains("AllowedIPs = 10.77.0.1/32, 192.168.1.0/24"));
        assert!(
            with_lan.contains("DNS = 192.168.1.1")
                && with_lan.contains("Endpoint = [2001:db8::1]:51820")
        );
        assert!(with_lan.contains("PrivateKey = (kept on this device)"));
        assert_eq!(s.free_address().as_deref(), Some("10.77.0.3"));
    }

    #[test]
    fn rules_follow_the_choice() {
        let mut s = settings();
        let only = rules(&s, &[]);
        assert!(only.contains("iifname \"enzimos-vpn\" drop") && !only.contains("masquerade"));
        s.lan_access = true;
        let lan = rules(&s, &[("eth0".into(), "192.168.1.0/24".into())]);
        assert!(
            lan.contains(
                "oifname \"eth0\" ip saddr 10.77.0.0/24 ip daddr 192.168.1.0/24 masquerade"
            ) && lan.contains("ct state established,related accept")
                && lan.contains("iifname \"enzimos-vpn\" drop")
        );
        s.enabled = false;
        assert_eq!(
            rules(&s, &[]).lines().count(),
            2,
            "off: the table is only removed"
        );
    }

    #[test]
    fn trial_and_docker_never_filter_unrelated_packets() {
        let mut s = settings();
        s.lan_access = true;
        let closed = rules(&s, &[]);
        assert!(!closed.contains("accept\n") && !closed.contains("masquerade"));
        let live = rules(&s, &[("eth0".into(), "192.168.9.0/24".into())]);
        for line in live.lines().filter(|l| l.contains("ifname")) {
            assert!(line.contains(INTERFACE));
        }
        assert!(!live.contains("policy drop"));
        assert!(!closed.contains("192.168.9.0/24"));
    }

    #[test]
    fn revocation_outlives_the_peer() {
        let mut s = settings();
        s.peers[0].device = Some("desktop".into());
        assert_eq!(revoke(&mut s, None, |p| p.id == "p1"), 1);
        assert!(s.revoked.contains("desktop") && s.peers.is_empty());
        assert_eq!(revoke(&mut s, Some("other"), |_| false), 0);
        assert!(s.revoked.contains("other"));
        assert!(parse_settings(&json!({"port":70716}), &s).is_err());
        assert_eq!(
            private_net("192.168.1.5/24").as_deref(),
            Some("192.168.1.0/24")
        );
        assert!(private_net("192.168.1.5/8").is_none());
    }
    #[test]
    fn settings_and_keys_are_checked() {
        let old = Settings::default();
        assert!(parse_settings(&json!({"enabled": true, "endpoint": ""}), &old).is_err());
        assert!(
            parse_settings(
                &json!({"enabled": true, "endpoint": "home.example.net", "port": 80}),
                &old
            )
            .is_err()
        );
        assert!(parse_settings(&json!({"enabled": true, "endpoint": "bad host!"}), &old).is_err());
        let s = parse_settings(
            &json!({"enabled": true, "endpoint": "home.example.net", "lanAccess": true}),
            &old,
        )
        .unwrap();
        assert!(s.enabled && s.lan_access && s.port == 51820);
        assert!(valid_key(KEY_A) && !valid_key("short") && !valid_key(&KEY_A.replace('=', "A")));
        let view = settings().view();
        assert!(view.get("privateKey").is_none() && view["serverAddress"] == "10.77.0.1");
    }
}
