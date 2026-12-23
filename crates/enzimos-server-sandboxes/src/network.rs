//! What a sandbox can reach: its addresses and the firewall around it.
//!
//! Every sandbox has a network interface of its own on the server, without a
//! bridge, and a network of two addresses. One nftables table holds the rules
//! for all of them. It drops what isn't allowed before Docker's port
//! forwarding could redirect it, and a drop there is final, so no rule of
//! Docker, libvirt or firewalld can open it again.

use std::fmt::Write;
use std::net::Ipv4Addr;

/// The nftables table with every rule about sandboxes.
pub const TABLE: &str = "enzimos_sandboxes";
/// The start of every sandbox interface's name.
pub const INTERFACE_PREFIX: &str = "sbx-";
/// The comment on the rules in Docker's `DOCKER-USER` chain.
pub const RULE_TAG: &str = "enzimos-server-sandboxes";

/// Networks that are never the internet.
const RESERVED: [&str; 15] = [
    "0.0.0.0/8",
    "10.0.0.0/8",
    "100.64.0.0/10",
    "127.0.0.0/8",
    // A cloud's metadata service on a public address.
    "168.63.129.16/32",
    "169.254.0.0/16",
    "172.16.0.0/12",
    "192.0.0.0/24",
    "192.0.2.0/24",
    "192.88.99.0/24",
    "192.168.0.0/16",
    "198.18.0.0/15",
    "198.51.100.0/24",
    "203.0.113.0/24",
    "224.0.0.0/3",
];

/// An IPv4 network.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Network {
    address: Ipv4Addr,
    prefix: u8,
}

impl Network {
    /// The network `address` is in. `None` when `prefix` is over 32.
    pub fn new(address: Ipv4Addr, prefix: u8) -> Option<Self> {
        let mask = match prefix {
            0 => 0,
            1..=32 => u32::MAX << (32 - prefix),
            _ => return None,
        };
        Some(Self {
            address: Ipv4Addr::from_bits(address.to_bits() & mask),
            prefix,
        })
    }

    pub fn is_everything(self) -> bool {
        self.prefix == 0
    }

    fn overlaps(self, other: Self) -> bool {
        let prefix = self.prefix.min(other.prefix);
        Self::new(self.address, prefix) == Self::new(other.address, prefix)
    }
}

impl std::fmt::Display for Network {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}/{}", self.address, self.prefix)
    }
}

impl std::str::FromStr for Network {
    type Err = ();

    /// `10.0.0.0/24`, or an address alone for a network of one.
    fn from_str(s: &str) -> Result<Self, ()> {
        let (address, prefix) = s.split_once('/').unwrap_or((s, "32"));
        let address = address.parse().map_err(drop)?;
        Self::new(address, prefix.parse().map_err(drop)?).ok_or(())
    }
}

/// The addresses all sandboxes share.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Range(Network);

/// The two ends of a sandbox's own network.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Link {
    pub server: Ipv4Addr,
    pub sandbox: Ipv4Addr,
}

impl Range {
    /// How many sandboxes fit.
    pub const SLOTS: u16 = 256;
    /// The prefix length of a [`Link`].
    pub const LINK_PREFIX: u8 = 30;

    /// The first range that overlaps none of the networks the server is in or
    /// has a route to. A default route doesn't belong in `used`.
    pub fn choose(used: &[Network]) -> Option<Self> {
        let ten = (0..=255u8).map(|i| [10, 213u8.wrapping_add(i), 0, 0]);
        let others = (16..32u8).rev().map(|i| [172, i, 252, 0]);
        ten.chain(others)
            .map(Ipv4Addr::from)
            .filter_map(|a| Network::new(a, 22))
            .map(Self)
            .find(|r| !r.overlaps(used))
    }

    /// Whether the server is in one of these addresses, or has a route to one.
    pub fn overlaps(self, used: &[Network]) -> bool {
        used.iter().any(|u| u.overlaps(self.0))
    }

    /// The addresses of the sandbox in `slot`.
    pub fn link(self, slot: u16) -> Option<Link> {
        let base = self.0.address.to_bits() + u32::from(slot) * 4;
        (slot < Self::SLOTS).then(|| Link {
            server: Ipv4Addr::from_bits(base + 1),
            sandbox: Ipv4Addr::from_bits(base + 2),
        })
    }
}

/// What a sandbox may connect to, from least to most. Never the server itself.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "camelCase")]
pub enum Reach {
    Nothing,
    Internet,
    InternetAndHome,
}

/// A name the kernel and nftables take as an interface, without wildcards.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Interface(String);

impl Interface {
    /// `None` for anything but 1 to 15 letters, digits, `.`, `_` and `-`.
    pub fn new(name: &str) -> Option<Self> {
        let valid = (1..=15).contains(&name.len())
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b));
        valid.then(|| Self(name.to_owned()))
    }

    /// The interface of the sandbox with this ID, on the server.
    pub fn of_sandbox(id: &str) -> Option<Self> {
        let valid = (4..=10).contains(&id.len())
            && id
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit());
        valid.then(|| Self(format!("{INTERFACE_PREFIX}{id}")))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sandbox {
    pub interface: Interface,
    pub address: Ipv4Addr,
    pub reach: Reach,
}

/// The home's address on the internet. A router may answer on it from inside.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PublicAddress {
    /// Not found out yet. No sandbox reaches the internet until it is.
    Unknown,
    /// The home certainly has none.
    Absent,
    Known(Ipv4Addr),
}

/// What the rules are made from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Policy {
    pub range: Range,
    pub sandboxes: Vec<Sandbox>,
    /// Interfaces with a default route.
    pub uplinks: Vec<Interface>,
    /// Networks the uplinks are directly in. Only
    /// [`Reach::InternetAndHome`] opens them.
    pub home: Vec<Network>,
    /// Other networks the server has a route to, such as a VPN's.
    pub other: Vec<Network>,
    pub public_address: PublicAddress,
}

fn set(out: &mut String, name: &str, kind: &str, elements: &[String]) {
    let _ = writeln!(out, "  set {name} {{\n    {kind}");
    if !elements.is_empty() {
        let _ = writeln!(out, "    elements = {{ {} }}", elements.join(", "));
    }
    out.push_str("  }\n");
}

impl Policy {
    fn interfaces(&self, reach: &[Reach]) -> Vec<String> {
        self.sandboxes
            .iter()
            .filter(|s| reach.contains(&s.reach))
            .map(|s| format!("\"{}\"", s.interface.0))
            .collect()
    }

    /// The nftables script that replaces the whole table in one step. Only the
    /// two sets that count connections stay, or every change would start the
    /// limits again from zero.
    pub fn script(&self) -> String {
        const PREFIX: &str = INTERFACE_PREFIX;
        const NETWORKS: &str = "type ipv4_addr; flags interval; auto-merge;";
        let range = self.range.0;
        let sources: Vec<String> = self
            .sandboxes
            .iter()
            .map(|s| format!("\"{}\" . {}", s.interface.0, s.address))
            .collect();
        let uplinks: Vec<String> = self
            .uplinks
            .iter()
            .map(|u| format!("\"{}\"", u.0))
            .collect();
        let home: Vec<String> = self.home.iter().map(Network::to_string).collect();
        let (public, internet): (_, &[Reach]) = match self.public_address {
            PublicAddress::Unknown => (None, &[]),
            PublicAddress::Absent => (None, &[Reach::Internet, Reach::InternetAndHome]),
            PublicAddress::Known(address) => {
                (Some(address), &[Reach::Internet, Reach::InternetAndHome])
            }
        };
        let blocked: Vec<String> = RESERVED
            .iter()
            .map(|r| (*r).to_owned())
            .chain(self.home.iter().chain(&self.other).map(Network::to_string))
            .chain(public.map(|a| a.to_string()))
            .collect();

        let lists = [
            ("sources", "type ifname . ipv4_addr;", sources),
            ("to_internet", "type ifname;", self.interfaces(internet)),
            (
                "to_home",
                "type ifname;",
                self.interfaces(&[Reach::InternetAndHome]),
            ),
            ("uplinks", "type ifname;", uplinks),
            ("home", NETWORKS, home),
            ("blocked", NETWORKS, blocked),
        ];
        let mut out = format!("table inet {TABLE} {{\n");
        for (name, kind, _) in &lists {
            set(&mut out, name, kind, &[]);
        }
        let _ = writeln!(out, "}}\nflush table inet {TABLE}");
        for (name, ..) in &lists {
            let _ = writeln!(out, "delete set inet {TABLE} {name}");
        }
        let _ = writeln!(out, "table inet {TABLE} {{");
        for (name, kind, elements) in &lists {
            set(&mut out, name, kind, elements);
        }
        // `leave` runs after connection tracking and before address translation:
        // it knows replies and still sees the address the sandbox asked for.
        // `pass` checks the reach again: a connection opened before it was
        // lowered could otherwise still send data in.
        // `announce` keeps the server's name and services from the sandboxes.
        let _ = write!(
            out,
            r#"  set new_connections {{ type ifname; size 1024; flags dynamic; }}
  set open_connections {{ type ifname; size 1024; flags dynamic; }}
  chain leave {{
    type filter hook prerouting priority mangle; policy accept;
    iifname != "{PREFIX}*" return
    meta nfproto != ipv4 drop
    iifname . ip saddr != @sources drop
    ct state established ct direction reply accept
    ct state invalid drop
    fib daddr type != unicast drop
    ip daddr 169.254.0.0/16 drop
    iifname @to_home ip daddr @home ip daddr != {range} goto limits
    ip daddr @blocked drop
    iifname != @to_internet drop
    tcp dport 25 drop
    goto limits
  }}
  chain limits {{
    ct state new add @new_connections {{ iifname limit rate over 100/second burst 200 packets }} drop
    ct state new add @open_connections {{ iifname ct count over 4000 }} drop
  }}
  chain server {{
    type filter hook input priority filter - 10; policy accept;
    iifname "{PREFIX}*" ct state established ct direction reply accept
    iifname "{PREFIX}*" drop
  }}
  chain pass {{
    type filter hook forward priority filter - 10; policy accept;
    iifname "{PREFIX}*" ct status dnat drop
    iifname "{PREFIX}*" oifname != @uplinks drop
    oifname "{PREFIX}*" ct state != {{ established, related }} drop
    oifname @to_home ip saddr @home accept
    oifname "{PREFIX}*" oifname != @to_internet drop
  }}
  chain announce {{
    type filter hook output priority filter - 10; policy accept;
    oifname "{PREFIX}*" meta nfproto != ipv4 drop
    oifname "{PREFIX}*" fib daddr type {{ broadcast, multicast }} drop
  }}
  chain translate {{
    type nat hook postrouting priority srcnat; policy accept;
    iifname "{PREFIX}*" oifname @uplinks ip saddr {range} masquerade
  }}
}}
"#
        );
        out
    }
}

/// Rules for Docker's `DOCKER-USER` chain, without chain and position.
/// Docker drops all other forwarded packets.
pub fn docker_user_rules(uplink: Option<&Interface>) -> Vec<Vec<String>> {
    let sandboxes = format!("{INTERFACE_PREFIX}+");
    let rule = |parts: &[&str]| {
        parts
            .iter()
            .chain(&["-m", "comment", "--comment", RULE_TAG, "-j", "ACCEPT"])
            .map(|p| (*p).to_owned())
            .collect()
    };
    uplink
        .iter()
        .map(|u| rule(&["-i", &sandboxes, "-o", &u.0]))
        .chain([rule(&[
            "-o",
            &sandboxes,
            "-m",
            "conntrack",
            "--ctstate",
            "RELATED,ESTABLISHED",
        ])])
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_range_avoids_the_servers_own_networks() {
        let used = [
            Network::new([10, 213, 2, 7].into(), 24).unwrap(),
            Network::new([10, 214, 0, 0].into(), 15).unwrap(),
        ];
        let range = Range::choose(&used).unwrap();
        assert_eq!(range.0.to_string(), "10.216.0.0/22");
        assert_eq!(
            range.link(255).unwrap().sandbox,
            Ipv4Addr::new(10, 216, 3, 254)
        );
        assert_eq!(range.link(256), None);
        let all_ten = [Network::new([10, 0, 0, 0].into(), 8).unwrap()];
        assert_eq!(
            Range::choose(&all_ten).unwrap().0.to_string(),
            "172.31.252.0/22"
        );
    }

    #[test]
    fn names_that_could_change_the_rules_are_refused() {
        for name in ["", "sbx-*", "a b", "eth0\"", "x;y", "sixteen-letters-"] {
            assert_eq!(Interface::new(name), None, "{name}");
        }
        for id in ["abc", "ABCD", "ab*d", "abcdefghijk"] {
            assert_eq!(Interface::of_sandbox(id), None, "{id}");
        }
    }
}
