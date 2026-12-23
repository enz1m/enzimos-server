//! Loads the rules into empty network namespaces and connects through them.

use enzimos_server_sandboxes::network::{
    Interface, Network, Policy, PublicAddress, Range, Reach, Sandbox,
};
use std::io::Write;
use std::process::{Command, Stdio};

const TOPOLOGY: &str = include_str!("network.sh");
const NAMESPACES: [&str; 5] = ["-Urnmp", "--fork", "--mount-proc", "--kill-child", "--"];

fn network(address: [u8; 4], prefix: u8) -> Network {
    Network::new(address.into(), prefix).unwrap()
}

/// Skipped where unprivileged namespaces are off, unless `NETNS_REQUIRED` is set.
#[test]
fn a_sandbox_reaches_only_what_it_may() {
    let namespaces = Command::new("unshare")
        .args(NAMESPACES)
        .arg("true")
        .status();
    if !namespaces.is_ok_and(|s| s.success()) {
        assert!(
            std::env::var_os("NETNS_REQUIRED").is_none(),
            "no namespaces"
        );
        return;
    }
    let range = Range::choose(&[]).unwrap();
    let reaches = [
        ("aaaa", Reach::Internet),
        ("bbbb", Reach::InternetAndHome),
        ("cccc", Reach::Nothing),
        ("dddd", Reach::Internet),
    ];
    let mut policy = Policy {
        range,
        sandboxes: reaches
            .iter()
            .zip(0..)
            .map(|((id, reach), slot)| Sandbox {
                interface: Interface::of_sandbox(id).unwrap(),
                address: range.link(slot).unwrap().sandbox,
                reach: *reach,
            })
            .collect(),
        uplinks: vec![Interface::new("lan0").unwrap()],
        home: vec![network([192, 168, 1, 0], 24), network([169, 254, 0, 0], 16)],
        other: vec![network([9, 9, 9, 0], 24)],
        public_address: PublicAddress::Known([5, 5, 5, 5].into()),
    };
    let rules = policy.script();
    policy.public_address = PublicAddress::Unknown;
    let mut shell = Command::new("unshare")
        .args(NAMESPACES)
        .args(["bash", "-euo", "pipefail", "-s"])
        .env("RULES", rules)
        .env("RULES_UNKNOWN_ADDRESS", policy.script())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = shell.stdin.take().unwrap();
    stdin.write_all(TOPOLOGY.as_bytes()).unwrap();
    drop(stdin);
    let output = shell.wait_with_output().unwrap();
    assert!(output.status.success());

    let found = String::from_utf8(output.stdout).unwrap();
    let expected = "\
without rules
internet: app home internet mail metadata other-sandbox public server server-docker vm vpn
home: app home internet mail metadata other-sandbox public server server-docker vm vpn
nothing: app home internet mail metadata other-sandbox public server server-docker vm vpn
forged: passes
ipv6: server
server to sandbox: yes
home to sandbox: yes
announcements: broadcast ipv6 multicast
open connection: receives
with rules
internet: internet
home: home internet
nothing:
forged:
ipv6:
server to sandbox: yes
home to sandbox:
announcements:
open connection: receives
public address unknown
internet:
home: home
nothing:
forged:
ipv6:
server to sandbox: yes
home to sandbox:
announcements:
open connection:
";
    assert_eq!(found, expected);
}
