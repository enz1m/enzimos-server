//! Where to connect for a server's name.
//!
//! The system resolver's order is not usable as it is. For `NAME.local`,
//! nss-mdns can answer an IPv6 link-local address first, and only some
//! interfaces carry the network interface such an address belongs to; without
//! it the address cannot be connected to. So the addresses are filtered and
//! ordered here: IPv4 first, then routable IPv6, then link-local IPv6 only
//! with its interface.
//!
//! A `.local` name the system cannot resolve (a server has no nss-mdns, a
//! sandbox can keep avahi out) is asked for over mDNS directly, which reports
//! the interface of each address.

use std::collections::HashSet;
use std::net::{IpAddr, SocketAddr, SocketAddrV6};
use std::time::Duration;

const MDNS_WAIT: Duration = Duration::from_secs(3);

/// The addresses to try for `host`, best first. Empty when it cannot be
/// resolved.
pub async fn addresses(host: &str, port: u16) -> Vec<SocketAddr> {
    if let Ok(ip) = host.parse::<IpAddr>() {
        return vec![SocketAddr::new(ip, port)];
    }
    let mut found: Vec<SocketAddr> = match tokio::net::lookup_host((host, port)).await {
        Ok(addresses) => addresses.collect(),
        Err(_) => Vec::new(),
    };
    if is_mdns_name(host) && usable(&found).is_empty() {
        found.extend(avahi_resolve(host, port).await);
    }
    if is_mdns_name(host) && usable(&found).is_empty() {
        found.extend(mdns(host, port).await);
    }
    usable(&found)
}

/// Whether `host` is resolved by multicast DNS.
pub fn is_mdns_name(host: &str) -> bool {
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    host.ends_with(".local") && host.len() > ".local".len()
}

fn is_link_local(address: &SocketAddr) -> bool {
    match address {
        SocketAddr::V6(v6) => v6.ip().segments()[0] & 0xffc0 == 0xfe80,
        SocketAddr::V4(_) => false,
    }
}

/// Drops duplicates, unspecified addresses and link-local IPv6 addresses
/// without an interface, then orders IPv4, routable IPv6, link-local IPv6.
/// Within each group the resolver's order is kept.
fn usable(found: &[SocketAddr]) -> Vec<SocketAddr> {
    let mut seen = HashSet::new();
    let mut out: Vec<SocketAddr> = found
        .iter()
        .copied()
        .filter(|a| !a.ip().is_unspecified())
        .filter(|a| match a {
            SocketAddr::V6(v6) => !is_link_local(a) || v6.scope_id() != 0,
            SocketAddr::V4(_) => true,
        })
        .filter(|a| seen.insert(*a))
        .collect();
    out.sort_by_key(|a| match a {
        SocketAddr::V4(_) => 0,
        SocketAddr::V6(_) if !is_link_local(a) => 1,
        SocketAddr::V6(_) => 2,
    });
    out
}

/// Parses `avahi-resolve-host-name` output (`<host>\t<ip>` per line).
fn parse_avahi_output(output: &str, port: u16) -> Vec<SocketAddr> {
    output
        .lines()
        .filter_map(|line| {
            let ip_text = line.split_whitespace().nth(1)?;
            let ip = ip_text.parse::<IpAddr>().ok()?;
            Some(SocketAddr::new(ip, port))
        })
        .collect()
}

/// Asks the local Avahi daemon for `host` (works even without nss-mdns).
async fn avahi_resolve(host: &str, port: u16) -> Vec<SocketAddr> {
    let name = host.trim_end_matches('.');
    if name.is_empty() || name.starts_with('-') {
        return Vec::new();
    }
    let mut out = Vec::new();
    for flag in ["-4", "-6"] {
        let mut cmd = tokio::process::Command::new("avahi-resolve-host-name");
        cmd.arg(flag).arg(name);
        if let Ok(Ok(output)) = tokio::time::timeout(MDNS_WAIT, cmd.output()).await
            && output.status.success()
        {
            let text = String::from_utf8_lossy(&output.stdout);
            out.extend(parse_avahi_output(&text, port));
        }
    }
    out
}

/// Asks for `host` over mDNS, keeping each IPv6 address's interface.
async fn mdns(host: &str, port: u16) -> Vec<SocketAddr> {
    let name = format!("{}.", host.trim_end_matches('.'));
    tokio::task::spawn_blocking(move || {
        let Ok(daemon) = mdns_sd::ServiceDaemon::new() else {
            return Vec::new();
        };
        let mut out = Vec::new();
        if let Ok(events) = daemon.resolve_hostname(&name, Some(MDNS_WAIT.as_millis() as u64)) {
            let deadline = std::time::Instant::now() + MDNS_WAIT;
            while let Some(left) = deadline.checked_duration_since(std::time::Instant::now()) {
                match events.recv_timeout(left) {
                    Ok(mdns_sd::HostnameResolutionEvent::AddressesFound(_, found)) => {
                        out.extend(found.iter().map(|a| scoped(a, port)));
                        // Every address of one answer arrives together.
                        break;
                    }
                    Ok(mdns_sd::HostnameResolutionEvent::SearchTimeout(_))
                    | Ok(mdns_sd::HostnameResolutionEvent::SearchStopped(_))
                    | Err(_) => break,
                    Ok(_) => {}
                }
            }
        }
        let _ = daemon.shutdown();
        out
    })
    .await
    .unwrap_or_default()
}

fn scoped(address: &mdns_sd::ScopedIp, port: u16) -> SocketAddr {
    match address {
        mdns_sd::ScopedIp::V6(v6) => {
            SocketAddr::V6(SocketAddrV6::new(*v6.addr(), port, 0, v6.scope_id().index))
        }
        other => SocketAddr::new(other.to_ip_addr(), port),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v6(text: &str, scope: u32) -> SocketAddr {
        SocketAddr::V6(SocketAddrV6::new(text.parse().unwrap(), 443, 0, scope))
    }

    fn v4(text: &str) -> SocketAddr {
        SocketAddr::new(text.parse().unwrap(), 443)
    }

    #[test]
    fn link_local_without_its_interface_is_dropped_and_ipv4_comes_first() {
        let found = [v6("fe80::b959:59d5:8ca2:dd75", 0), v4("192.168.251.10")];
        assert_eq!(usable(&found), vec![v4("192.168.251.10")]);
    }

    #[test]
    fn routable_ipv6_before_link_local_with_its_interface() {
        let found = [
            v6("fe80::1", 3),
            v6("fd00::10", 0),
            v4("10.0.0.2"),
            v4("10.0.0.2"),
            v6("::", 0),
        ];
        assert_eq!(
            usable(&found),
            vec![v4("10.0.0.2"), v6("fd00::10", 0), v6("fe80::1", 3)]
        );
    }

    #[test]
    fn only_dot_local_names_use_mdns() {
        assert!(is_mdns_name("tower.local"));
        assert!(is_mdns_name("Tower.LOCAL."));
        assert!(!is_mdns_name("local"));
        assert!(!is_mdns_name(".local"));
        assert!(!is_mdns_name("tower.lan"));
    }

    #[tokio::test]
    async fn addresses_are_used_as_given() {
        assert_eq!(addresses("192.168.1.5", 443).await, vec![v4("192.168.1.5")]);
        assert_eq!(addresses("fd00::5", 443).await, vec![v6("fd00::5", 0)]);
    }

    #[test]
    fn parses_avahi_resolve_output_and_orders_ipv4_first() {
        let out = "peerserver.local\t192.168.77.2\npeerserver.local\tfe80::1\npeerserver.local\tfd00::2\n";
        let parsed = parse_avahi_output(out, 443);
        assert_eq!(usable(&parsed), vec![v4("192.168.77.2"), v6("fd00::2", 0)]);
    }
}
