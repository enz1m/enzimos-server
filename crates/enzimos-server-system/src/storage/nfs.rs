//! NFS exports of shares, NFSv4 only (`nfsv4-server.service`: no rpcbind,
//! one TCP port).
//!
//! NFS has no passwords. A share is exported only to the addresses its owner
//! lists, and every client user is squashed to an anonymous member of the
//! shares group, so a client's root has no more power than anyone else and
//! files stay in the group that SMB uses. Clients may use unprivileged source
//! ports (macOS does), which squashing makes harmless.

use std::net::IpAddr;

use enzimos_server_protocol::NfsExport;

use super::state::ShareConfig;
use super::{run, try_run};
use crate::operation::Refusal;

const EXPORTS: &str = "/etc/exports.d/enzimos-server.exports";
pub const RUNTIME_EXPORTS: &str = "/run/enzimos-server/nfs-exports.exports";
const SERVICE: &str = "nfsv4-server.service";
/// The anonymous user NFS clients act as.
const NOBODY: u32 = 65534;

/// An address or a network in CIDR form. Everything (`/0`) is refused.
pub fn valid_client(client: &str) -> bool {
    let (address, prefix) = match client.split_once('/') {
        Some((a, p)) => (a, Some(p)),
        None => (client, None),
    };
    let Ok(ip) = address.parse::<IpAddr>() else {
        return false;
    };
    let max = if ip.is_ipv4() { 32 } else { 128 };
    match prefix {
        None => true,
        Some(p) => p.parse::<u8>().is_ok_and(|p| p >= 1 && p <= max),
    }
}

/// Checks an export as a request gives it.
pub fn check(export: &NfsExport) -> Result<(), Refusal> {
    if export.clients.is_empty() || export.clients.len() > 32 {
        return Err(Refusal(
            "request-invalid",
            "list 1 to 32 addresses or networks for NFS".into(),
        ));
    }
    if let Some(bad) = export.clients.iter().find(|c| !valid_client(c)) {
        return Err(Refusal(
            "request-invalid",
            format!("{bad} is not an address or a network such as 192.168.1.0/24"),
        ));
    }
    Ok(())
}

/// A stable, nonzero file system id per share. FUSE file systems (an
/// adopted array's merged view) have none of their own.
pub fn fsid(name: &str) -> u32 {
    let mut hash: u32 = 0x811c_9dc5;
    for byte in name.bytes() {
        hash ^= u32::from(byte);
        hash = hash.wrapping_mul(0x0100_0193);
    }
    (hash % 0x7fff_fffe) + 1
}

/// The exports file for these shares.
pub fn render(shares: &[ShareConfig], gid: u32) -> String {
    let mut out = String::from("# Written by enzimOS Server; changes here are replaced.\n");
    for share in shares {
        let Some(export) = &share.nfs else {
            continue;
        };
        let mode = if export.read_only || share.read_only {
            "ro"
        } else {
            "rw"
        };
        let options = format!(
            "{mode},sync,no_subtree_check,all_squash,anonuid={NOBODY},anongid={gid},insecure,sec=sys,fsid={}",
            fsid(&share.name)
        );
        let clients: Vec<String> = export
            .clients
            .iter()
            .map(|c| format!("{c}({options})"))
            .collect();
        out.push_str(&format!("\"{}\" {}\n", share.path, clients.join(" ")));
    }
    out
}

fn shares_gid() -> Result<u32, Refusal> {
    run(
        "share-config-failed",
        "getent",
        &["group", super::shares::GROUP],
    )?
    .split(':')
    .nth(2)
    .and_then(|g| g.trim().parse().ok())
    .ok_or_else(|| Refusal("share-config-failed", "no shares group".into()))
}

/// Ensures `/etc/exports.d/enzimos-server.exports` is a symlink to the tmpfs
/// `RUNTIME_EXPORTS` file and that `RUNTIME_EXPORTS` exists (empty header-only
/// if not yet written). Safe to call unconditionally at early boot BEFORE
/// durable state or group lookups so a first upgrade can never expose stale
/// persistent NFS exports from `/etc/exports.d`.
pub fn ensure_runtime_exports_symlink() -> Result<(), Refusal> {
    ensure_runtime_exports_symlink_at(
        std::path::Path::new(RUNTIME_EXPORTS),
        std::path::Path::new(EXPORTS),
    )
}

pub fn ensure_runtime_exports_symlink_at(
    runtime_path: &std::path::Path,
    link_path: &std::path::Path,
) -> Result<(), Refusal> {
    if let Some(parent) = runtime_path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| Refusal("share-config-failed", e.to_string()))?;
    }
    if let Some(parent) = link_path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| Refusal("share-config-failed", e.to_string()))?;
    }
    if !runtime_path.exists() {
        let tmp = runtime_path.with_extension("exports.new");
        std::fs::write(
            &tmp,
            "# Written by enzimOS Server; changes here are replaced.\n",
        )
        .map_err(|e| Refusal("share-config-failed", e.to_string()))?;
        std::fs::rename(&tmp, runtime_path)
            .map_err(|e| Refusal("share-config-failed", e.to_string()))?;
    }
    let already_linked = std::fs::read_link(link_path).is_ok_and(|p| p == runtime_path);
    if !already_linked {
        let _ = std::fs::remove_file(link_path);
        std::os::unix::fs::symlink(runtime_path, link_path)
            .map_err(|e| Refusal("share-config-failed", e.to_string()))?;
    }
    Ok(())
}

/// Writes the NFS exports file into tmpfs (`RUNTIME_EXPORTS`) and migrates
/// `/etc/exports.d/enzimos-server.exports` to a symlink pointing at it so
/// cold boot always starts with zero stale NFS exports. Safe to call during
/// early boot (`Before=nfsv4-server.service`) without invoking `systemctl`.
pub fn write_runtime_exports(shares: &[ShareConfig]) -> Result<(), Refusal> {
    ensure_runtime_exports_symlink()?;
    let gid = shares_gid()?;
    let temporary = format!("{RUNTIME_EXPORTS}.new");
    std::fs::write(&temporary, render(shares, gid))
        .map_err(|e| Refusal("share-config-failed", e.to_string()))?;
    std::fs::rename(&temporary, RUNTIME_EXPORTS)
        .map_err(|e| Refusal("share-config-failed", e.to_string()))?;
    Ok(())
}

/// Writes the exports and runs the NFS server while something is exported.
pub fn apply(shares: &[ShareConfig]) -> Result<(), Refusal> {
    let exported = shares.iter().any(|s| s.nfs.is_some());
    write_runtime_exports(shares)?;
    let service = if exported {
        "--add-service=nfs"
    } else {
        "--remove-service=nfs"
    };
    if try_run("systemctl", &["is-active", "--quiet", "firewalld.service"]).is_some() {
        let _ = try_run("firewall-cmd", &["--zone=enzimos-server", service]);
        let _ = try_run(
            "firewall-cmd",
            &["--permanent", "--zone=enzimos-server", service],
        );
    } else {
        let _ = try_run("firewall-offline-cmd", &["--zone=enzimos-server", service]);
    }
    if exported {
        run(
            "share-config-failed",
            "systemctl",
            &["enable", "--now", SERVICE],
        )?;
        run("share-config-failed", "exportfs", &["-ra"])?;
    } else if try_run("systemctl", &["is-active", "--quiet", SERVICE]).is_some() {
        let _ = try_run("exportfs", &["-ra"]);
        let _ = try_run("systemctl", &["disable", "--now", SERVICE]);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn share(name: &str, nfs: Option<NfsExport>) -> ShareConfig {
        ShareConfig {
            name: name.into(),
            path: format!("/srv/pools/tank/{name}"),
            source: format!("tank/{name}"),
            read_only: false,
            access: vec![],
            groups: vec![],
            nfs,
            time_machine: None,
            previous_versions: None,
            recycle_days: 0,
            guest: None,
        }
    }

    #[test]
    fn clients_are_addresses_or_networks() {
        for good in ["192.168.1.0/24", "10.0.0.5", "fd00::/64", "2001:db8::1"] {
            assert!(valid_client(good), "{good}");
        }
        for bad in [
            "0.0.0.0/0",
            "*",
            "host.lan",
            "10.0.0.0/33",
            "192.168.1.0/",
            "",
        ] {
            assert!(!valid_client(bad), "{bad}");
        }
    }

    #[test]
    fn exports_squash_every_client_into_the_shares_group() {
        let shares = vec![
            share(
                "media",
                Some(NfsExport {
                    clients: vec!["192.168.1.0/24".into(), "10.0.0.5".into()],
                    read_only: false,
                }),
            ),
            share("private", None),
            share(
                "archive",
                Some(NfsExport {
                    clients: vec!["192.168.1.0/24".into()],
                    read_only: true,
                }),
            ),
        ];
        let out = render(&shares, 970);
        let lines: Vec<&str> = out.lines().skip(1).collect();
        assert_eq!(lines.len(), 2);
        let options = format!(
            "rw,sync,no_subtree_check,all_squash,anonuid=65534,anongid=970,insecure,sec=sys,fsid={}",
            fsid("media")
        );
        assert_eq!(
            lines[0],
            format!("\"/srv/pools/tank/media\" 192.168.1.0/24({options}) 10.0.0.5({options})")
        );
        assert!(lines[1].starts_with("\"/srv/pools/tank/archive\" 192.168.1.0/24(ro,"));
        assert_ne!(fsid("media"), fsid("archive"));
        assert_ne!(fsid(""), 0);
    }

    #[test]
    fn ensure_runtime_exports_symlink_replaces_stale_regular_file() {
        let dir = tempfile::tempdir().unwrap();
        let runtime = dir.path().join("run/nfs-exports.exports");
        let etc_link = dir.path().join("etc/exports.d/enzimos-server.exports");
        std::fs::create_dir_all(etc_link.parent().unwrap()).unwrap();
        std::fs::write(&etc_link, "\"/srv/pools/vault/secret\" 10.0.0.0/8(rw)\n").unwrap();

        ensure_runtime_exports_symlink_at(&runtime, &etc_link).unwrap();

        assert_eq!(std::fs::read_link(&etc_link).unwrap(), runtime);
        let contents = std::fs::read_to_string(&etc_link).unwrap();
        assert!(!contents.contains("/srv/pools/vault/secret"));
    }
}
