//! Fixed hardware operations. Never include a keyfile or child diagnostics in replies.
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fs,
    io::Write,
    net::{IpAddr, UdpSocket},
    path::{Path, PathBuf},
    process::Command,
    sync::Mutex,
    time::{Duration, Instant},
};
type Result<T> = std::result::Result<T, &'static str>;
const POLICY: &str = "/sys/devices/system/cpu/cpufreq";
const PREF: &str = "/var/lib/enzimos-server-system/governor";
const INVALID: &str = "Check the hardware settings.";
fn policies(root: &Path) -> Vec<PathBuf> {
    fs::read_dir(root)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|d| d.file_name().to_string_lossy().starts_with("policy"))
        .map(|d| d.path())
        .collect()
}
fn get(p: &Path, key: &str) -> String {
    fs::read_to_string(p.join(key))
        .unwrap_or_default()
        .trim()
        .into()
}
fn choices(paths: &[PathBuf]) -> Vec<String> {
    let lists: Vec<_> = paths
        .iter()
        .map(|p| get(p, "scaling_available_governors"))
        .collect();
    lists
        .first()
        .into_iter()
        .flat_map(|l| l.split_whitespace())
        .filter(|g| lists.iter().all(|l| l.split_whitespace().any(|s| s == *g)))
        .map(String::from)
        .collect()
}
fn apply(paths: &[PathBuf], name: &str, pref: Option<&Path>) -> Result<()> {
    if !choices(paths).iter().any(|s| s == name) {
        return Err(INVALID);
    }
    let old: Vec<_> = paths.iter().map(|p| get(p, "scaling_governor")).collect();
    if old.iter().any(String::is_empty) {
        return Err(INVALID);
    }
    let mut changed = 0;
    let result = (|| -> std::io::Result<()> {
        for p in paths {
            fs::write(p.join("scaling_governor"), name)?;
            changed += 1;
        }
        if let Some(file) = pref {
            let mut tmp = tempfile::NamedTempFile::new_in(file.parent().unwrap())?;
            tmp.write_all(name.as_bytes())?;
            tmp.as_file().sync_all()?;
            tmp.persist(file)?;
        }
        Ok(())
    })();
    if result.is_err() {
        for (p, value) in paths.iter().zip(old).take(changed) {
            let _ = fs::write(p.join("scaling_governor"), value);
        }
        return Err("Could not save the CPU governor.");
    }
    Ok(())
}
pub fn restore() {
    if let Ok(name) = fs::read_to_string(PREF) {
        let _ = apply(&policies(Path::new(POLICY)), name.trim(), None);
    }
}
fn run(cmd: &str, args: &[&str]) -> Result<String> {
    Command::new(cmd)
        .env("LC_ALL", "C")
        .args(args)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().into())
        .ok_or("Network settings could not be applied.")
}
fn packet(mac: &str) -> Result<[u8; 102]> {
    let mut bytes = [255; 102];
    if mac.len() != 17 {
        return Err(INVALID);
    }
    for (i, pair) in mac.split(':').enumerate() {
        if pair.len() != 2 || i >= 6 || !pair.bytes().all(|c| c.is_ascii_hexdigit()) {
            return Err(INVALID);
        }
        bytes[6 + i] = u8::from_str_radix(pair, 16).map_err(|_| INVALID)?;
    }
    if bytes[6] & 1 != 0 || bytes[6..12] == [0; 6] {
        return Err(INVALID);
    }
    for i in 12..102 {
        bytes[i] = bytes[i - 6];
    }
    Ok(bytes)
}
fn wifi_profile(id: &str, dev: &str, ssid: &str, key: &str) -> Result<String> {
    if ssid.is_empty()
        || ssid.len() > 32
        || ssid.chars().any(char::is_control)
        || !(8..=63).contains(&key.len())
        || key.chars().any(char::is_control)
    {
        return Err(INVALID);
    }
    let name = ssid.bytes().map(|b| format!("{b};")).collect::<String>();
    let secret = key.replace('\\', "\\\\").replace(' ', "\\s");
    Ok(format!(
        "[connection]\nid=wifi-{id}\nuuid={id}\ntype=wifi\ninterface-name={dev}\nautoconnect=false\n[wifi]\nmode=infrastructure\nssid={name}\n[wifi-security]\nkey-mgmt=wpa-psk\npsk={secret}\n[ipv4]\nmethod=auto\n[ipv6]\nmethod=auto\n"
    ))
}
fn connect(dev: &str, ssid: &str, key: &str) -> Result<()> {
    let id = get(Path::new("/proc/sys/kernel/random"), "uuid");
    if id.len() != 36 {
        return Err(INVALID);
    }
    let profile = wifi_profile(&id, dev, ssid, key)?;
    let path = format!("/etc/NetworkManager/system-connections/wifi-{id}.nmconnection");
    let mut file = tempfile::NamedTempFile::new_in("/etc/NetworkManager/system-connections")
        .map_err(|_| INVALID)?;
    file.write_all(profile.as_bytes()).map_err(|_| INVALID)?;
    file.persist_noclobber(&path).map_err(|_| INVALID)?;
    let result = run("nmcli", &["connection", "load", &path])
        .and_then(|_| run("nmcli", &["-w", "25", "connection", "up", "uuid", &id]))
        .and_then(|_| {
            run(
                "nmcli",
                &[
                    "connection",
                    "modify",
                    "uuid",
                    &id,
                    "connection.autoconnect",
                    "yes",
                ],
            )
        });
    if result.is_err() {
        let _ = run("nmcli", &["connection", "delete", "uuid", &id]);
        let _ = fs::remove_file(path);
        return Err("Wi-Fi connection failed. Check the network and password.");
    }
    Ok(())
}
fn interfaces() -> (Vec<String>, Vec<Value>) {
    let mut wifi = vec![];
    let mut wired = vec![];
    for d in fs::read_dir("/sys/class/net")
        .into_iter()
        .flatten()
        .flatten()
    {
        let name = d.file_name().to_string_lossy().into_owned();
        if name.starts_with('-')
            || !name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
            || !d.path().join("device").exists()
        {
            continue;
        }
        if d.path().join("wireless").exists() || d.path().join("phy80211").exists() {
            wifi.push(name);
            continue;
        }
        if let Ok(info) = run("ethtool", &[&name])
            && info.lines().any(|l| {
                l.trim()
                    .strip_prefix("Supports Wake-on: ")
                    .is_some_and(|v| v.contains('g'))
            })
        {
            let enabled = info.lines().any(|l| {
                l.trim()
                    .strip_prefix("Wake-on: ")
                    .is_some_and(|v| v.contains('g'))
            });
            wired.push(json!({"name":name,"enabled":enabled}));
        }
    }
    (wifi, wired)
}
const KEEP_WIFI: &str = "Wi-Fi may be needed for management. Connect through another active uplink before disconnecting.";

fn independent_link(path: &Path, disconnect: Option<&str>, depth: u8) -> bool {
    if depth == 0 || get(path, "carrier") != "1" {
        return false;
    }
    if path.join("wireless").exists() || path.join("phy80211").exists() {
        return disconnect
            .is_some_and(|target| path.file_name().is_some_and(|name| name != target));
    }
    if path.join("device").exists() {
        return true;
    }
    // A bridge, VLAN or bond can depend on the radio even when it owns the IP.
    let Ok(entries) = fs::read_dir(path) else {
        return false;
    };
    let mut found = false;
    for entry in entries
        .flatten()
        .filter(|e| e.file_name().as_encoded_bytes().starts_with(b"lower_"))
    {
        let Ok(lower) = entry.path().canonicalize() else {
            return false;
        };
        if !independent_link(&lower, disconnect, depth - 1) {
            return false;
        }
        found = true;
    }
    found
}

fn safe_routes(
    local: IpAddr,
    route: &Value,
    addresses: &[Value],
    defaults: &[Value],
    independent: impl Fn(&str) -> bool,
) -> bool {
    let Some(dev) = route["dev"].as_str() else {
        return false;
    };
    independent(dev)
        && addresses.iter().any(|a| {
            a["ifname"] == dev
                && a["addr_info"].as_array().is_some_and(|ips| {
                    ips.iter().any(|ip| {
                        ip["local"].as_str().and_then(|s| s.parse::<IpAddr>().ok()) == Some(local)
                    })
                })
        })
        && defaults
            .iter()
            .any(|r| r["dev"].as_str().is_some_and(&independent))
}

fn protect_management(input: &Value, disconnect: Option<&str>) -> Result<()> {
    let addr = |key: &str| {
        input["management"][key]
            .as_str()
            .and_then(|s| s.parse::<IpAddr>().ok())
            .map(|ip| ip.to_canonical())
            .ok_or(KEEP_WIFI)
    };
    let local = addr("local")?;
    let peer = addr("peer")?;
    let ip = |args: &[&str]| -> Result<Vec<Value>> {
        serde_json::from_str(&run("ip", args).map_err(|_| KEEP_WIFI)?).map_err(|_| KEEP_WIFI)
    };
    let route = ip(&[
        "-j",
        "route",
        "get",
        &peer.to_string(),
        "from",
        &local.to_string(),
    ])?;
    let addresses = ip(&["-j", "address", "show"])?;
    let mut defaults = ip(&["-j", "-4", "route", "show", "default"])?;
    defaults.extend(ip(&["-j", "-6", "route", "show", "default"])?);
    if !safe_routes(
        local,
        route.first().ok_or(KEEP_WIFI)?,
        &addresses,
        &defaults,
        |dev| independent_link(&Path::new("/sys/class/net").join(dev), disconnect, 8),
    ) {
        return Err(KEEP_WIFI);
    }
    Ok(())
}

fn networks(list: &str) -> Vec<Value> {
    let mut rows = Vec::new();
    for line in list.lines() {
        let mut fields = line.split(':');
        let (Some(active), Some(hex), Some(signal), Some(security), None) = (
            fields.next(),
            fields.next(),
            fields.next(),
            fields.next(),
            fields.next(),
        ) else {
            continue;
        };
        if hex.is_empty()
            || hex.len() > 64
            || !hex.bytes().all(|b| b.is_ascii_hexdigit())
            || !hex.len().is_multiple_of(2)
        {
            continue;
        }
        let bytes = (0..hex.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
            .collect();
        let (Ok(ssid), Ok(signal)) = (String::from_utf8(bytes), signal.parse::<u8>()) else {
            continue;
        };
        if ssid.chars().any(char::is_control) || signal > 100 || security.len() > 64 {
            continue;
        }
        rows.push(json!({"ssid":ssid,"signal":signal,"security":security,"connected":active=="*"}));
    }
    rows.sort_by_key(|r| std::cmp::Reverse((r["connected"] == true, r["signal"].as_u64())));
    let mut seen = std::collections::HashSet::new();
    rows.retain(|r| seen.insert(r["ssid"].as_str().unwrap().to_owned()));
    rows.truncate(32);
    rows
}

fn nearby(dev: &str, scan: bool) -> Result<Vec<Value>> {
    let list = run(
        "/usr/bin/timeout",
        &[
            "-k",
            "1",
            "10",
            "/usr/bin/nmcli",
            "-t",
            "-f",
            "IN-USE,SSID-HEX,SIGNAL,SECURITY",
            "device",
            "wifi",
            "list",
            "ifname",
            dev,
            "--rescan",
            if scan { "yes" } else { "no" },
        ],
    )?;
    Ok(networks(&list))
}

fn reserve_scan(last: &mut Option<Instant>, now: Instant) -> Result<()> {
    if last.is_some_and(|t| now.duration_since(t) < Duration::from_secs(15)) {
        return Err("Wait before scanning for Wi-Fi again.");
    }
    *last = Some(now);
    Ok(())
}

#[derive(Default, Clone)]
struct IntelEngineSample {
    /// i915: accumulated busy nanoseconds per engine class (render, video, copy, etc.)
    ns: BTreeMap<String, u64>,
    /// xe: (busy cycles, total cycles) per engine class (rcs, vcs, vecs, bcs, ccs)
    cycles: BTreeMap<String, (u64, u64)>,
}

#[derive(Default)]
struct IntelState {
    at: Option<Instant>,
    /// Map of (pci_slot, client_id) -> per-engine counters from previous poll.
    clients: HashMap<(String, String), IntelEngineSample>,
}

fn intel_drm_cards(drm_root: &Path) -> Vec<(String, String, String)> {
    let mut cards = Vec::new();
    for entry in fs::read_dir(drm_root).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name
            .strip_prefix("card")
            .is_some_and(|s| s.parse::<u32>().is_ok())
        {
            continue;
        }
        let dev = entry.path().join("device");
        let vendor = fs::read_to_string(dev.join("vendor"))
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase();
        if vendor != "0x8086" {
            continue;
        }
        let driver = fs::read_link(dev.join("driver"))
            .ok()
            .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
            .unwrap_or_default();
        if driver != "i915" && driver != "xe" {
            continue;
        }
        let slot = fs::read_to_string(dev.join("uevent"))
            .unwrap_or_default()
            .lines()
            .find_map(|l| l.strip_prefix("PCI_SLOT_NAME="))
            .map(str::trim)
            .map(str::to_owned)
            .or_else(|| {
                fs::canonicalize(&dev)
                    .ok()
                    .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
            })
            .unwrap_or_default();
        if !slot.is_empty() {
            cards.push((name, driver, slot));
        }
    }
    cards.sort_by(|a, b| a.0.cmp(&b.0));
    cards
}

fn parse_drm_fdinfo(text: &str) -> Option<(String, String, IntelEngineSample)> {
    let mut driver = "";
    let mut pdev = "";
    let mut client_id = "";
    let mut sample = IntelEngineSample::default();
    let mut xe_busy: BTreeMap<String, u64> = BTreeMap::new();
    let mut xe_total: BTreeMap<String, u64> = BTreeMap::new();

    for line in text.lines() {
        let Some((k, v)) = line.split_once(':') else {
            continue;
        };
        let k = k.trim();
        let v = v.trim();
        match k {
            "drm-driver" => driver = v,
            "drm-pdev" => pdev = v,
            "drm-client-id" => client_id = v,
            _ => {
                if let Some(eng) = k.strip_prefix("drm-engine-") {
                    if let Some(ns) = v
                        .strip_suffix("ns")
                        .and_then(|n| n.trim().parse::<u64>().ok())
                    {
                        sample.ns.insert(eng.to_owned(), ns);
                    }
                } else if let Some(eng) = k.strip_prefix("drm-cycles-") {
                    if let Ok(c) = v.parse::<u64>() {
                        xe_busy.insert(eng.to_owned(), c);
                    }
                } else if let Some(eng) = k.strip_prefix("drm-total-cycles-")
                    && let Ok(c) = v.parse::<u64>()
                {
                    xe_total.insert(eng.to_owned(), c);
                }
            }
        }
    }
    if (driver != "i915" && driver != "xe") || pdev.is_empty() || client_id.is_empty() {
        return None;
    }
    for (eng, busy) in xe_busy {
        if let Some(&total) = xe_total.get(&eng) {
            sample.cycles.insert(eng, (busy, total));
        }
    }
    if sample.ns.is_empty() && sample.cycles.is_empty() {
        return None;
    }
    Some((pdev.to_owned(), client_id.to_owned(), sample))
}

fn scan_proc_drm_fdinfo(proc_root: &Path) -> HashMap<(String, String), IntelEngineSample> {
    let mut clients = HashMap::new();
    let mut seen = HashSet::new();
    for proc_entry in fs::read_dir(proc_root).into_iter().flatten().flatten() {
        let pid_name = proc_entry.file_name();
        if !pid_name
            .to_string_lossy()
            .bytes()
            .all(|b| b.is_ascii_digit())
        {
            continue;
        }
        let fdinfo_dir = proc_entry.path().join("fdinfo");
        for fd_entry in fs::read_dir(fdinfo_dir).into_iter().flatten().flatten() {
            let Ok(text) = fs::read_to_string(fd_entry.path()) else {
                continue;
            };
            if !text.contains("drm-driver:") {
                continue;
            }
            if let Some((pdev, cid, sample)) = parse_drm_fdinfo(&text) {
                let key = (pdev, cid);
                if seen.insert(key.clone()) {
                    clients.insert(key, sample);
                }
            }
        }
    }
    clients
}

fn intel_metrics_from(
    cards: &[(String, String, String)],
    prev: &mut IntelState,
    current: HashMap<(String, String), IntelEngineSample>,
    now: Instant,
) -> Value {
    let mut out = json!({});
    let elapsed_ns = prev
        .at
        .map(|t| now.saturating_duration_since(t).as_nanos() as f64)
        .filter(|&ns| ns > 0.0);

    for (card, _driver, slot) in cards {
        let mut engine_pct: BTreeMap<String, f64> = BTreeMap::new();
        if let Some(dt_ns) = elapsed_ns {
            for ((pdev, cid), cur) in &current {
                if pdev != slot {
                    continue;
                }
                let Some(old) = prev.clients.get(&(pdev.clone(), cid.clone())) else {
                    continue;
                };
                for (eng, &ns) in &cur.ns {
                    if let Some(&old_ns) = old.ns.get(eng)
                        && ns >= old_ns
                    {
                        let pct = ((ns - old_ns) as f64 / dt_ns) * 100.0;
                        *engine_pct.entry(eng.clone()).or_default() += pct;
                    }
                }
                for (eng, &(busy, total)) in &cur.cycles {
                    if let Some(&(old_busy, old_total)) = old.cycles.get(eng)
                        && busy >= old_busy
                        && total > old_total
                    {
                        let pct = ((busy - old_busy) as f64 / (total - old_total) as f64) * 100.0;
                        *engine_pct.entry(eng.clone()).or_default() += pct;
                    }
                }
            }
        }
        let overall = engine_pct
            .values()
            .copied()
            .fold(0.0_f64, f64::max)
            .clamp(0.0, 100.0);
        let video = engine_pct
            .iter()
            .filter(|(k, _)| matches!(k.as_str(), "video" | "video-enhance" | "vcs" | "vecs"))
            .map(|(_, &v)| v)
            .fold(0.0_f64, f64::max)
            .clamp(0.0, 100.0);
        out[format!("Intel {card} GPU %")] = json!((overall * 10.0).round() / 10.0);
        out[format!("Intel {card} Video %")] = json!((video * 10.0).round() / 10.0);
    }
    prev.at = Some(now);
    prev.clients = current;
    out
}

fn gpu_metrics() -> Value {
    let mut values = json!({});
    if Path::new("/proc/driver/nvidia/gpus").is_dir()
        && let Ok(text) = run(
            "/usr/bin/timeout",
            &[
                "3",
                "/usr/bin/nvidia-smi",
                "--query-gpu=index,utilization.gpu,memory.used,memory.total",
                "--format=csv,noheader,nounits",
            ],
        )
        && let Value::Object(map) = nvidia(&text)
    {
        for (k, v) in map {
            values[k] = v;
        }
    }
    let cards = intel_drm_cards(Path::new("/sys/class/drm"));
    if !cards.is_empty() {
        static INTEL: Mutex<Option<IntelState>> = Mutex::new(None);
        let current = scan_proc_drm_fdinfo(Path::new("/proc"));
        let mut guard = INTEL.lock().unwrap_or_else(|e| e.into_inner());
        let state = guard.get_or_insert_with(IntelState::default);
        if let Value::Object(map) = intel_metrics_from(&cards, state, current, Instant::now()) {
            for (k, v) in map {
                values[k] = v;
            }
        }
    }
    values
}

fn nvidia(text: &str) -> Value {
    let mut values = json!({});
    for row in text.lines() {
        let mut fields = row.split(',').map(str::trim);
        let Some(index) = fields.next().and_then(|s| s.parse::<u32>().ok()) else {
            continue;
        };
        for (key, factor) in [
            ("GPU %", 1),
            ("VRAM B", 1048576),
            ("VRAM capacity B", 1048576),
        ] {
            if let Some(value) = fields.next().and_then(|s| s.parse::<u64>().ok()) {
                values[format!("NVIDIA {index} {key}")] = json!(value.saturating_mul(factor));
            }
        }
    }
    values
}
pub fn request(input: &str) -> Result<Value> {
    static LOCK: Mutex<()> = Mutex::new(());
    let _guard = LOCK.try_lock().map_err(|_| "Hardware settings busy.")?;
    let v: Value = serde_json::from_str(input).map_err(|_| INVALID)?;
    let field = |k: &str| v[k].as_str().ok_or(INVALID);
    let paths = policies(Path::new(POLICY));
    match field("action")? {
        "gpu" => {
            return Ok(gpu_metrics());
        }
        "status" => {
            let (wifi, wired) = interfaces();
            let radio = if wifi.is_empty() {
                None
            } else {
                run("nmcli", &["-t", "radio", "wifi"])
                    .ok()
                    .and_then(|s| match s.as_str() {
                        "enabled" => Some(true),
                        "disabled" => Some(false),
                        _ => None,
                    })
            };
            let adapters: Vec<_> = wifi
                .iter()
                .map(|dev| {
                    let current = nearby(dev, false)
                        .unwrap_or_default()
                        .into_iter()
                        .find(|r| r["connected"] == true);
                    json!({"device":dev,"enabled":radio,"ssid":current.map(|r|r["ssid"].clone())})
                })
                .collect();
            return Ok(
                json!({"governors":choices(&paths),"governor":paths.first().map(|p|get(p,"scaling_governor")),"wifi":wifi,"wifiAdapters":adapters,"wired":wired}),
            );
        }
        "governor" => apply(&paths, field("name")?, Some(Path::new(PREF)))?,
        "send" => {
            let bytes = packet(field("mac")?)?;
            UdpSocket::bind("0.0.0.0:0")
                .and_then(|s| {
                    s.set_broadcast(true)?;
                    s.send_to(&bytes, "255.255.255.255:9")
                })
                .map_err(|_| "Wake packet could not be sent.")?;
        }
        "wifi-radio" => {
            let enabled = v["enabled"].as_bool().ok_or(INVALID)?;
            if !enabled {
                protect_management(&v, None)?;
            }
            run(
                "nmcli",
                &["radio", "wifi", if enabled { "on" } else { "off" }],
            )?;
        }
        action @ ("wifi" | "wifi-scan" | "wifi-disconnect") => {
            let dev = field("device")?;
            if !interfaces().0.iter().any(|n| n == dev) {
                return Err(INVALID);
            }
            match action {
                "wifi-scan" => {
                    static LAST: Mutex<Option<Instant>> = Mutex::new(None);
                    reserve_scan(&mut LAST.lock().unwrap(), Instant::now())?;
                    return Ok(json!({"networks":nearby(dev,true)?}));
                }
                "wifi-disconnect" => {
                    protect_management(&v, Some(dev))?;
                    run("nmcli", &["-w", "10", "device", "disconnect", dev])?;
                }
                _ => connect(dev, field("ssid")?, field("password")?)?,
            }
        }
        "wol" => {
            let dev = field("device")?;
            let (_, wired) = interfaces();
            let before = wired.iter().find(|i| i["name"] == dev).ok_or(INVALID)?;
            let id = run("nmcli", &["-g", "GENERAL.CON-UUID", "device", "show", dev])?;
            if id.len() != 36 {
                return Err("Connect this interface first.");
            }
            let on = v["enabled"].as_bool().ok_or(INVALID)?;
            run("ethtool", &["-s", dev, "wol", if on { "g" } else { "d" }])?;
            if let Err(e) = run(
                "nmcli",
                &[
                    "connection",
                    "modify",
                    "uuid",
                    &id,
                    "802-3-ethernet.wake-on-lan",
                    if on { "magic" } else { "0" },
                ],
            ) {
                let _ = run(
                    "ethtool",
                    &[
                        "-s",
                        dev,
                        "wol",
                        if before["enabled"] == true { "g" } else { "d" },
                    ],
                );
                return Err(e);
            }
        }
        _ => return Err(INVALID),
    }
    Ok(json!({"ok":true}))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "requires isolated network with a broadcast route"]
    fn guest_wake_packet() {
        let socket = UdpSocket::bind("0.0.0.0:9").unwrap();
        socket
            .set_read_timeout(Some(std::time::Duration::from_secs(2)))
            .unwrap();
        request(r#"{"action":"send","mac":"02:01:02:03:04:05"}"#).unwrap();
        let mut buf = [0; 128];
        let (len, _) = socket.recv_from(&mut buf).unwrap();
        assert_eq!(buf[..len], packet("02:01:02:03:04:05").unwrap());
    }
    #[test]
    fn wifi_removal_needs_an_independent_management_path_and_uplink() {
        let local = "192.0.2.2".parse().unwrap();
        let safe = |route: &str, owner: &str, uplink: &str| {
            safe_routes(
                local,
                &json!({"dev":route}),
                &[json!({"ifname":owner,"addr_info":[{"local":"192.0.2.2"}]})],
                &[json!({"dev":uplink})],
                |dev| dev == "eth0",
            )
        };
        assert!(safe("eth0", "eth0", "eth0"));
        assert!(!safe("wlan0", "wlan0", "eth0"));
        assert!(!safe("eth0", "wlan0", "eth0"));
        assert!(!safe("eth0", "eth0", "wlan0"));
        assert_eq!(protect_management(&json!({}), None), Err(KEEP_WIFI));
    }
    #[test]
    fn scan_limits_and_ssid_bytes() {
        let mut list =
            String::from("*:613A5C20:12:WPA2\n:613A5C20:98:WPA2\n:0A:20:WPA2\n::50:WPA2\n");
        assert_eq!(
            networks(&list),
            [json!({"ssid":"a:\\ ","signal":12,"security":"WPA2","connected":true})]
        );
        for i in 65..110 {
            list.push_str(&format!(":{i:02x}:50:WPA2\n"));
        }
        assert_eq!(networks(&list).len(), 32);
        let mut last = None;
        let now = Instant::now();
        reserve_scan(&mut last, now).unwrap();
        assert!(reserve_scan(&mut last, now).is_err());
        reserve_scan(&mut last, now + Duration::from_secs(15)).unwrap();
    }
    #[test]
    fn hardware_controls() {
        let gpu = nvidia("0, 40, 100, 4000\n1, [N/A], 40, 8000");
        assert_eq!(gpu["NVIDIA 0 GPU %"], 40);
        assert_eq!(gpu["NVIDIA 1 VRAM B"], 41943040);
        assert!(gpu.get("NVIDIA 1 GPU %").is_none());
        let p = packet("02:01:02:03:04:05").unwrap();
        assert_eq!(&p[..6], &[255; 6]);
        assert!(p[6..].chunks(6).all(|c| c == [2, 1, 2, 3, 4, 5]));
        assert!(packet("11:22:33:44:55:66").is_err());
        assert!(wifi_profile("id", "wlan0", "test", "12345678\n[connection]").is_err());
        assert!(
            wifi_profile("id", "wlan0", "a;b", "abc defg")
                .unwrap()
                .contains("ssid=97;59;98;")
        );
        let t = tempfile::tempdir().unwrap();
        for i in 0..2 {
            let p = t.path().join(format!("policy{i}"));
            fs::create_dir(&p).unwrap();
            fs::write(p.join("scaling_governor"), "powersave").unwrap();
            fs::write(
                p.join("scaling_available_governors"),
                "powersave performance",
            )
            .unwrap();
        }
        let paths = policies(t.path());
        assert!(apply(&paths, "bad", None).is_err());
        apply(&paths, "performance", Some(&t.path().join("saved"))).unwrap();
        assert!(
            paths
                .iter()
                .all(|p| get(p, "scaling_governor") == "performance")
        );
        assert!(apply(&paths, "powersave", Some(&t.path().join("missing/file"))).is_err());
        assert!(
            paths
                .iter()
                .all(|p| get(p, "scaling_governor") == "performance")
        );
    }

    #[test]
    fn intel_igpu_fdinfo_i915_and_xe_metrics() {
        let cards = vec![
            ("card0".into(), "i915".into(), "0000:00:02.0".into()),
            ("card1".into(), "xe".into(), "0000:03:00.0".into()),
        ];
        let i915_t0 = "pos:\t0\ndrm-driver:\ti915\ndrm-pdev:\t0000:00:02.0\ndrm-client-id:\t7\ndrm-engine-render:\t1000000000 ns\ndrm-engine-video:\t2000000000 ns\n";
        let i915_t1 = "pos:\t0\ndrm-driver:\ti915\ndrm-pdev:\t0000:00:02.0\ndrm-client-id:\t7\ndrm-engine-render:\t1250000000 ns\ndrm-engine-video:\t2600000000 ns\n";
        let xe_t0 = "drm-driver:\txe\ndrm-pdev:\t0000:03:00.0\ndrm-client-id:\t12\ndrm-cycles-rcs:\t1000\ndrm-total-cycles-rcs:\t10000\ndrm-cycles-vcs:\t500\ndrm-total-cycles-vcs:\t10000\n";
        let xe_t1 = "drm-driver:\txe\ndrm-pdev:\t0000:03:00.0\ndrm-client-id:\t12\ndrm-cycles-rcs:\t1400\ndrm-total-cycles-rcs:\t11000\ndrm-cycles-vcs:\t1300\ndrm-total-cycles-vcs:\t11000\n";

        let mut state = IntelState::default();
        let t0 = Instant::now();
        let mut s0 = HashMap::new();
        for text in [i915_t0, xe_t0] {
            let (p, c, sample) = parse_drm_fdinfo(text).unwrap();
            s0.insert((p, c), sample);
        }
        let first = intel_metrics_from(&cards, &mut state, s0, t0);
        assert_eq!(first["Intel card0 GPU %"], 0.0);
        assert_eq!(first["Intel card1 GPU %"], 0.0);

        let mut s1 = HashMap::new();
        for text in [i915_t1, xe_t1] {
            let (p, c, sample) = parse_drm_fdinfo(text).unwrap();
            s1.insert((p, c), sample);
        }
        let second = intel_metrics_from(&cards, &mut state, s1, t0 + Duration::from_secs(1));
        assert_eq!(second["Intel card0 GPU %"], 60.0);
        assert_eq!(second["Intel card0 Video %"], 60.0);
        assert_eq!(second["Intel card1 GPU %"], 80.0);
        assert_eq!(second["Intel card1 Video %"], 80.0);
    }
}
