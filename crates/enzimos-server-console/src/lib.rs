//! The text console: what someone at the server needs when no display works.
//! It shows where to open the dashboard, a QR code for it, the first-run
//! setup code while there is one, and the CA fingerprint that paired devices
//! compare.

pub mod rendering;

use std::fmt::Write;
use std::net::IpAddr;
use std::path::Path;

use data_encoding::BASE64;
use qrcode::QrCode;
use sha2::{Digest, Sha256};

/// What the console shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Screen {
    pub hostname: String,
    pub addresses: Vec<IpAddr>,
    pub setup_code: Option<String>,
    pub fingerprint: Option<String>,
}

impl Screen {
    /// Reads the current state from the system and the console directory.
    pub fn read(console_dir: &Path) -> Self {
        let hostname = std::fs::read_to_string("/proc/sys/kernel/hostname")
            .map(|h| h.trim().to_owned())
            .unwrap_or_default();
        let mut addresses: Vec<IpAddr> = if_addrs::get_if_addrs()
            .unwrap_or_default()
            .into_iter()
            .filter(|i| !i.is_loopback() && !is_virtual_bridge(&i.name))
            .map(|i| i.ip())
            .filter(|ip| !is_link_local(*ip))
            .collect();
        // IPv4 first: it is what people type.
        addresses.sort_by_key(|ip| (ip.is_ipv6(), *ip));
        addresses.dedup();
        let setup_code = std::fs::read_to_string(console_dir.join("setup-token"))
            .ok()
            .map(|c| c.trim().to_owned())
            .filter(|c| !c.is_empty() && c.bytes().all(|b| b.is_ascii_digit() || b == b'-'));
        let fingerprint = std::fs::read_to_string(console_dir.join("ca.pem"))
            .ok()
            .and_then(|pem| fingerprint(&pem));
        Self {
            hostname,
            addresses,
            setup_code,
            fingerprint,
        }
    }

    /// The address to show first and to encode in the QR code.
    pub fn primary_url(&self) -> Option<String> {
        self.addresses.first().map(|ip| url(*ip))
    }
}

fn url(ip: IpAddr) -> String {
    match ip {
        IpAddr::V4(v4) => format!("https://{v4}"),
        IpAddr::V6(v6) => format!("https://[{v6}]"),
    }
}

/// Container and VM bridges are not ways to reach the server.
pub fn is_virtual_bridge(interface: &str) -> bool {
    [
        "docker", "br-", "veth", "virbr", "vnet", "podman", "cni", "flannel", "tap",
    ]
    .iter()
    .any(|prefix| interface.starts_with(prefix))
}

fn is_link_local(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_link_local(),
        IpAddr::V6(v6) => (v6.segments()[0] & 0xffc0) == 0xfe80,
    }
}

/// SHA-256 of the first certificate in `pem`, as the dashboard and paired
/// devices show it: lowercase hex in groups of four.
pub fn fingerprint(pem: &str) -> Option<String> {
    let body: String = pem
        .lines()
        .skip_while(|l| !l.starts_with("-----BEGIN CERTIFICATE-----"))
        .skip(1)
        .take_while(|l| !l.starts_with("-----END CERTIFICATE-----"))
        .collect();
    let der = BASE64.decode(body.trim().as_bytes()).ok()?;
    let hex: String = Sha256::digest(&der)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    Some(group(&hex, 4))
}

fn group(s: &str, size: usize) -> String {
    s.as_bytes()
        .chunks(size)
        .map(|c| std::str::from_utf8(c).unwrap_or(""))
        .collect::<Vec<_>>()
        .join(" ")
}

/// A QR code drawn with half-block characters: two modules per text row,
/// with the quiet zone the standard requires.
pub fn qr(text: &str) -> Option<String> {
    let code = QrCode::new(text.as_bytes()).ok()?;
    let width = code.width();
    let colors = code.to_colors();
    let dark = |x: isize, y: isize| -> bool {
        x >= 0
            && y >= 0
            && (x as usize) < width
            && (y as usize) < width
            && colors[y as usize * width + x as usize] == qrcode::Color::Dark
    };
    let quiet = 2isize;
    let mut out = String::new();
    let mut y = -quiet;
    while y < width as isize + quiet {
        for x in -quiet..width as isize + quiet {
            // Light modules are drawn, dark ones left as background, so the
            // code reads correctly on the dark console.
            out.push(match (dark(x, y), dark(x, y + 1)) {
                (false, false) => '█',
                (false, true) => '▀',
                (true, false) => '▄',
                (true, true) => ' ',
            });
        }
        out.push('\n');
        y += 2;
    }
    Some(out)
}

/// The full screen as text.
pub fn render(screen: &Screen) -> String {
    let mut out = String::new();
    let name = if screen.hostname.is_empty() {
        "this server"
    } else {
        &screen.hostname
    };
    let _ = writeln!(out, "\n  enzimOS Server · {name}\n");
    let _ = writeln!(out, "  Full access: press Alt+F2 on this server\n");
    match screen.primary_url() {
        Some(_) => {
            let _ = writeln!(
                out,
                "  Open the dashboard from a computer or phone on this network:\n"
            );
            if !screen.hostname.is_empty() {
                let _ = writeln!(out, "      https://{}.local", screen.hostname);
            }
            for ip in &screen.addresses {
                let _ = writeln!(out, "      {}", url(*ip));
            }
        }
        None => {
            let _ = writeln!(
                out,
                "  No network connection. Connect a network cable to continue."
            );
        }
    }
    if let Some(code) = screen.primary_url().as_deref().and_then(qr) {
        out.push('\n');
        for line in code.lines() {
            let _ = writeln!(out, "      {line}");
        }
    }
    if let Some(code) = &screen.setup_code {
        let _ = writeln!(out, "\n  Setup code:  {code}");
        let _ = writeln!(
            out,
            "  Enter it in the dashboard to create the first administrator."
        );
    }
    if let Some(fingerprint) = &screen.fingerprint {
        let _ = writeln!(
            out,
            "\n  Certificate fingerprint (SHA-256):\n      {fingerprint}"
        );
        let _ = writeln!(
            out,
            "  Your browser or desktop shows the same value when it is the real server."
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shows_addresses_setup_code_and_fingerprint() {
        let screen = Screen {
            hostname: "tower".into(),
            addresses: vec!["192.168.2.20".parse().unwrap(), "fd00::20".parse().unwrap()],
            setup_code: Some("1234-5678-9012".into()),
            fingerprint: Some("0b44 95d3".into()),
        };
        let text = render(&screen);
        for expected in [
            "enzimOS Server · tower",
            "https://tower.local",
            "https://192.168.2.20",
            "https://[fd00::20]",
            "Setup code:  1234-5678-9012",
            "0b44 95d3",
            "▀",
        ] {
            assert!(text.contains(expected), "missing {expected:?} in\n{text}");
        }
    }

    #[test]
    fn without_network_or_setup() {
        let screen = Screen {
            hostname: String::new(),
            addresses: vec![],
            setup_code: None,
            fingerprint: None,
        };
        let text = render(&screen);
        assert!(text.contains("No network connection"));
        assert!(!text.contains("Setup code") && !text.contains("▀"));
    }

    #[test]
    fn fingerprint_matches_sha256_of_der() {
        // A tiny DER blob in a PEM wrapper; the fingerprint is its SHA-256.
        let pem = "-----BEGIN CERTIFICATE-----\nAQID\n-----END CERTIFICATE-----\n";
        assert_eq!(
            fingerprint(pem).unwrap().replace(' ', ""),
            "039058c6f2c0cb492c533b0a4d14ef77cc0f78abccced5287d84a1a2011cfb81"
        );
    }

    #[test]
    fn qr_code_is_square_with_quiet_zone() {
        let code = qr("https://192.168.2.20").unwrap();
        let rows: Vec<&str> = code.lines().collect();
        let width = rows[0].chars().count();
        assert!(rows.iter().all(|r| r.chars().count() == width));
        // Two-module quiet zone, drawn light, on the left edge.
        assert!(rows.iter().all(|r| r.starts_with("██")));
    }
}
