//! Trusting a paired server's certificate authority on this computer, so
//! browsers and other apps accept the server's HTTPS certificate.
//!
//! Only a CA whose X.509 name constraints limit it to the server's own
//! home-network names and to private addresses is installed: such a CA cannot
//! vouch for any website or for other devices on the network. Installing and
//! removing need an administrator; the root helper checks the CA again.

use std::net::IpAddr;
use std::path::PathBuf;

use sha2::{Digest, Sha256};
use x509_parser::extensions::{GeneralName, ParsedExtension};
use x509_parser::prelude::*;

/// Where trust anchors go; `update-ca-trust` builds the system bundle.
pub const ANCHORS: &str = "/etc/ca-certificates/trust-source/anchors";
/// The root helper, started through pkexec.
pub const HELPER: &str = "/usr/lib/enzimos-server/enzimos-server-trust";
/// A CA certificate is at most this large.
pub const PEM_LIMIT: usize = 16 * 1024;
const HOME_SUFFIXES: [&str; 4] = [".local", ".lan", ".home.arpa", ".internal"];

/// Private and loopback ranges a server's addresses can be in.
const RANGES: [(IpAddr, u8); 9] = [
    (IpAddr::V4(std::net::Ipv4Addr::new(10, 0, 0, 0)), 8),
    (IpAddr::V4(std::net::Ipv4Addr::new(172, 16, 0, 0)), 12),
    (IpAddr::V4(std::net::Ipv4Addr::new(192, 168, 0, 0)), 16),
    (IpAddr::V4(std::net::Ipv4Addr::new(100, 64, 0, 0)), 10),
    (IpAddr::V4(std::net::Ipv4Addr::new(169, 254, 0, 0)), 16),
    (IpAddr::V4(std::net::Ipv4Addr::new(127, 0, 0, 0)), 8),
    (
        IpAddr::V6(std::net::Ipv6Addr::new(0xfc00, 0, 0, 0, 0, 0, 0, 0)),
        7,
    ),
    (
        IpAddr::V6(std::net::Ipv6Addr::new(0xfe80, 0, 0, 0, 0, 0, 0, 0)),
        10,
    ),
    (IpAddr::V6(std::net::Ipv6Addr::LOCALHOST), 128),
];

/// The anchor file for a CA with SHA-256 `fingerprint`.
pub fn anchor_path(fingerprint: &str) -> PathBuf {
    PathBuf::from(ANCHORS).join(format!("enzimos-server-{fingerprint}.p11-kit"))
}

/// Whether the CA with `fingerprint` is installed.
pub fn trusted(fingerprint: &str) -> bool {
    anchor_path(fingerprint).is_file()
}

fn dns_allowed(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    if name == "localhost" {
        return true;
    }
    HOME_SUFFIXES.iter().any(|suffix| {
        name.strip_suffix(suffix).is_some_and(|host| {
            (1..=63).contains(&host.len())
                && host.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
    })
}

fn prefix(mask: &[u8]) -> Option<u8> {
    let bits: u32 = mask.iter().map(|b| b.count_ones()).sum();
    let ones = mask
        .iter()
        .flat_map(|b| (0..8).rev().map(move |i| b >> i & 1));
    // A valid mask is all ones, then all zeros.
    let mut seen_zero = false;
    for bit in ones {
        if bit == 0 {
            seen_zero = true;
        } else if seen_zero {
            return None;
        }
    }
    u8::try_from(bits).ok()
}

fn within(address: IpAddr, length: u8, range: IpAddr, range_length: u8) -> bool {
    if length < range_length {
        return false;
    }
    let (a, b): (Vec<u8>, Vec<u8>) = match (address, range) {
        (IpAddr::V4(a), IpAddr::V4(b)) => (a.octets().to_vec(), b.octets().to_vec()),
        (IpAddr::V6(a), IpAddr::V6(b)) => (a.octets().to_vec(), b.octets().to_vec()),
        _ => return false,
    };
    (0..usize::from(range_length))
        .all(|i| (a[i / 8] >> (7 - i % 8) & 1) == (b[i / 8] >> (7 - i % 8) & 1))
}

fn ip_allowed(bytes: &[u8]) -> bool {
    let (address, mask) = match bytes.len() {
        8 => {
            let a: [u8; 4] = bytes[..4].try_into().expect("four bytes");
            (IpAddr::from(a), &bytes[4..])
        }
        32 => {
            let a: [u8; 16] = bytes[..16].try_into().expect("sixteen bytes");
            (IpAddr::from(a), &bytes[16..])
        }
        _ => return false,
    };
    let Some(length) = prefix(mask) else {
        return false;
    };
    RANGES
        .iter()
        .any(|(range, range_length)| within(address, length, *range, *range_length))
}

/// A CA certificate that passed [`check`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Checked {
    /// SHA-256 of the certificate, lowercase hex.
    pub fingerprint: String,
    /// The certificate re-encoded from its DER.
    pub pem: String,
    /// The anchor as installed: the certificate, trusted as an authority,
    /// with an extended key usage stapled to its public key that limits it to
    /// server authentication (no email, no code signing).
    pub anchor: String,
    /// The server's host name, the one label its DNS subtrees share.
    pub host: String,
}

/// Checks that `pem` is exactly one CA certificate with critical name
/// constraints that permit only one server's own home-network names
/// (`HOST.local`, `HOST.lan`, …), `localhost` and private or loopback
/// addresses.
pub fn check(pem: &str) -> Result<Checked, String> {
    let trimmed = pem.trim();
    if pem.len() > PEM_LIMIT
        || pem.matches("-----BEGIN").count() != 1
        || !trimmed.starts_with("-----BEGIN CERTIFICATE-----")
        || !trimmed.ends_with("-----END CERTIFICATE-----")
    {
        return Err("expected exactly one certificate and nothing else".into());
    }
    let (_, block) = parse_x509_pem(pem.as_bytes()).map_err(|e| format!("certificate: {e}"))?;
    if block.label != "CERTIFICATE" {
        return Err("expected a certificate".into());
    }
    let cert = block
        .parse_x509()
        .map_err(|e| format!("certificate: {e}"))?;
    if !cert.is_ca() {
        return Err("not a certificate authority".into());
    }
    let extension = cert
        .extensions()
        .iter()
        .find(|e| matches!(e.parsed_extension(), ParsedExtension::NameConstraints(_)))
        .ok_or("the certificate authority has no name constraints")?;
    if !extension.critical {
        return Err("the name constraints are not marked critical".into());
    }
    let ParsedExtension::NameConstraints(constraints) = extension.parsed_extension() else {
        return Err("the name constraints could not be read".into());
    };
    let permitted = constraints
        .permitted_subtrees
        .as_ref()
        .filter(|p| !p.is_empty())
        .ok_or("the name constraints permit nothing specific")?;
    let mut host: Option<String> = None;
    for subtree in permitted {
        match &subtree.base {
            GeneralName::DNSName(name) if name.eq_ignore_ascii_case("localhost") => {}
            GeneralName::DNSName(name) if dns_allowed(name) => {
                let label = name
                    .split('.')
                    .next()
                    .unwrap_or_default()
                    .to_ascii_lowercase();
                // One server: every name shares the same host label.
                if host.as_ref().is_some_and(|h| *h != label) {
                    return Err(format!("the certificate authority may vouch for {name}"));
                }
                host = Some(label);
            }
            GeneralName::IPAddress(bytes) if ip_allowed(bytes) => {}
            other => return Err(format!("the certificate authority may vouch for {other}")),
        }
    }
    let host = host.ok_or("the name constraints name no server")?;
    let body = data_encoding::BASE64.encode(&block.contents);
    let mut canonical = String::from("-----BEGIN CERTIFICATE-----\n");
    for line in body.as_bytes().chunks(64) {
        canonical.push_str(std::str::from_utf8(line).expect("base64 is ASCII"));
        canonical.push('\n');
    }
    canonical.push_str("-----END CERTIFICATE-----\n");
    let anchor = anchor(&host, &canonical, cert.public_key().raw);
    Ok(Checked {
        fingerprint: Sha256::digest(&block.contents)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect(),
        pem: canonical,
        anchor,
        host,
    })
}

/// `Extension { extnID id-ce-extKeyUsage, extnValue { id-kp-serverAuth } }`.
const SERVER_AUTH_ONLY: [u8; 21] = [
    0x30, 0x13, 0x06, 0x03, 0x55, 0x1d, 0x25, 0x04, 0x0c, 0x30, 0x0a, 0x06, 0x08, 0x2b, 0x06, 0x01,
    0x05, 0x05, 0x07, 0x03, 0x01,
];

fn pem_block(label: &str, der: &[u8]) -> String {
    let body = data_encoding::BASE64.encode(der);
    let mut out = format!("-----BEGIN {label}-----\n");
    for line in body.as_bytes().chunks(64) {
        out.push_str(std::str::from_utf8(line).expect("base64 is ASCII"));
        out.push('\n');
    }
    out.push_str(&format!("-----END {label}-----\n"));
    out
}

/// The p11-kit object file for the anchor; `host` is a checked label.
fn anchor(host: &str, certificate: &str, public_key_info: &[u8]) -> String {
    let value: String = SERVER_AUTH_ONLY
        .iter()
        .map(|b| format!("%{b:02x}"))
        .collect();
    format!(
        "[p11-kit-object-v1]\nclass: certificate\nlabel: \"enzimOS Server {host}\"\ntrusted: true\n\
         certificate-category: authority\n{certificate}\n\
         [p11-kit-object-v1]\nclass: x-certificate-extension\nlabel: \"enzimOS Server {host}\"\n\
         object-id: 2.5.29.37\nvalue: \"{value}\"\n{}",
        pem_block("PUBLIC KEY", public_key_info)
    )
}

/// Whether `host`, the address a computer paired with, belongs to the
/// server `checked` names: an address, or a name with its host label.
pub fn names_host(checked: &Checked, host: &str) -> bool {
    host.parse::<IpAddr>().is_ok()
        || host
            .split('.')
            .next()
            .is_some_and(|label| label.eq_ignore_ascii_case(&checked.host))
}

/// Asks for an administrator and installs the CA of the server at `host`.
/// Returns whether it is installed now.
pub async fn install(pem: &str, host: &str) -> Result<bool, String> {
    let checked = check(pem)?;
    if !names_host(&checked, host) {
        return Err(format!("the certificate authority is not for {host}"));
    }
    if trusted(&checked.fingerprint) {
        return Ok(true);
    }
    helper(&["install"], Some(&checked.pem)).await?;
    Ok(trusted(&checked.fingerprint))
}

/// Removes the CA, if it is installed. A CA that fails [`check`] was never
/// installed by this program.
pub async fn remove(pem: &str) -> Result<(), String> {
    let Ok(checked) = check(pem) else {
        return Ok(());
    };
    if !trusted(&checked.fingerprint) {
        return Ok(());
    }
    helper(&["remove", &checked.fingerprint], None).await
}

async fn helper(args: &[&str], input: Option<&str>) -> Result<(), String> {
    use tokio::io::AsyncWriteExt;
    let mut child = tokio::process::Command::new("/usr/bin/pkexec")
        .arg(HELPER)
        .args(args)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| format!("pkexec: {e}"))?;
    if let Some(mut stdin) = child.stdin.take()
        && let Some(input) = input
    {
        stdin
            .write_all(input.as_bytes())
            .await
            .map_err(|e| e.to_string())?;
    }
    let output = child.wait_with_output().await.map_err(|e| e.to_string())?;
    if output.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&output.stderr).trim().to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rcgen::{
        BasicConstraints, CertificateParams, CidrSubnet, GeneralSubtree, IsCa, KeyPair,
        NameConstraints,
    };

    fn ca(constraints: Option<Vec<GeneralSubtree>>) -> String {
        let mut params = CertificateParams::default();
        params.is_ca = IsCa::Ca(BasicConstraints::Constrained(0));
        params.name_constraints = constraints.map(|permitted| NameConstraints {
            permitted_subtrees: permitted,
            excluded_subtrees: vec![],
        });
        params
            .self_signed(&KeyPair::generate().unwrap())
            .unwrap()
            .pem()
    }

    fn own() -> Vec<GeneralSubtree> {
        vec![
            GeneralSubtree::DnsName("localhost".into()),
            GeneralSubtree::DnsName("tower.local".into()),
            GeneralSubtree::DnsName("tower.home.arpa".into()),
            GeneralSubtree::IpAddress(CidrSubnet::from_v4_prefix([192, 168, 0, 0], 16)),
            GeneralSubtree::IpAddress(CidrSubnet::from_v4_prefix([127, 0, 0, 0], 8)),
            GeneralSubtree::IpAddress(CidrSubnet::from_v6_prefix(
                [0xfc, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
                7,
            )),
        ]
    }

    #[test]
    fn a_ca_limited_to_the_server_is_accepted() {
        let pem = ca(Some(own()));
        let checked = check(&pem).unwrap();
        assert_eq!(checked.fingerprint.len(), 64);
        assert_eq!(checked.host, "tower");
        assert!(names_host(&checked, "tower.local"));
        assert!(names_host(&checked, "192.168.2.20"));
        assert!(!names_host(&checked, "nas.local"));
        // Only the certificate is installed, re-encoded from its DER.
        assert_eq!(
            check(&checked.pem).unwrap().fingerprint,
            checked.fingerprint
        );
    }

    #[test]
    fn a_ca_without_constraints_is_refused() {
        assert!(check(&ca(None)).is_err());
    }

    #[test]
    fn a_ca_that_could_vouch_for_others_is_refused() {
        for broad in [
            GeneralSubtree::DnsName("local".into()),
            GeneralSubtree::DnsName("example.com".into()),
            GeneralSubtree::DnsName("tower".into()),
            GeneralSubtree::DnsName(".local".into()),
            GeneralSubtree::DnsName("nas.local".into()),
            GeneralSubtree::DnsName("printer.tower.local".into()),
            GeneralSubtree::IpAddress(CidrSubnet::from_v4_prefix([8, 8, 8, 0], 24)),
            GeneralSubtree::IpAddress(CidrSubnet::from_v4_prefix([0, 0, 0, 0], 0)),
            GeneralSubtree::IpAddress(CidrSubnet::from_v4_prefix([192, 0, 0, 0], 8)),
            GeneralSubtree::Rfc822Name("example.com".into()),
        ] {
            let mut subtrees = own();
            subtrees.push(broad.clone());
            assert!(check(&ca(Some(subtrees))).is_err(), "{broad:?}");
        }
        // Addresses alone name no server.
        assert!(
            check(&ca(Some(vec![GeneralSubtree::IpAddress(
                CidrSubnet::from_v4_prefix([10, 0, 0, 0], 8)
            )])))
            .is_err()
        );
    }

    #[test]
    fn nothing_but_the_certificate_is_accepted() {
        let pem = ca(Some(own()));
        // Anything before or after the block could be read by the trust
        // store in another format.
        for wrapped in [
            format!("[p11-kit-object-v1]\nclass: certificate\n{pem}"),
            format!("{pem}trusted: true\n"),
        ] {
            assert!(check(&wrapped).is_err());
        }
        assert!(check(&format!("\n{pem}\n")).is_ok());
    }

    #[test]
    fn only_one_certificate_authority_at_a_time() {
        let pem = format!("{}{}", ca(Some(own())), ca(Some(own())));
        assert!(check(&pem).is_err());
        let leaf = CertificateParams::new(vec!["tower.local".into()])
            .unwrap()
            .self_signed(&KeyPair::generate().unwrap())
            .unwrap()
            .pem();
        assert!(check(&leaf).is_err());
    }
}
