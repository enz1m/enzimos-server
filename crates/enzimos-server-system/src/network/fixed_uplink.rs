//! Keep the installer's fixed address on the same physical Ethernet port.
use std::fs;
use std::io;
use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::Value;

use super::{journal, try_run};

const PROFILE: &str = "/etc/NetworkManager/system-connections/enzimos-server.nmconnection";
const PREFERRED: &str = "enzimos.fixed-uplink";

fn mac(text: &str) -> Option<String> {
    let text = text.trim();
    (text.len() == 17
        && text.bytes().enumerate().all(|(i, b)| {
            if i % 3 == 2 {
                b == b':'
            } else {
                b.is_ascii_hexdigit()
            }
        })
        && text != "00:00:00:00:00:00"
        && u8::from_str_radix(&text[..2], 16).is_ok_and(|octet| octet & 1 == 0))
    .then(|| text.to_ascii_lowercase())
}

type Port = (String, Option<String>);

fn ports(use_ethtool: bool) -> io::Result<Vec<Port>> {
    let mut ports = Vec::new();
    for entry in fs::read_dir("/sys/class/net")? {
        let entry = entry?;
        let path = entry.path();
        if !path.join("device").try_exists()?
            || fs::read_to_string(path.join("type"))?.trim() != "1"
            || path.join("phy80211").try_exists()?
            || path.join("wireless").try_exists()?
        {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        let permanent = use_ethtool
            .then(|| try_run("ethtool", &["-P", &name]))
            .flatten()
            .and_then(|output| mac(output.split_once(':')?.1))
            .or_else(|| {
                // A driver may not report a permanent address through ethtool.
                if fs::read_to_string(path.join("addr_assign_type"))
                    .ok()?
                    .trim()
                    != "0"
                {
                    return None;
                }
                mac(&fs::read_to_string(path.join("address")).ok()?)
            });
        ports.push((name, permanent));
    }
    Ok(ports)
}

pub fn bind_install_profile(mut profile: String, gateway: &str) -> String {
    let Ok(ports) = ports(true) else {
        return profile;
    };
    let route = try_run("ip", &["-j", "-4", "route", "get", gateway])
        .and_then(|output| serde_json::from_str::<Value>(&output).ok());
    let routed = route.as_ref().and_then(|route| {
        let route = route.as_array()?.first()?;
        route["gateway"].is_null().then_some(route["dev"].as_str()?)
    });
    let selected = match ports.as_slice() {
        [(_, only)] => only.as_deref(),
        _ => ports
            .iter()
            .find(|(name, _)| Some(name.as_str()) == routed)
            .and_then(|(_, address)| address.as_deref()),
    };
    if let Some(address) = selected
        && ports
            .iter()
            .filter(|(_, port)| port.as_deref() == Some(address))
            .count()
            == 1
    {
        profile.push_str(&format!(
            "\n[ethernet]\nmac-address={address}\n\n[user]\n{PREFERRED}={address}\n"
        ));
    }
    profile
}

fn property<'a>(profile: &'a str, section: &str, key: &str) -> Option<&'a str> {
    let mut inside = false;
    for line in profile.lines().map(str::trim) {
        if let Some(name) = line
            .strip_prefix('[')
            .and_then(|line| line.strip_suffix(']'))
        {
            inside = name == section;
        } else if inside
            && let Some((name, value)) = line.split_once('=')
            && name.trim() == key
        {
            return Some(value.trim());
        }
    }
    None
}

struct Binding {
    preferred: String,
    section: &'static str,
    current: Option<String>,
}

fn binding(profile: &str) -> Option<Binding> {
    let connection = |key| property(profile, "connection", key);
    if !matches!(connection("type"), Some("ethernet" | "802-3-ethernet"))
        || matches!(connection("autoconnect"), Some("false" | "no" | "0"))
        || connection("controller").is_some()
        || connection("master").is_some()
        || property(profile, "ipv4", "method") != Some("manual")
    {
        return None;
    }
    let preferred = mac(property(profile, "user", PREFERRED)?)?;
    let section = if profile
        .lines()
        .any(|line| line.trim() == "[802-3-ethernet]")
    {
        "802-3-ethernet"
    } else {
        "ethernet"
    };
    let current = property(profile, section, "mac-address").and_then(mac);
    Some(Binding {
        preferred,
        section,
        current,
    })
}

fn wait_for_ports(
    binding: &Binding,
    mut read: impl FnMut() -> io::Result<Vec<Port>>,
    mut pause: impl FnMut() -> bool,
) -> io::Result<Vec<Port>> {
    loop {
        let ports = read()?;
        let sole_replacement = matches!(ports.as_slice(), [(_, Some(address))]
            if Some(address) == binding.current.as_ref());
        if sole_replacement
            || ports
                .iter()
                .any(|(_, address)| address.as_ref() == Some(&binding.preferred))
            || !pause()
        {
            return Ok(ports);
        }
    }
}

fn replacement(profile: &str, binding: &Binding, ports: &[Option<&str>]) -> Option<String> {
    if ports.is_empty() {
        return None;
    }
    let Binding {
        preferred,
        section,
        current,
    } = binding;
    let unique = |address: &str| ports.iter().filter(|port| **port == Some(address)).count() == 1;
    let desired = if unique(preferred) {
        Some(preferred.as_str())
    } else if current.as_deref().is_some_and(unique) {
        // The current replacement may still be connected after another port was added.
        current.as_deref()
    } else if let [only] = ports {
        *only
    } else {
        // Without a verifiable port, keep the fixed address eligible as before.
        None
    };
    if desired == current.as_deref() {
        return None;
    }

    let header = format!("[{section}]");
    let mut output = String::new();
    let mut inside = false;
    let mut section_exists = false;
    for line in profile.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            inside = trimmed == header;
            if inside {
                section_exists = true;
                output.push_str(line);
                output.push('\n');
                if let Some(address) = desired {
                    output.push_str(&format!("mac-address={address}\n"));
                }
                continue;
            }
        }
        if !inside
            || !trimmed
                .split_once('=')
                .is_some_and(|(key, _)| key.trim() == "mac-address")
        {
            output.push_str(line);
            output.push('\n');
        }
    }
    if !section_exists && let Some(address) = desired {
        output.push_str(&format!("\n{header}\nmac-address={address}\n"));
    }
    Some(output)
}

pub(super) fn restore_binding() -> io::Result<()> {
    let path = Path::new(PROFILE);
    let profile = match fs::read_to_string(path) {
        Ok(profile) => profile,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    let Some(binding) = binding(&profile) else {
        return Ok(());
    };
    let deadline = Instant::now() + Duration::from_secs(10);
    // Before NetworkManager starts, use the unmodified hardware address from
    // sysfs. A driver ioctl during firmware loading could hold up the boot.
    let ports = wait_for_ports(
        &binding,
        || ports(false),
        || {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return false;
            }
            std::thread::sleep(remaining.min(Duration::from_millis(250)));
            true
        },
    )?;
    let addresses: Vec<_> = ports
        .iter()
        .map(|(_, address)| address.as_deref())
        .collect();
    if let Some(profile) = replacement(&profile, &binding, &addresses) {
        journal::atomic(path, profile.as_bytes())?;
    }
    Ok(())
}

#[test]
fn fixed_address_follows_confirmed_port_without_rebinding_other_profiles() {
    let rewrite =
        |profile: &str, ports: &[Option<&str>]| replacement(profile, &binding(profile)?, ports);
    let first = "02:00:00:00:00:01";
    let second = "02:00:00:00:00:02";
    let third = "02:00:00:00:00:03";
    let legacy = "[connection]\ntype=ethernet\nautoconnect=true\n[ipv4]\nmethod=manual\naddress1=192.0.2.10/24\n";
    let bound = format!("{legacy}[ethernet]\nmac-address={first}\n[user]\n{PREFERRED}={first}\n");
    assert_eq!(rewrite(legacy, &[Some(first)]), None);
    assert_eq!(rewrite(&bound, &[Some(second), Some(first)]), None);
    let swapped = rewrite(&bound, &[Some(second)]).unwrap();
    assert_eq!(property(&swapped, "ethernet", "mac-address"), Some(second));
    assert_eq!(
        property(&swapped, "ipv4", "address1"),
        Some("192.0.2.10/24")
    );
    assert_eq!(rewrite(&swapped, &[Some(third), Some(second)]), None);
    assert_eq!(
        rewrite(&swapped, &[Some(second), Some(first)]),
        Some(bound.clone())
    );
    let ambiguous = rewrite(&bound, &[Some(second), None]).unwrap();
    assert_eq!(property(&ambiguous, "ethernet", "mac-address"), None);
    assert_eq!(property(&ambiguous, "user", PREFERRED), Some(first));
    assert_eq!(rewrite(&bound, &[]), None);
    let known = binding(&bound).unwrap();
    let port = |address: &str| (String::new(), Some(address.to_owned()));
    let mut scans = [vec![port(second)], vec![port(second), port(first)]].into_iter();
    let mut pauses = 0;
    let found = wait_for_ports(
        &known,
        || Ok(scans.next().unwrap()),
        || {
            pauses += 1;
            true
        },
    )
    .unwrap();
    assert_eq!(pauses, 1);
    assert_eq!(found, [port(second), port(first)]);
    let unchanged = wait_for_ports(
        &binding(&swapped).unwrap(),
        || Ok(vec![port(second)]),
        || panic!("a previously accepted replacement should not wait"),
    )
    .unwrap();
    assert_eq!(unchanged, [port(second)]);
    let no_ports = wait_for_ports(&known, || Ok(Vec::new()), || false).unwrap();
    assert!(no_ports.is_empty());

    let bridge = bound.replace("autoconnect=true", "autoconnect=false");
    assert_eq!(rewrite(&bridge, &[Some(second)]), None);
}
