//! What a computer needs to reach a sandbox with its own SSH. The keys and the
//! port are the service's; this only writes down how to get there.

use enzimos_server_protocol::{Sandbox, SandboxDoor, SandboxSsh};

/// `key` is where the private key is, or `None` to let SSH find it.
pub(crate) fn instructions(
    server: &str,
    door: &SandboxDoor,
    sandbox: &Sandbox,
    key: Option<&str>,
) -> SandboxSsh {
    let Sandbox { id, name, .. } = sandbox;
    let SandboxDoor { port, account, .. } = door;
    let (mine, there) = match key {
        Some(key) => (
            format!("  IdentityFile {key}\n  IdentitiesOnly yes\n"),
            format!("-i {key} -o IdentitiesOnly=yes "),
        ),
        None => Default::default(),
    };
    SandboxSsh {
        // A sandbox could use keys that are forwarded to it.
        config: format!(
            "Host {name}\n  User ubuntu\n  HostKeyAlias sandbox-{id}\n  ForwardAgent no\n{mine}  ProxyCommand ssh -T {there}-p {port} {account}@{server} {id}\n"
        ),
        known_hosts: format!(
            "[{server}]:{port} {}\nsandbox-{id} {}\n",
            door.host_key, sandbox.host_key
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_computer_knows_both_machines_before_it_connects() {
        let door = SandboxDoor {
            port: 2222,
            account: "door".into(),
            host_key: "ssh-ed25519 AAAA".into(),
            closed: false,
        };
        let sandbox = serde_json::json!({
            "id": "aaaaaaaa", "name": "site", "phase": "running", "owner": null, "agent": null,
            "cpus": 1, "memoryMib": 512, "diskGib": 5, "reach": "internet", "image": "",
            "idleMinutes": 30, "keepDays": 3, "createdAt": 0, "startedAt": 0, "stopsAt": 0,
            "deletedAt": null, "waitsForInternet": false, "load": null, "storageMib": 0,
            "hostKey": "ssh-ed25519 BBBB", "keys": [],
        });
        let sandbox = serde_json::from_value(sandbox).unwrap();
        let told = instructions("demo1.local", &door, &sandbox, Some("~/.ssh/site"));
        assert_eq!(
            told.config,
            "Host site\n  User ubuntu\n  HostKeyAlias sandbox-aaaaaaaa\n  ForwardAgent no\n  \
             IdentityFile ~/.ssh/site\n  IdentitiesOnly yes\n  ProxyCommand ssh -T -i ~/.ssh/site \
             -o IdentitiesOnly=yes -p 2222 door@demo1.local aaaaaaaa\n"
        );
        assert_eq!(
            told.known_hosts,
            "[demo1.local]:2222 ssh-ed25519 AAAA\nsandbox-aaaaaaaa ssh-ed25519 BBBB\n"
        );
    }
}
