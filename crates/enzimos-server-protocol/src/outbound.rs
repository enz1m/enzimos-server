//! Shared outbound IP policy for SSRF protection across the API and system
//! services (e.g. custom-app registry downloads and notification agents).

use std::net::{IpAddr, Ipv4Addr};

/// Whether an IPv4 address is globally routable on the public internet.
pub fn is_public_v4(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    !(ip.is_private()
        || ip.is_loopback()
        || ip.is_link_local()
        || ip.is_documentation()
        || ip.is_broadcast()
        || ip.is_multicast()
        || a == 0
        || a >= 224
        || matches!(
            (a, b, c),
            (100, 64..=127, _) | (192, 0, 0) | (192, 88, 99) | (198, 18..=19, _)
        ))
}

/// Whether an IP address is globally routable on the public internet.
pub fn is_public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v) => is_public_v4(v),
        IpAddr::V6(v) => {
            if v.to_ipv4_mapped().is_some() {
                return false;
            }
            let [a, b, ..] = v.segments();
            // Global unicast only. Exclude protocol assignments, documentation
            // and transition prefixes that can encode a non-public IPv4 host.
            (0x2000..0x4000).contains(&a)
                && !(a == 0x2001 && (b <= 0x01ff || b == 0x0db8))
                && a != 0x2002
                && !(a == 0x3fff && b < 0x1000)
        }
    }
}

/// Whether an IP address is an RFC1918 IPv4 or ULA IPv6 private LAN address.
/// Explicitly excludes loopback, link-local / cloud metadata (`169.254.0.0/16`,
/// `fe80::/10`), unspecified, multicast, broadcast, and CGNAT.
pub fn is_private_lan_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v) => v.is_private(),
        IpAddr::V6(v) => {
            if let Some(v4) = v.to_ipv4_mapped() {
                return v4.is_private();
            }
            // Unique local addresses: fc00::/7
            (v.segments()[0] & 0xfe00) == 0xfc00
        }
    }
}

/// Whether an outbound connection to `ip` is permitted under the given policy.
///
/// Loopback (`127.0.0.0/8`, `::1`), link-local / cloud metadata
/// (`169.254.0.0/16`, `fe80::/10`), unspecified (`0.0.0.0/8`, `::`), multicast,
/// broadcast, and IPv4-mapped forms of blocked addresses are ALWAYS rejected,
/// even when `allow_local_network` is true.
pub fn is_allowed_outbound_ip(ip: IpAddr, allow_local_network: bool) -> bool {
    let normalized = match ip {
        IpAddr::V6(v) => v.to_ipv4_mapped().map_or(IpAddr::V6(v), IpAddr::V4),
        IpAddr::V4(v) => IpAddr::V4(v),
    };
    if is_public_ip(normalized) {
        return true;
    }
    allow_local_network && is_private_lan_ip(normalized)
}

/// Validates EVERY resolved IP address against the outbound policy and returns
/// one validated IP (preferring IPv4 over IPv6 when both are present).
/// Fails closed if the iterator is empty or if ANY resolved IP is disallowed.
pub fn choose_outbound_ip(
    mut addresses: impl Iterator<Item = IpAddr>,
    allow_local_network: bool,
) -> Result<IpAddr, &'static str> {
    let mut selected = addresses
        .next()
        .ok_or("destination could not be resolved")?;
    if !is_allowed_outbound_ip(selected, allow_local_network) {
        return Err(if allow_local_network {
            "loopback, link-local and reserved addresses are not allowed"
        } else {
            "private and local network addresses are not allowed unless local network delivery is enabled"
        });
    }
    for ip in addresses {
        if !is_allowed_outbound_ip(ip, allow_local_network) {
            return Err(if allow_local_network {
                "loopback, link-local and reserved addresses are not allowed"
            } else {
                "private and local network addresses are not allowed unless local network delivery is enabled"
            });
        }
        if ip.is_ipv4() && selected.is_ipv6() {
            selected = ip;
        }
    }
    Ok(selected)
}

/// Helper for tests and callers that parse IPv6 literals directly.
pub fn is_blocked_always(ip: IpAddr) -> bool {
    !is_allowed_outbound_ip(ip, true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    #[test]
    fn public_and_private_classification() {
        assert!(is_allowed_outbound_ip(ip("1.1.1.1"), false));
        assert!(is_allowed_outbound_ip(ip("2606:4700:4700::1111"), false));

        // Private LAN addresses require explicit opt-in.
        for lan in [
            "10.0.0.5",
            "172.16.0.10",
            "192.168.1.50",
            "fd12:3456:789a::1",
            "::ffff:192.168.1.50",
        ] {
            assert!(!is_allowed_outbound_ip(ip(lan), false), "{lan} default");
            assert!(is_allowed_outbound_ip(ip(lan), true), "{lan} opt-in");
        }

        // Loopback, link-local/metadata, unspecified, multicast, broadcast,
        // and IPv4-mapped forms are ALWAYS blocked.
        for blocked in [
            "127.0.0.1",
            "127.0.0.53",
            "::1",
            "::ffff:127.0.0.1",
            "169.254.169.254",
            "::ffff:169.254.169.254",
            "fe80::1",
            "0.0.0.0",
            "::",
            "224.0.0.1",
            "ff02::1",
            "255.255.255.255",
            "100.64.0.1",
            "2001:db8::1",
            "2002:7f00:1::1",
        ] {
            assert!(!is_allowed_outbound_ip(ip(blocked), false), "{blocked} off");
            assert!(!is_allowed_outbound_ip(ip(blocked), true), "{blocked} on");
            assert!(is_blocked_always(ip(blocked)), "{blocked}");
        }
    }

    #[test]
    fn choose_outbound_ip_fails_closed_if_any_address_is_blocked() {
        assert!(choose_outbound_ip(std::iter::empty(), false).is_err());
        assert!(choose_outbound_ip([ip("1.1.1.1"), ip("127.0.0.1")].into_iter(), true).is_err());
        assert!(
            choose_outbound_ip([ip("1.1.1.1"), ip("192.168.1.10")].into_iter(), false).is_err()
        );
        assert_eq!(
            choose_outbound_ip(
                [ip("2606:4700:4700::1111"), ip("1.1.1.1")].into_iter(),
                false
            )
            .unwrap(),
            ip("1.1.1.1")
        );
        assert_eq!(
            choose_outbound_ip([ip("192.168.1.10")].into_iter(), true).unwrap(),
            ip("192.168.1.10")
        );
    }

    #[test]
    fn ipv6_ula_boundaries() {
        use std::net::Ipv6Addr;
        assert!(is_private_lan_ip(IpAddr::V6(
            "fc00::1".parse::<Ipv6Addr>().unwrap()
        )));
        assert!(is_private_lan_ip(IpAddr::V6(
            "fdff::1".parse::<Ipv6Addr>().unwrap()
        )));
        assert!(!is_private_lan_ip(IpAddr::V6(
            "fe80::1".parse::<Ipv6Addr>().unwrap()
        )));
    }
}
