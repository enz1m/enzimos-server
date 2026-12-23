//! Puts the rules of [`crate::network`] in place and watches that they stay.

use std::net::Ipv4Addr;

use enzimos_server_vms::netpolicy;
use serde_json::Value;

use crate::command::{Refusal, run, run_with_input};
use crate::network::{Interface, Policy, RULE_TAG, TABLE};

/// The rules as they were last loaded.
#[derive(Default)]
pub struct Firewall {
    loaded: Option<(Policy, Value)>,
}

impl Firewall {
    /// Makes sure that exactly the rules of `policy` are in place.
    ///
    /// # Errors
    ///
    /// When they aren't, and no sandbox may run.
    pub fn ensure(&mut self, policy: &Policy) -> Result<(), Refusal> {
        if let Some((loaded, seen)) = &self.loaded
            && loaded == policy
            && table().as_ref() == Some(seen)
        {
            return Ok(());
        }
        self.loaded = None;
        run_with_input("nft", &["-f", "-"], &policy.script())?;
        let seen = table()
            .ok_or_else(|| Refusal("firewall-failed", "the rules are not in place".into()))?;
        self.loaded = Some((policy.clone(), seen));
        Ok(())
    }

    /// Takes all rules away. Only when no sandbox interface is left.
    ///
    /// # Errors
    ///
    /// When the table is still there.
    pub fn remove(&mut self) -> Result<(), Refusal> {
        self.loaded = None;
        let script = format!("table inet {TABLE} {{}}\ndelete table inet {TABLE}\n");
        run_with_input("nft", &["-f", "-"], &script).map(drop)
    }
}

/// Drops the counters of an interface that is gone, which would otherwise fill
/// their sets one by one. There may be none.
pub fn forget_counters(interface: &Interface) {
    for set in ["new_connections", "open_connections"] {
        let element = format!("{{ \"{}\" }}", interface.as_str());
        let _ = run("nft", &["delete", "element", "inet", TABLE, set, &element]);
    }
}

/// The table as the kernel has it, without the counts of connections. Handles
/// stay in, so a table that somebody replaced is noticed as well.
fn table() -> Option<Value> {
    let listing = run("nft", &["-j", "list", "table", "inet", TABLE]).ok()?;
    let mut listing: Value = serde_json::from_str(&listing).ok()?;
    for entry in listing["nftables"].as_array_mut()? {
        if let Some(set) = entry.get_mut("set").and_then(Value::as_object_mut)
            && set
                .get("name")
                .is_some_and(|n| n == "new_connections" || n == "open_connections")
        {
            set.remove("elem");
        }
    }
    Some(listing)
}

/// Makes `rules` the only ones of ours in Docker's `DOCKER-USER` chain. Does
/// nothing without Docker.
pub fn set_docker_rules(rules: &[Vec<String>]) -> Result<(), Refusal> {
    let list = || run("iptables", &["-w", "5", "-S", "DOCKER-USER"]);
    let change = |how: &[&str], rule: &[String]| {
        let mut args = vec!["-w", "5"];
        args.extend(how);
        args.extend(rule.iter().map(String::as_str));
        run("iptables", &args)
    };
    let Ok(listing) = list() else {
        return Ok(());
    };
    let present = netpolicy::tagged_rules(&listing, RULE_TAG);
    if present == rules {
        return Ok(());
    }
    for rule in &present {
        change(&["-D", "DOCKER-USER"], rule)?;
    }
    let first = netpolicy::insert_position(&list()?);
    for (position, rule) in (first..).zip(rules) {
        change(&["-I", "DOCKER-USER", &position.to_string()], rule)?;
    }
    Ok(())
}

/// Ends the kernel's memory of every connection from and to `address`.
///
/// # Errors
///
/// When entries may be left.
pub fn forget_connections(address: Ipv4Addr) -> Result<(), Refusal> {
    for direction in ["--orig-src", "--orig-dst"] {
        match run("conntrack", &["-D", direction, &address.to_string()]) {
            Err(e) if !e.1.contains(" 0 flow entries have been deleted") => return Err(e),
            _ => {}
        }
    }
    Ok(())
}
