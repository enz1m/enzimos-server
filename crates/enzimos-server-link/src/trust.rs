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
    PathBuf::from(ANCHORS).join(format!("enzimos-server-{fingerprint}.pem"))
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
            !host.is_empty()
                && host.split('.').all(|label| {
                    !label.is_empty()
                        && label.len() <= 63
                        && label
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
                })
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

/// Checks that `pem` is one CA certificate with critical name constraints
/// that permit only a server's own home-network names, `localhost` and
/// private or loopback addresses. Returns its SHA-256 fingerprint.
pub fn check(pem: &str) -> Result<String, String> {
    if pem.len() > PEM_LIMIT || pem.matches("-----BEGIN").count() != 1 {
        return Err("expected exactly one certificate".into());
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
    let mut names = 0;
    for subtree in permitted {
        match &subtree.base {
            GeneralName::DNSName(name) if dns_allowed(name) => {
                if *name != "localhost" {
                    names += 1;
                }
            }
            GeneralName::IPAddress(bytes) if ip_allowed(bytes) => {}
            other => return Err(format!("the certificate authority may vouch for {other}")),
        }
    }
    if names == 0 {
        return Err("the name constraints name no server".into());
    }
    Ok(Sha256::digest(&block.contents)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}

/// Asks for an administrator and installs the CA. Returns whether it is
/// installed now.
pub async fn install(pem: &str) -> Result<bool, String> {
    let fingerprint = check(pem)?;
    if trusted(&fingerprint) {
        return Ok(true);
    }
    helper(&["install"], Some(pem)).await?;
    Ok(trusted(&fingerprint))
}

/// Asks for an administrator and removes the CA, if it is installed.
pub async fn remove(pem: &str) -> Result<(), String> {
    let fingerprint = check(pem)?;
    if !trusted(&fingerprint) {
        return Ok(());
    }
    helper(&["remove", &fingerprint], None).await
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
        assert_eq!(check(&pem).unwrap().len(), 64);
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
