//! The server's private certificate authority and its HTTPS certificate.
//!
//! Each server creates its own CA on first start. Paired devices pin the CA
//! by its SHA-256 fingerprint, and a browser can install it. The CA carries
//! name constraints, so even an installed CA can only vouch for this server's
//! own names and for private network addresses, never for other websites.
//!
//! The HTTPS certificate is short-lived. [`Pki::ensure_current`] renews it
//! before it expires or when the server's names or addresses change; the CA
//! stays the same, so pinned devices keep trusting the server.

use std::net::IpAddr;
use std::path::{Path, PathBuf};

use rcgen::{
    BasicConstraints, CertificateParams, CidrSubnet, DistinguishedName, DnType,
    ExtendedKeyUsagePurpose, GeneralSubtree, IsCa, Issuer, KeyPair, KeyUsagePurpose,
    NameConstraints, PKCS_ECDSA_P256_SHA256, SanType,
};
use sha2::{Digest, Sha256};
use time::{Duration, OffsetDateTime};

use crate::error::{Error, Result};

/// The HTTPS certificate's lifetime.
pub const LEAF_DAYS: i64 = 90;
/// Renew the HTTPS certificate when fewer days than this remain.
pub const RENEW_DAYS: i64 = 30;
const CA_YEARS: i64 = 20;
/// DNS suffixes home networks use. The CA may vouch for the hostname it was
/// created with under each of these, and for `localhost`.
const HOME_SUFFIXES: [&str; 4] = ["local", "lan", "home.arpa", "internal"];

const CA_CERT: &str = "ca.pem";
const CA_KEY: &str = "ca.key";
const LEAF_CHAIN: &str = "server.pem";
const LEAF_KEY: &str = "server.key";
/// Apps' own names (`SERVER-APP.local`) lie outside the server CA's
/// constraints, so a separate authority limited to `.local` signs them. It is
/// never installed on computers automatically.
const APPS_CA_CERT: &str = "apps-ca.pem";
const APPS_CA_KEY: &str = "apps-ca.key";
const DEVICE_CA_CERT: &str = "device-ca.pem";
const DEVICE_CA_KEY: &str = "device-ca.key";
/// Device certificates last long; removing the device revokes them at once.
const DEVICE_YEARS: i64 = 10;

/// Address ranges a home server can have: loopback, private IPv4, link-local
/// and unique-local IPv6. The CA may vouch for addresses in these only.
fn private_ranges() -> Vec<CidrSubnet> {
    vec![
        CidrSubnet::from_v4_prefix([127, 0, 0, 0], 8),
        CidrSubnet::from_v4_prefix([10, 0, 0, 0], 8),
        CidrSubnet::from_v4_prefix([172, 16, 0, 0], 12),
        CidrSubnet::from_v4_prefix([192, 168, 0, 0], 16),
        CidrSubnet::from_v4_prefix([100, 64, 0, 0], 10),
        CidrSubnet::from_v4_prefix([169, 254, 0, 0], 16),
        CidrSubnet::from_v6_prefix(std::net::Ipv6Addr::LOCALHOST.octets(), 128),
        CidrSubnet::from_v6_prefix([0xfc, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0], 7),
        CidrSubnet::from_v6_prefix([0xfe, 0x80, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0], 10),
    ]
}

/// True for addresses the CA may vouch for.
pub fn is_private(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || (o[0] == 100 && (o[1] & 0xc0) == 64)
        }
        IpAddr::V6(v6) => {
            let seg = v6.segments()[0];
            v6.is_loopback() || (seg & 0xfe00) == 0xfc00 || (seg & 0xffc0) == 0xfe80
        }
    }
}

/// The names and addresses the HTTPS certificate covers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Identity {
    pub hostname: String,
    pub addresses: Vec<IpAddr>,
}

pub(crate) fn leaf_names(
    cert: &x509_parser::certificate::X509Certificate<'_>,
) -> (Vec<String>, Vec<IpAddr>) {
    let Ok(Some(san)) = cert.subject_alternative_name() else {
        return Default::default();
    };
    let mut dns = Vec::new();
    let mut ips = Vec::new();
    for name in &san.value.general_names {
        match name {
            x509_parser::extensions::GeneralName::DNSName(n) => dns.push(n.to_string()),
            x509_parser::extensions::GeneralName::IPAddress(bytes) => match bytes.len() {
                4 => ips.push(IpAddr::from(
                    <[u8; 4]>::try_from(*bytes).unwrap_or_default(),
                )),
                16 => ips.push(IpAddr::from(
                    <[u8; 16]>::try_from(*bytes).unwrap_or_default(),
                )),
                _ => {}
            },
            _ => {}
        }
    }
    (dns, ips)
}

impl Identity {
    /// This machine's hostname and its private, non-link-local addresses.
    pub fn current() -> Self {
        let hostname = std::fs::read_to_string("/proc/sys/kernel/hostname")
            .map(|h| h.trim().to_ascii_lowercase())
            .ok()
            .filter(|h| !h.is_empty())
            .unwrap_or_else(|| "enzimos-server".into());
        let mut addresses: Vec<IpAddr> = if_addrs::get_if_addrs()
            .unwrap_or_default()
            .into_iter()
            .filter(|i| !is_virtual_bridge(&i.name))
            .map(|i| i.ip())
            .filter(|ip| is_private(*ip) && !ip.is_loopback() && !is_link_local(*ip))
            .collect();
        addresses.sort();
        addresses.dedup();
        Self {
            hostname,
            addresses,
        }
    }

    /// Every name the HTTPS certificate could carry: the bare hostname and the
    /// hostname under each home-network suffix.
    fn candidate_names(&self) -> Vec<String> {
        let mut names = vec![self.hostname.clone(), "localhost".to_owned()];
        names.extend(
            HOME_SUFFIXES
                .iter()
                .map(|suffix| format!("{}.{suffix}", self.hostname)),
        );
        names.sort();
        names.dedup();
        names
    }

    /// The candidate names the CA's name constraints allow, and the names
    /// the CA was made for, which a renamed server keeps.
    fn dns_names(&self, permitted: &[String]) -> Vec<String> {
        let mut names: Vec<String> = self
            .candidate_names()
            .into_iter()
            .filter(|name| {
                permitted
                    .iter()
                    .any(|p| name == p || name.ends_with(&format!(".{p}")))
            })
            .chain(permitted.iter().cloned())
            .collect();
        names.sort();
        names.dedup();
        names
    }

    fn all_addresses(&self) -> Vec<IpAddr> {
        let mut all = self.addresses.clone();
        all.push(IpAddr::from([127, 0, 0, 1]));
        all.push(IpAddr::from(std::net::Ipv6Addr::LOCALHOST));
        all.sort();
        all.dedup();
        all
    }
}

/// Container and virtual machine bridges come and go with apps; their
/// addresses are not ways to reach the server.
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

/// The certificate files in a private directory.
pub struct Pki {
    dir: PathBuf,
}

/// What [`Pki::ensure_current`] did.
#[derive(Debug, PartialEq, Eq)]
pub enum Renewal {
    Unchanged,
    Issued,
}

fn io_error(path: &Path, e: impl std::fmt::Display) -> Error {
    Error::internal(format_args!("{}: {e}", path.display()))
}

fn tls_error(e: impl std::fmt::Display) -> Error {
    Error::internal(format_args!("certificate: {e}"))
}

impl Pki {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }

    /// The CA certificate in PEM.
    pub fn ca_pem(&self) -> Result<String> {
        let path = self.path(CA_CERT);
        std::fs::read_to_string(&path).map_err(|e| io_error(&path, e))
    }

    /// The SHA-256 fingerprint of the CA certificate, as lowercase hex.
    pub fn ca_fingerprint(&self) -> Result<String> {
        let pem = self.ca_pem()?;
        let (_, parsed) = x509_parser::pem::parse_x509_pem(pem.as_bytes()).map_err(tls_error)?;
        Ok(hex(&Sha256::digest(&parsed.contents)))
    }

    /// The DNS subtrees the CA's name constraints permit.
    fn ca_permitted_dns(&self) -> Result<Vec<String>> {
        let pem = self.ca_pem()?;
        let (_, pem) = x509_parser::pem::parse_x509_pem(pem.as_bytes()).map_err(tls_error)?;
        let cert = pem.parse_x509().map_err(tls_error)?;
        let constraints = cert
            .name_constraints()
            .map_err(tls_error)?
            .ok_or_else(|| tls_error("CA has no name constraints"))?;
        Ok(constraints
            .value
            .permitted_subtrees
            .iter()
            .flatten()
            .filter_map(|s| match &s.base {
                x509_parser::extensions::GeneralName::DNSName(n) => Some(n.to_string()),
                _ => None,
            })
            .collect())
    }

    /// The HTTPS certificate chain and key in PEM.
    pub fn leaf_pem(&self) -> Result<(Vec<u8>, Vec<u8>)> {
        let read = |name| {
            let path = self.path(name);
            std::fs::read(&path).map_err(|e| io_error(&path, e))
        };
        Ok((read(LEAF_CHAIN)?, read(LEAF_KEY)?))
    }

    /// Creates the CA if missing, then issues a new HTTPS certificate if the
    /// current one is missing, expires within [`RENEW_DAYS`] or does not cover
    /// `identity`.
    pub fn ensure_current(&self, identity: &Identity, now: OffsetDateTime) -> Result<Renewal> {
        create_private_dir(&self.dir)?;
        if !self.path(CA_CERT).exists() || !self.path(CA_KEY).exists() {
            self.create_ca(identity, now)?;
        }
        let permitted = self.ca_permitted_dns()?;
        let names = identity.dns_names(&permitted);
        if self.leaf_is_current(&names, identity, now) {
            return Ok(Renewal::Unchanged);
        }
        self.issue_leaf(&names, identity, now)?;
        Ok(Renewal::Issued)
    }

    pub fn pending_name(&self) -> Result<Option<String>> {
        let path = self.path("rename.pending");
        match std::fs::read_to_string(&path) {
            Ok(name) => Ok(Some(name)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(io_error(&path, e)),
        }
    }

    /// The pending marker is published only after the entire next generation
    /// is durable. A retry copies the same keys, even after a partial publish.
    pub fn stage_name(&self, identity: &Identity, now: OffsetDateTime) -> Result<()> {
        if let Some(name) = self.pending_name()? {
            return if name == identity.hostname {
                Ok(())
            } else {
                Err(tls_error("another rename is pending"))
            };
        }
        let next = Self::new(self.path("rename-stage"));
        create_private_dir(&next.dir)?;
        if self
            .ca_permitted_dns()?
            .contains(&format!("{}.local", identity.hostname))
        {
            for name in [CA_KEY, CA_CERT] {
                self.copy_to(name, &next.path(name))?;
            }
        } else {
            for name in [CA_KEY, CA_CERT] {
                self.copy_to(name, &self.path(&format!("previous-{name}")))?;
            }
            next.create_ca(identity, now)?;
        }
        let names = identity.dns_names(&next.ca_permitted_dns()?);
        next.issue_leaf(&names, identity, now)?;
        write_atomic(
            &self.path("rename.pending"),
            identity.hostname.as_bytes(),
            0o600,
        )
    }

    fn copy_to(&self, name: &str, to: &Path) -> Result<()> {
        let src = self.path(name);
        let data = std::fs::read(&src).map_err(|e| io_error(&src, e))?;
        write_atomic(
            to,
            &data,
            if matches!(name, CA_KEY | LEAF_KEY) {
                0o600
            } else {
                0o644
            },
        )
    }
    pub fn publish_name(&self, name: &str) -> Result<()> {
        let next = Self::new(self.path("rename-stage"));
        if self.pending_name()?.as_deref() != Some(name)
            || !next.ca_permitted_dns()?.contains(&format!("{name}.local"))
        {
            return Err(tls_error("rename stage mismatch"));
        }
        for part in [CA_KEY, CA_CERT, LEAF_KEY, LEAF_CHAIN] {
            next.copy_to(part, &self.path(part))?;
        }
        Ok(())
    }
    pub fn finish_name(&self) -> Result<()> {
        std::fs::remove_file(self.path("rename.pending"))
            .and_then(|_| std::fs::File::open(&self.dir)?.sync_all())
            .map_err(|e| io_error(&self.dir, e))
    }
    pub fn rename(&self, identity: &Identity, now: OffsetDateTime) -> Result<()> {
        self.stage_name(identity, now)?;
        self.publish_name(&identity.hostname)?;
        self.finish_name()
    }

    /// Creates the authority that signs device certificates, if missing. It is
    /// separate from the server's CA: it vouches for paired devices only, and
    /// only to this server.
    pub fn ensure_device_ca(&self, identity: &Identity, now: OffsetDateTime) -> Result<()> {
        create_private_dir(&self.dir)?;
        if self.path(DEVICE_CA_CERT).exists() && self.path(DEVICE_CA_KEY).exists() {
            return Ok(());
        }
        let key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256).map_err(tls_error)?;
        let mut params = CertificateParams::default();
        let mut dn = DistinguishedName::new();
        dn.push(DnType::OrganizationName, "enzimOS Server");
        dn.push(
            DnType::CommonName,
            format!("enzimOS Server devices of {}", identity.hostname),
        );
        params.distinguished_name = dn;
        params.is_ca = IsCa::Ca(BasicConstraints::Constrained(0));
        params.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
        params.not_before = now - Duration::hours(1);
        params.not_after = now + Duration::days(365 * CA_YEARS);
        params.serial_number = Some(crate::random::bytes::<16>().to_vec().into());
        let cert = params.self_signed(&key).map_err(tls_error)?;
        write_atomic(
            &self.path(DEVICE_CA_KEY),
            key.serialize_pem().as_bytes(),
            0o600,
        )?;
        write_atomic(&self.path(DEVICE_CA_CERT), cert.pem().as_bytes(), 0o644)
    }

    /// The device authority's certificate in DER, for verifying devices.
    pub fn device_ca_der(&self) -> Result<Vec<u8>> {
        let path = self.path(DEVICE_CA_CERT);
        let pem = std::fs::read(&path).map_err(|e| io_error(&path, e))?;
        let (_, parsed) = x509_parser::pem::parse_x509_pem(&pem).map_err(tls_error)?;
        Ok(parsed.contents)
    }

    /// Signs a device's certificate request. Only the request's key is used:
    /// the certificate names the device by `device_id` and allows client
    /// authentication and nothing else. Returns the PEM and the SHA-256 of
    /// the DER, which identifies the device.
    pub fn issue_device(
        &self,
        request_pem: &str,
        device_id: &str,
        now: OffsetDateTime,
    ) -> Result<(String, [u8; 32])> {
        let mut request = rcgen::CertificateSigningRequestParams::from_pem(request_pem)
            .map_err(|e| Error::bad_request("bad-request", format!("certificate request: {e}")))?;
        let key_path = self.path(DEVICE_CA_KEY);
        let key_pem = std::fs::read_to_string(&key_path).map_err(|e| io_error(&key_path, e))?;
        let key = KeyPair::from_pem(&key_pem).map_err(tls_error)?;
        let cert_path = self.path(DEVICE_CA_CERT);
        let ca_pem = std::fs::read_to_string(&cert_path).map_err(|e| io_error(&cert_path, e))?;
        let issuer = Issuer::from_ca_cert_pem(&ca_pem, &key).map_err(tls_error)?;
        let mut params = CertificateParams::default();
        let mut dn = DistinguishedName::new();
        dn.push(DnType::CommonName, device_id);
        params.distinguished_name = dn;
        params.not_before = now - Duration::hours(1);
        params.not_after = now + Duration::days(365 * DEVICE_YEARS);
        params.is_ca = IsCa::ExplicitNoCa;
        params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
        params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ClientAuth];
        params.use_authority_key_identifier_extension = true;
        params.serial_number = Some(crate::random::bytes::<16>().to_vec().into());
        request.params = params;
        let cert = request.signed_by(&issuer).map_err(tls_error)?;
        Ok((cert.pem(), Sha256::digest(cert.der()).into()))
    }

    /// The apps' authority in PEM, created if missing.
    pub fn apps_ca_pem(&self, now: OffsetDateTime) -> Result<String> {
        create_private_dir(&self.dir)?;
        if !self.path(APPS_CA_CERT).exists() || !self.path(APPS_CA_KEY).exists() {
            let key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256).map_err(tls_error)?;
            let mut params = CertificateParams::default();
            let mut dn = DistinguishedName::new();
            dn.push(DnType::OrganizationName, "enzimOS Server");
            dn.push(DnType::CommonName, "enzimOS Server apps");
            params.distinguished_name = dn;
            params.is_ca = IsCa::Ca(BasicConstraints::Constrained(0));
            params.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
            params.not_before = now - Duration::hours(1);
            params.not_after = now + Duration::days(365 * CA_YEARS);
            params.serial_number = Some(crate::random::bytes::<16>().to_vec().into());
            params.name_constraints = Some(NameConstraints {
                permitted_subtrees: vec![GeneralSubtree::DnsName("local".into())],
                excluded_subtrees: vec![],
            });
            let cert = params.self_signed(&key).map_err(tls_error)?;
            write_atomic(
                &self.path(APPS_CA_KEY),
                key.serialize_pem().as_bytes(),
                0o600,
            )?;
            write_atomic(&self.path(APPS_CA_CERT), cert.pem().as_bytes(), 0o644)?;
        }
        let path = self.path(APPS_CA_CERT);
        std::fs::read_to_string(&path).map_err(|e| io_error(&path, e))
    }

    /// A certificate from the apps' authority for exactly `names`, kept in
    /// memory: apps' HTTPS names. Returns the chain and key in PEM.
    pub fn issue_names(&self, names: &[String], now: OffsetDateTime) -> Result<(Vec<u8>, Vec<u8>)> {
        let ca_pem = self.apps_ca_pem(now)?;
        let ca_key_path = self.path(APPS_CA_KEY);
        let ca_key_pem =
            std::fs::read_to_string(&ca_key_path).map_err(|e| io_error(&ca_key_path, e))?;
        let ca_key = KeyPair::from_pem(&ca_key_pem).map_err(tls_error)?;
        let issuer = Issuer::from_ca_cert_pem(&ca_pem, &ca_key).map_err(tls_error)?;
        let mut params = CertificateParams::default();
        let mut dn = DistinguishedName::new();
        dn.push(
            DnType::CommonName,
            names.first().cloned().unwrap_or_default(),
        );
        params.distinguished_name = dn;
        params.subject_alt_names = names
            .iter()
            .filter_map(|n| n.clone().try_into().ok().map(SanType::DnsName))
            .collect();
        params.not_before = now - Duration::hours(1);
        params.not_after = now + Duration::days(LEAF_DAYS);
        params.is_ca = IsCa::ExplicitNoCa;
        params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
        params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
        params.use_authority_key_identifier_extension = true;
        params.serial_number = Some(crate::random::bytes::<16>().to_vec().into());
        let key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256).map_err(tls_error)?;
        let cert = params.signed_by(&key, &issuer).map_err(tls_error)?;
        Ok((
            format!("{}{}", cert.pem(), ca_pem).into_bytes(),
            key.serialize_pem().into_bytes(),
        ))
    }

    fn create_ca(&self, identity: &Identity, now: OffsetDateTime) -> Result<()> {
        let key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256).map_err(tls_error)?;
        let cert = ca_params(identity, now)
            .self_signed(&key)
            .map_err(tls_error)?;
        // Key first: a CA certificate without its key would be unusable.
        write_atomic(&self.path(CA_KEY), key.serialize_pem().as_bytes(), 0o600)?;
        write_atomic(&self.path(CA_CERT), cert.pem().as_bytes(), 0o644)
    }

    fn leaf_is_current(&self, names: &[String], identity: &Identity, now: OffsetDateTime) -> bool {
        // Read directly: a missing certificate is expected on first start and
        // is not an error worth logging.
        let Ok(chain) = std::fs::read(self.path(LEAF_CHAIN)) else {
            return false;
        };
        if !self.path(LEAF_KEY).exists() {
            return false;
        }
        let Ok((_, pem)) = x509_parser::pem::parse_x509_pem(&chain) else {
            return false;
        };
        let Ok(cert) = pem.parse_x509() else {
            return false;
        };
        let not_after = cert.validity().not_after.to_datetime();
        if not_after - now < Duration::days(RENEW_DAYS) {
            return false;
        }
        let (mut dns, mut ips) = leaf_names(&cert);
        ips.sort();
        dns.sort();
        dns == names && ips == identity.all_addresses()
    }

    fn issue_leaf(&self, names: &[String], identity: &Identity, now: OffsetDateTime) -> Result<()> {
        let ca_key_path = self.path(CA_KEY);
        let ca_key_pem =
            std::fs::read_to_string(&ca_key_path).map_err(|e| io_error(&ca_key_path, e))?;
        let ca_key = KeyPair::from_pem(&ca_key_pem).map_err(tls_error)?;
        let ca_pem = self.ca_pem()?;
        let issuer = Issuer::from_ca_cert_pem(&ca_pem, &ca_key).map_err(tls_error)?;

        let mut params = CertificateParams::default();
        let mut dn = DistinguishedName::new();
        dn.push(DnType::CommonName, identity.hostname.clone());
        params.distinguished_name = dn;
        params.subject_alt_names = names
            .iter()
            .filter_map(|n| n.clone().try_into().ok().map(SanType::DnsName))
            .chain(identity.all_addresses().into_iter().map(SanType::IpAddress))
            .collect();
        params.not_before = now - Duration::hours(1);
        params.not_after = now + Duration::days(LEAF_DAYS);
        params.is_ca = IsCa::ExplicitNoCa;
        params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
        params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
        params.use_authority_key_identifier_extension = true;
        params.serial_number = Some(crate::random::bytes::<16>().to_vec().into());

        let key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256).map_err(tls_error)?;
        let cert = params.signed_by(&key, &issuer).map_err(tls_error)?;
        write_atomic(&self.path(LEAF_KEY), key.serialize_pem().as_bytes(), 0o600)?;
        write_atomic(
            &self.path(LEAF_CHAIN),
            format!("{}{}", cert.pem(), ca_pem).as_bytes(),
            0o644,
        )
    }
}

fn ca_params(identity: &Identity, now: OffsetDateTime) -> CertificateParams {
    let mut params = CertificateParams::default();
    let mut dn = DistinguishedName::new();
    dn.push(DnType::OrganizationName, "enzimOS Server");
    dn.push(
        DnType::CommonName,
        format!("enzimOS Server CA for {}", identity.hostname),
    );
    params.distinguished_name = dn;
    params.is_ca = IsCa::Ca(BasicConstraints::Constrained(0));
    params.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
    params.not_before = now - Duration::hours(1);
    params.not_after = now + Duration::days(365 * CA_YEARS);
    params.serial_number = Some(crate::random::bytes::<16>().to_vec().into());
    let mut permitted: Vec<GeneralSubtree> = ca_dns_subtrees(&identity.hostname)
        .into_iter()
        .map(GeneralSubtree::DnsName)
        .collect();
    permitted.extend(private_ranges().into_iter().map(GeneralSubtree::IpAddress));
    params.name_constraints = Some(NameConstraints {
        permitted_subtrees: permitted,
        excluded_subtrees: vec![],
    });
    params
}

/// The server's own names under each home-network suffix, and `localhost`
/// for its own console. A computer that trusts the CA trusts it for these
/// names and private addresses only, not for other devices on the network.
fn ca_dns_subtrees(hostname: &str) -> Vec<String> {
    let mut names = vec!["localhost".to_owned()];
    names.extend(HOME_SUFFIXES.iter().map(|s| format!("{hostname}.{s}")));
    names
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn create_private_dir(dir: &Path) -> Result<()> {
    std::fs::create_dir_all(dir).map_err(|e| io_error(dir, e))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
            .map_err(|e| io_error(dir, e))?;
    }
    Ok(())
}

/// Writes through a temporary file and renames it into place, so a crash
/// never leaves a half-written certificate or key.
pub(crate) fn write_atomic(path: &Path, contents: &[u8], mode: u32) -> Result<()> {
    use std::io::Write;
    let tmp = path.with_extension("tmp");
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(mode);
    }
    #[cfg(not(unix))]
    let _ = mode;
    let mut file = options.open(&tmp).map_err(|e| io_error(&tmp, e))?;
    file.write_all(contents).map_err(|e| io_error(&tmp, e))?;
    file.sync_all().map_err(|e| io_error(&tmp, e))?;
    drop(file);
    std::fs::rename(&tmp, path).map_err(|e| io_error(path, e))?;
    if let Some(parent) = path.parent() {
        std::fs::File::open(parent)
            .and_then(|f| f.sync_all())
            .map_err(|e| io_error(parent, e))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bridges_are_not_server_addresses() {
        for name in ["docker0", "br-5f2a", "veth12ab", "virbr0", "podman1"] {
            assert!(is_virtual_bridge(name), "{name}");
        }
        for name in ["eth0", "enp3s0", "wlan0", "bond0", "wg0"] {
            assert!(!is_virtual_bridge(name), "{name}");
        }
    }

    #[test]
    fn private_address_ranges() {
        for ip in [
            "127.0.0.1",
            "10.1.2.3",
            "172.20.0.1",
            "192.168.2.20",
            "100.100.1.1",
            "::1",
            "fd00::1",
            "fe80::1",
        ] {
            assert!(is_private(ip.parse().unwrap()), "{ip}");
        }
        for ip in ["8.8.8.8", "172.32.0.1", "2001:db8::1", "100.128.0.1"] {
            assert!(!is_private(ip.parse().unwrap()), "{ip}");
        }
    }
}
