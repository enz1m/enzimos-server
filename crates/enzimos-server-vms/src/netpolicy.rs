//! Host policy for running VMs: the exceptions Docker's forwarding policy
//! needs, and the huge pages the server reserved for them.
//!
//! Docker sets the kernel's forward policy to drop and runs every forwarded
//! packet through its `DOCKER-USER` chain first. The exceptions are as
//! narrow as the VMs need: new connections only from the NAT subnet out
//! through the server's uplinks, replies only back in, and bridged frames
//! only on bridges VMs are attached to. They go after the administrator's
//! own rules in that chain, and carry a comment so they are recognised and
//! replaced, never duplicated. The firewall being off changes none of this:
//! these rules are in Docker's chain, which exists whenever Docker runs.

use std::collections::BTreeMap;

/// The comment on every rule the server adds.
pub const RULE_TAG: &str = "enzimos-server-vms";

/// What the running VMs need forwarded.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Forwarding {
    /// The NAT bridge and its subnet (`192.168.123.0/24`), when the NAT
    /// network runs.
    pub nat: Option<(String, String)>,
    /// Interfaces the server reaches the outside through.
    pub uplinks: Vec<String>,
    /// Host bridges running VMs are attached to.
    pub bridges: Vec<String>,
}

fn s(parts: &[&str]) -> Vec<String> {
    parts.iter().map(|p| (*p).to_owned()).collect()
}

/// The rule specifications (without chain and position) for `f`.
pub fn docker_user_rules(f: &Forwarding) -> Vec<Vec<String>> {
    let tag = ["-m", "comment", "--comment", RULE_TAG];
    let mut out = Vec::new();
    if let Some((bridge, subnet)) = &f.nat {
        for uplink in &f.uplinks {
            let mut r = s(&["-i", bridge, "-s", subnet, "-o", uplink]);
            r.extend(s(&tag));
            r.extend(s(&["-j", "ACCEPT"]));
            out.push(r);
        }
        let mut r = s(&[
            "-o",
            bridge,
            "-d",
            subnet,
            "-m",
            "conntrack",
            "--ctstate",
            "RELATED,ESTABLISHED",
        ]);
        r.extend(s(&tag));
        r.extend(s(&["-j", "ACCEPT"]));
        out.push(r);
    }
    for bridge in &f.bridges {
        let mut r = s(&[
            "-i",
            bridge,
            "-o",
            bridge,
            "-m",
            "physdev",
            "--physdev-is-bridged",
        ]);
        r.extend(s(&tag));
        r.extend(s(&["-j", "ACCEPT"]));
        out.push(r);
    }
    out
}

/// The rules of ours in `iptables -S DOCKER-USER` output, as specs.
pub fn tagged_rules(listing: &str) -> Vec<Vec<String>> {
    listing
        .lines()
        .filter_map(|l| l.strip_prefix("-A DOCKER-USER "))
        .filter(|l| l.contains(RULE_TAG))
        .map(|l| {
            l.split_whitespace()
                .map(|w| w.trim_matches('"').to_owned())
                .collect()
        })
        .collect()
}

/// Where new rules go (1-based, for `iptables -I`): after the
/// administrator's rules, before a trailing `-j RETURN` if the chain ends
/// with one.
pub fn insert_position(listing: &str) -> usize {
    let rules: Vec<&str> = listing
        .lines()
        .filter(|l| l.starts_with("-A DOCKER-USER"))
        .collect();
    match rules.last() {
        Some(last) if last.trim() == "-A DOCKER-USER -j RETURN" => rules.len(),
        _ => rules.len() + 1,
    }
}

/// Huge pages the server reserved, by VM, and the pool size once those of
/// VMs that no longer run are given back. Pages reserved by anything else
/// are never touched.
/// Records pages a start added to the pool as the VM's. Growth from an
/// earlier start that was not given back yet stays recorded: those pages are
/// still in the pool, and the next start may use them without growing it.
pub fn record_hugepages(owned: &mut BTreeMap<String, u64>, vm: &str, added: u64) {
    if added > 0 || owned.contains_key(vm) {
        *owned.entry(vm.to_owned()).or_default() += added;
    }
}

pub fn release_hugepages(
    total: u64,
    owned: &BTreeMap<String, u64>,
    running: &[String],
) -> (u64, BTreeMap<String, u64>) {
    let mut kept = BTreeMap::new();
    let mut freed = 0u64;
    for (vm, pages) in owned {
        if running.contains(vm) {
            kept.insert(vm.clone(), *pages);
        } else {
            freed += pages;
        }
    }
    (total.saturating_sub(freed), kept)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_quick_restart_keeps_the_huge_pages_on_record() {
        let mut total = 0u64;
        let mut owned = BTreeMap::new();
        // The first start grows the pool by 512 pages.
        let need = 512;
        let added = need; // no free pages before
        total += added;
        record_hugepages(&mut owned, "win11", added);
        // The guest shuts itself down and starts again before the next sweep:
        // its pages are free, so nothing is added.
        let free = total;
        record_hugepages(&mut owned, "win11", need.saturating_sub(free));
        assert_eq!(owned.get("win11"), Some(&512));
        // Once it stops for good, all of it is given back.
        let (after, kept) = release_hugepages(total, &owned, &[]);
        assert_eq!(after, 0);
        assert!(kept.is_empty());
        // A VM that never grew the pool gets no record.
        record_hugepages(&mut owned, "linux", 0);
        assert!(!owned.contains_key("linux"));
    }

    fn nat() -> Forwarding {
        Forwarding {
            nat: Some(("virbr-enzim".into(), "192.168.123.0/24".into())),
            uplinks: vec!["enp3s0".into()],
            bridges: vec![],
        }
    }

    #[test]
    fn nat_rules_allow_only_outbound_connections_and_replies() {
        let rules = docker_user_rules(&nat());
        assert_eq!(rules.len(), 2);
        let out = rules[0].join(" ");
        assert!(
            out.starts_with("-i virbr-enzim -s 192.168.123.0/24 -o enp3s0"),
            "{out}"
        );
        let back = rules[1].join(" ");
        assert!(
            back.contains(
                "-o virbr-enzim -d 192.168.123.0/24 -m conntrack --ctstate RELATED,ESTABLISHED"
            ),
            "{back}"
        );
        // Nothing accepts new connections into the guests, nothing reaches
        // Docker's bridges, nothing matches every bridged frame.
        assert!(rules.iter().all(|r| !r.contains(&"NEW".to_owned())));
        assert!(rules.iter().all(|r| {
            !r.iter()
                .any(|w| w.starts_with("docker") || w.starts_with("br-"))
        }));
        assert!(rules.iter().all(|r| r.contains(&RULE_TAG.to_owned())));
    }

    #[test]
    fn bridged_frames_only_on_vm_bridges() {
        let f = Forwarding {
            nat: None,
            uplinks: vec!["enp3s0".into()],
            bridges: vec!["br0".into()],
        };
        let rules = docker_user_rules(&f);
        assert_eq!(
            rules,
            [s(&[
                "-i",
                "br0",
                "-o",
                "br0",
                "-m",
                "physdev",
                "--physdev-is-bridged",
                "-m",
                "comment",
                "--comment",
                RULE_TAG,
                "-j",
                "ACCEPT"
            ])]
        );
        assert!(
            docker_user_rules(&Forwarding::default()).is_empty(),
            "no VMs, no exceptions"
        );
    }

    #[test]
    fn rules_go_after_the_administrators_and_are_recognised() {
        let listing =
            "-N DOCKER-USER\n-A DOCKER-USER -s 10.0.0.5/32 -j DROP\n-A DOCKER-USER -j RETURN\n";
        assert_eq!(
            insert_position(listing),
            2,
            "before the trailing RETURN, after the DROP"
        );
        assert_eq!(
            insert_position("-N DOCKER-USER\n-A DOCKER-USER -s 10.0.0.5/32 -j DROP\n"),
            2
        );
        assert_eq!(insert_position("-N DOCKER-USER\n"), 1);
        let ours = format!(
            "-N DOCKER-USER\n-A DOCKER-USER -i br0 -o br0 -m physdev --physdev-is-bridged -m comment --comment \"{RULE_TAG}\" -j ACCEPT\n-A DOCKER-USER -j DROP\n"
        );
        let tagged = tagged_rules(&ours);
        assert_eq!(tagged.len(), 1);
        assert_eq!(
            tagged[0],
            docker_user_rules(&Forwarding {
                nat: None,
                uplinks: vec![],
                bridges: vec!["br0".into()]
            })[0]
        );
    }

    #[test]
    fn only_the_servers_own_huge_pages_are_given_back() {
        let owned = BTreeMap::from([("win11".to_owned(), 4096u64), ("games".to_owned(), 2048u64)]);
        // 1024 pages were reserved by the administrator before any VM ran.
        let (total, kept) = release_hugepages(1024 + 4096 + 2048, &owned, &["games".to_owned()]);
        assert_eq!(total, 1024 + 2048);
        assert_eq!(kept, BTreeMap::from([("games".to_owned(), 2048u64)]));
        let (total, kept) = release_hugepages(1024, &BTreeMap::new(), &[]);
        assert_eq!(
            (total, kept.len()),
            (1024, 0),
            "a VM's force-off never drops others' pages"
        );
    }
}
