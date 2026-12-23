//! The networks around the server, as far as sandboxes are concerned.

use std::net::Ipv4Addr;

use serde_json::Value;

use crate::command::{Refusal, run};
use crate::network::{INTERFACE_PREFIX, Interface, Network};

/// Where the server's own way to the internet begins.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Uplink {
    pub interface: Interface,
    gateway: Option<String>,
    addresses: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Surroundings {
    /// `None` when the default route goes through a VPN, or there is none.
    pub uplink: Option<Uplink>,
    /// Networks the uplink is directly in.
    pub home: Vec<Network>,
    /// Every network in any routing table, without the sandboxes' own.
    pub routes: Vec<Network>,
}

impl Surroundings {
    /// # Errors
    ///
    /// When the kernel's routes can't be read or understood.
    pub fn read() -> Result<Self, Refusal> {
        let routes = run("ip", &["-j", "-4", "route", "show", "table", "all"])?;
        let links = run("ip", &["-j", "-d", "link", "show"])?;
        Self::parse(&routes, &links)
            .ok_or_else(|| Refusal("network-unknown", "the server's routes are unclear".into()))
    }

    fn parse(routes: &str, links: &str) -> Option<Self> {
        let routes: Value = serde_json::from_str(routes).ok()?;
        let links: Value = serde_json::from_str(links).ok()?;
        let routes: Vec<&Value> = routes
            .as_array()?
            .iter()
            .filter(|r| {
                !r["dev"]
                    .as_str()
                    .is_some_and(|d| d.starts_with(INTERFACE_PREFIX))
            })
            .collect();
        let main = |r: &&Value| r["table"].as_str().is_none_or(|t| t == "main");
        let link_scope = |n: &Network| n.to_string().starts_with("169.254.");

        let default = routes
            .iter()
            .copied()
            .filter(main)
            .filter(|r| r["dst"] == "default")
            .min_by_key(|r| r["metric"].as_u64().unwrap_or(0));
        let interface = default
            .and_then(|r| r["dev"].as_str())
            .filter(|dev| leads_outside(&links, dev))
            .and_then(Interface::new);

        let mut home = Vec::new();
        let mut addresses = Vec::new();
        let mut known = Vec::new();
        for r in &routes {
            let Some(dst) = r["dst"].as_str().filter(|d| *d != "default") else {
                continue;
            };
            let network: Network = dst.parse().ok()?;
            if network.is_everything() {
                continue;
            }
            known.push(network);
            let direct = main(r) && r["gateway"].is_null() && r["type"].is_null();
            if direct
                && !link_scope(&network)
                && interface.as_ref().map(Interface::as_str) == r["dev"].as_str()
            {
                home.push(network);
                addresses.extend(r["prefsrc"].as_str().map(str::to_owned));
            }
        }
        Some(Self {
            uplink: interface.map(|interface| Uplink {
                interface,
                gateway: default.and_then(|r| r["gateway"].as_str().map(str::to_owned)),
                addresses,
            }),
            home,
            routes: known,
        })
    }
}

/// A tunnel is never the way out: what comes out at its other end isn't ours
/// to open.
fn leads_outside(links: &Value, dev: &str) -> bool {
    links.as_array().into_iter().flatten().any(|l| {
        l["ifname"] == dev && l["link_type"] == "ether" && l["linkinfo"]["info_kind"] != "tun"
    })
}

/// Asks two services on the internet for the home's own address, one after
/// the other.
pub fn public_address(uplink: &Uplink) -> Option<Ipv4Addr> {
    ["https://api.ipify.org", "https://checkip.amazonaws.com"]
        .iter()
        .find_map(|url| {
            let args = [
                "--reuid=65534",
                "--regid=65534",
                "--clear-groups",
                "curl",
                "-q",
                "-4sf",
                "--noproxy",
                "*",
                "--proto",
                "=https",
                "--max-time",
                "5",
                "--max-filesize",
                "64",
                "--interface",
                uplink.interface.as_str(),
                url,
            ];
            let address: Ipv4Addr = run("setpriv", &args).ok()?.trim().parse().ok()?;
            let usable =
                !(address.is_private() || address.is_loopback() || address.is_unspecified());
            usable.then_some(address)
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_vpn_is_never_the_way_out_and_never_home() {
        let links = r#"[{"ifname":"lan0","link_type":"ether"},
            {"ifname":"wg0","link_type":"none","linkinfo":{"info_kind":"wireguard"}}]"#;
        let lan = r#"{"dst":"default","gateway":"198.51.100.1","dev":"lan0","metric":100},
            {"dst":"198.51.100.0/24","dev":"lan0","prefsrc":"198.51.100.7"},
            {"dst":"169.254.0.0/16","dev":"lan0"},
            {"dst":"10.9.0.0/16","gateway":"198.51.100.2","dev":"lan0"},
            {"dst":"10.213.0.0/30","dev":"sbx-ab12"},
            {"dst":"100.100.0.1","dev":"wg0","table":"52"}"#;
        let seen = Surroundings::parse(&format!("[{lan}]"), links).unwrap();
        let text = |n: &[Network]| n.iter().map(Network::to_string).collect::<Vec<_>>();
        assert_eq!(seen.uplink.unwrap().interface.as_str(), "lan0");
        assert_eq!(text(&seen.home), ["198.51.100.0/24"]);
        assert_eq!(
            text(&seen.routes),
            [
                "198.51.100.0/24",
                "169.254.0.0/16",
                "10.9.0.0/16",
                "100.100.0.1/32"
            ]
        );

        let vpn = r#"{"dst":"default","dev":"wg0","metric":50}"#;
        let seen = Surroundings::parse(&format!("[{lan},{vpn}]"), links).unwrap();
        assert_eq!((seen.uplink, seen.home), (None, vec![]));
    }
}
