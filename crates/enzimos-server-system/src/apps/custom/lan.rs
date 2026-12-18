use super::{Result, State, engine};
use crate::network;
use enzimos_server_apps::custom::Lan;
use serde::{Deserialize, Serialize};
use std::net::Ipv4Addr;
use std::process::Command;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Parent {
    pub uuid: String,
    pub members: Vec<String>,
    pub subnet: String,
    pub gateway: Ipv4Addr,
    pub name: String,
}
fn subnet(local: &str, ip: Ipv4Addr, router: Ipv4Addr) -> Result<String> {
    let (a, b) = local.split_once('/').ok_or("Missing prefix")?;
    let host = a.parse::<Ipv4Addr>().map_err(|_| "Invalid address")?;
    let bits = b
        .parse::<u8>()
        .ok()
        .filter(|v| (8..=30).contains(v))
        .ok_or("Invalid prefix")?;
    let mask = u32::MAX << (32 - bits);
    let net = u32::from(host) & mask;
    let valid = |a: Ipv4Addr| {
        let v = u32::from(a);
        v & mask == net && v != net && v != net | !mask
    };
    if !valid(ip) || !valid(router) || ip == host || ip == router || !host.is_private() {
        return Err("Use an unused host address on this LAN".into());
    }
    Ok(format!("{}/{bits}", Ipv4Addr::from(net)))
}
pub(super) fn resolve(lan: &Lan, db: &State, id: &str) -> Result<Parent> {
    if !network::confirmed_lan().map_err(|_| "Network unavailable")? {
        return Err("Configure and confirm the managed LAN bridge first".into());
    }
    let links = network::interfaces();
    let parent = links
        .iter()
        .find(|i| {
            i.name == "enzimos-lan"
                && i.kind == "bridge"
                && i.primary
                && i.managed
                && !i.ports.is_empty()
        })
        .ok_or("Select an active managed LAN bridge")?;
    let uuid = parent
        .profile
        .as_ref()
        .map(|p| p.uuid.clone())
        .filter(|v| !v.is_empty())
        .ok_or("Missing bridge profile")?;
    let addresses: Vec<_> = parent
        .addresses
        .iter()
        .filter(|a| !a.contains(':'))
        .collect();
    let [address] = addresses.as_slice() else {
        return Err("Ambiguous LAN address".into());
    };
    let router = parent
        .gateway4
        .parse()
        .map_err(|_| "Missing IPv4 gateway")?;
    let subnet = subnet(address, lan.address, router)?;
    let address = lan.address.to_string();
    let all: serde_json::Value = serde_json::from_str(
        &crate::storage::run("network", "ip", &["-j", "address", "show"])
            .map_err(|_| "No local addresses")?,
    )
    .map_err(|_| "Invalid local address list")?;
    if all
        .as_array()
        .ok_or("Invalid network inventory")?
        .iter()
        .any(|i| {
            i["addr_info"]
                .as_array()
                .is_some_and(|a| a.iter().any(|v| v["local"] == address))
        })
        || db.apps.iter().any(|(key, x)| {
            key != id
                && x.plan
                    .stack
                    .lan
                    .as_ref()
                    .is_some_and(|l| l.address == lan.address)
        })
    {
        return Err("Address already reserved".into());
    }
    let mut members = parent.ports.clone();
    for p in &parent.ports {
        let link = links
            .iter()
            .find(|i| &i.name == p)
            .ok_or("Missing bridge port")?;
        if !matches!(link.kind.as_str(), "ethernet" | "bond") {
            return Err("Unsupported LAN bridge port".into());
        }
        members.extend(link.ports.clone());
    }
    members.sort();
    let name = format!(
        "enzimos-mac-{}",
        &enzimos_server_apps::custom::digest(&(&uuid, &subnet))[..16]
    );
    Ok(Parent {
        uuid,
        members,
        subnet,
        gateway: router,
        name,
    })
}
pub(super) fn probe(l: &Lan) -> Result<()> {
    let checked = Command::new("/usr/bin/arping")
        .args([
            "-D",
            "-I",
            "enzimos-lan",
            "-c",
            "3",
            "-w",
            "5",
            &l.address.to_string(),
        ])
        .output();
    if !checked.is_ok_and(|r| {
        r.status.success() && String::from_utf8_lossy(&r.stdout).contains("Sent 3 probes")
    }) {
        return Err("Address conflict or inconclusive LAN probe".into());
    }
    Ok(())
}
pub(super) fn ensure(p: &Parent, existing: Option<&str>) -> Result<String> {
    let id = if let Some(id) = existing {
        id.to_string()
    } else {
        engine(&[
            "network",
            "create",
            "--driver",
            "macvlan",
            "--subnet",
            &p.subnet,
            "--gateway",
            &p.gateway.to_string(),
            "-o",
            "parent=enzimos-lan",
            "--label",
            "dev.enzim.custom=lan",
            &p.name,
        ])?
    };
    let value: serde_json::Value = serde_json::from_str(&engine(&["network", "inspect", &id])?)
        .map_err(|_| "Invalid Docker network")?;
    let net = &value[0];
    if net["Id"] != id
        || net["Name"] != p.name
        || net["Driver"] != "macvlan"
        || net["Options"]["parent"] != "enzimos-lan"
        || net["Labels"]["dev.enzim.custom"] != "lan"
        || net["IPAM"]["Config"][0]["Subnet"] != p.subnet
        || net["IPAM"]["Config"][0]["Gateway"] != p.gateway.to_string()
        || net["EnableIPv6"] != false
    {
        return Err("Docker LAN identity changed".into());
    }
    Ok(id)
}
#[cfg(test)]
mod tests {
    #[test]
    fn host_addresses_are_not_reservations() {
        let addr = |n| std::net::Ipv4Addr::new(192, 168, 2, n);
        for n in [0, 1, 10, 127, 128, 255] {
            assert!(super::subnet("192.168.2.10/25", addr(n), addr(1)).is_err());
        }
        assert_eq!(
            super::subnet("192.168.2.10/25", addr(42), addr(1)).unwrap(),
            "192.168.2.0/25"
        );
    }
}
