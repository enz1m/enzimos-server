//! Fixed hardware operations. Never include a keyfile or child diagnostics in replies.
use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    net::UdpSocket,
    path::{Path, PathBuf},
    process::Command,
    sync::Mutex,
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
            return Ok(nvidia(&run(
                "/usr/bin/timeout",
                &[
                    "3",
                    "/usr/bin/nvidia-smi",
                    "--query-gpu=index,utilization.gpu,memory.used,memory.total",
                    "--format=csv,noheader,nounits",
                ],
            )?));
        }
        "status" => {
            let (wifi, wired) = interfaces();
            return Ok(
                json!({"governors":choices(&paths),"governor":paths.first().map(|p|get(p,"scaling_governor")),"wifi":wifi,"wired":wired}),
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
        "wifi" => {
            let dev = field("device")?;
            if !interfaces().0.iter().any(|n| n == dev) {
                return Err(INVALID);
            }
            connect(dev, field("ssid")?, field("password")?)?;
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
}
