//! Check consumers independently of the dashboard's filtered device list.
use super::{Interface, LAN_BRIDGE, Refusal, bad, run, try_run};
use crate::storage::{POOL_ROOT, state::StateFiles, valid_name};
use serde_json::Value;
use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

fn references(vm: &Value, name: &str) -> Result<bool, Refusal> {
    let nets = vm["networks"]
        .as_array()
        .ok_or_else(|| bad("Cannot verify VM adapters"))?;
    Ok(nets
        .iter()
        .any(|nic| nic["mode"]["bridge"] == name || nic["mode"]["interface"] == name))
}

fn vm_users(name: &str, users: &mut BTreeSet<String>) -> Result<(), Refusal> {
    // VM metadata belongs to the pool. Do not follow links into shares.
    let failed = |e: std::io::Error| bad(format!("Cannot verify VM dependencies: {e}"));
    for pool in StateFiles::system().durable_checked()?.pools {
        if !valid_name(&pool.name) {
            return Err(bad("Cannot verify pool name"));
        }
        let dir = Path::new(POOL_ROOT).join(&pool.name).join("vms");
        match fs::symlink_metadata(&dir) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Ok(meta) if meta.is_dir() => (),
            _ => return Err(bad("Cannot verify VM directory")),
        }
        for item in fs::read_dir(&dir).map_err(failed)? {
            let item = item.map_err(failed)?;
            if !item.file_type().map_err(failed)?.is_dir()
                || item.file_name().as_encoded_bytes().starts_with(b".")
            {
                continue;
            }
            let path = item.path().join("vm.json");
            match fs::symlink_metadata(&path) {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Ok(meta) if meta.is_file() && meta.len() <= 1024 * 1024 => (),
                _ => return Err(bad("Cannot verify VM configuration")),
            }
            let vm: Value = serde_json::from_slice(&fs::read(path).map_err(failed)?)
                .map_err(|_| bad("Cannot read VM configuration"))?;
            if references(&vm, name)? {
                users.insert(format!(
                    "VM {}/{}",
                    pool.name,
                    item.file_name().to_string_lossy()
                ));
            }
        }
    }
    Ok(())
}

pub(super) fn removable(i: &Interface) -> Result<(), Refusal> {
    let mut users = BTreeSet::new();
    if !i.port_of.is_empty() {
        users.insert(i.port_of.clone());
    }
    let links: Vec<Value> =
        serde_json::from_str(&run("network-failed", "ip", &["-j", "-d", "link", "show"])?)
            .map_err(|_| bad("Cannot verify network dependencies"))?;
    for link in &links {
        let name = link["ifname"]
            .as_str()
            .ok_or_else(|| bad("Unknown network link"))?;
        if link["link"] == i.name
            || (link["master"] == i.name && !i.ports.iter().any(|p| p == name))
        {
            users.insert(name.to_owned());
        }
    }
    let profiles = run(
        "network-failed",
        "nmcli",
        &["-t", "-f", "UUID", "connection", "show"],
    )?;
    for uuid in profiles.lines() {
        let text = run(
            "network-failed",
            "nmcli",
            &["-t", "-m", "multiline", "connection", "show", uuid],
        )?;
        let rows = super::parse_records(&text, "connection.id");
        let row = rows.first().ok_or_else(|| bad("Cannot read connection"))?;
        let parent = super::one(row, "vlan.parent");
        if parent == i.name
            || i.profile
                .as_ref()
                .is_some_and(|p| !parent.is_empty() && parent == p.uuid)
        {
            users.insert(super::one(row, "connection.id"));
        }
    }
    vm_users(&i.name, &mut users)?;
    if users.is_empty() {
        return Ok(());
    }
    Err(Refusal(
        "network-in-use",
        format!(
            "{} is in use by {}",
            i.name,
            users.into_iter().collect::<Vec<_>>().join(", ")
        ),
    ))
}

/// Only our own tagged exception, after administrator rules.
pub(super) fn bridge_rule(wanted: bool) -> Result<(), Refusal> {
    let Some(listing) = try_run("iptables", &["-w", "-S", "DOCKER-USER"]) else {
        return Ok(());
    };
    let rule = [
        "-i",
        LAN_BRIDGE,
        "-o",
        LAN_BRIDGE,
        "-m",
        "physdev",
        "--physdev-is-bridged",
        "-m",
        "comment",
        "--comment",
        "enzimos-lan-bridge",
        "-j",
        "ACCEPT",
    ];
    let present = try_run(
        "iptables",
        &[&["-w", "-C", "DOCKER-USER"][..], &rule].concat(),
    )
    .is_some();
    if wanted == present {
        return Ok(());
    }
    let lines: Vec<_> = listing
        .lines()
        .filter(|l| l.starts_with("-A DOCKER-USER "))
        .collect();
    let pos =
        (lines.len() + usize::from(lines.last() != Some(&"-A DOCKER-USER -j RETURN"))).to_string();
    let mut args = vec!["-w", if wanted { "-I" } else { "-D" }, "DOCKER-USER"];
    if wanted {
        args.push(&pos)
    }
    args.extend(rule);
    run("network-failed", "iptables", &args)?;
    Ok(())
}
#[cfg(test)]
mod tests {
    #[test]
    fn stopped_vm_still_owns_its_bridge() {
        let vm =
            serde_json::json!({"networks":[{"mode":{"kind":"bridge","bridge":"enzimos-lan"}}]});
        assert!(super::references(&vm, "enzimos-lan").unwrap());
        assert!(!super::references(&vm, "bond0").unwrap());
    }
}
