//! The network namespace of a sandbox and its one connection to the server.
//!
//! The virtual machine's process runs in a namespace that has only the
//! machine's network card and one end of a cable, and no address. Whoever
//! breaks out of the machine can still send only what the machine could.

use std::path::{Path, PathBuf};

use crate::command::{Refusal, run};
use crate::network::{Interface, Link, Range};

/// The machine's network card in its namespace.
pub const TAP: &str = "tap0";
/// The namespace's end of the cable.
const CABLE: &str = "server";

pub fn namespace(interface: &Interface) -> PathBuf {
    Path::new("/run/netns").join(interface.as_str())
}

/// Connects a new namespace. Its card belongs to the account `uid`.
///
/// # Errors
///
/// When a part is missing. [`disconnect`] removes the others.
pub fn connect(interface: &Interface, link: Link, uid: u32) -> Result<(), Refusal> {
    let name = interface.as_str();
    run("ip", &["netns", "add", name])?;
    let inside = |args: &[&str]| run("ip", &[&["netns", "exec", name], args].concat());
    inside(&[
        "sysctl",
        "-qw",
        "net.ipv6.conf.all.disable_ipv6=1",
        "net.ipv6.conf.default.disable_ipv6=1",
    ])?;
    run(
        "ip",
        &[
            "link", "add", name, "type", "veth", "peer", "name", CABLE, "netns", name,
        ],
    )?;
    for (family, setting, value) in [
        ("ipv6", "disable_ipv6", "1"),
        ("ipv4", "arp_ignore", "1"),
        ("ipv4", "arp_announce", "2"),
        ("ipv4", "proxy_arp", "0"),
        ("ipv4", "send_redirects", "0"),
        ("ipv4", "forwarding", "1"),
    ] {
        let path = format!("/proc/sys/net/{family}/conf/{name}/{setting}");
        if family == "ipv4" || Path::new(&path).exists() {
            std::fs::write(&path, value)?;
        }
    }
    let address = format!("{}/{}", link.server, Range::LINK_PREFIX);
    run("ip", &["addr", "add", &address, "dev", name])?;
    let uid = uid.to_string();
    run(
        "ip",
        &[
            "-n", name, "tuntap", "add", "dev", TAP, "mode", "tap", "user", &uid,
        ],
    )?;
    for (from, to) in [(TAP, CABLE), (CABLE, TAP)] {
        run("tc", &["-n", name, "qdisc", "add", "dev", from, "clsact"])?;
        run(
            "tc",
            &[
                "-n", name, "filter", "add", "dev", from, "ingress", "matchall", "action",
                "mirred", "egress", "redirect", "dev", to,
            ],
        )?;
        run("ip", &["-n", name, "link", "set", from, "up"])?;
    }
    run("ip", &["link", "set", name, "up"])?;
    Ok(())
}

/// Removes what [`connect`] made, also when only a part is there.
///
/// # Errors
///
/// When the server's end is still there.
pub fn disconnect(name: &str) -> Result<(), Refusal> {
    let device = Path::new("/sys/class/net").join(name);
    if device.exists() {
        run("ip", &["link", "delete", "dev", name])?;
    }
    if Path::new("/run/netns").join(name).exists() {
        run("ip", &["netns", "delete", name])?;
    }
    if device.exists() {
        return Err(Refusal("command-failed", format!("{name} is still there")));
    }
    Ok(())
}
