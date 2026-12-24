use super::{
    ESP_LINUX, RESTORE, RESTORE_IMAGE, ROOT, Top, confirmed_boot, current_subvolume,
    delete_subvolume, refuse, run, state,
};
use crate::operation::Refusal;
use crate::storage::smart_pools::{IntentMount, Store};
use crate::storage::state::{Durable, StateFiles};
use serde_json::{Value, json};
use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

const STAGE: &str = "@factory-reset";
const MARKER: &str = "var/lib/enzimos-server-system/reset-cleanup";
static COMMITTED: AtomicBool = AtomicBool::new(false);

pub(crate) fn committed() -> bool {
    COMMITTED.load(Ordering::Acquire)
}

fn failed(e: impl std::fmt::Display) -> Refusal {
    refuse("reset-failed", e.to_string())
}

fn remove(path: &Path) -> std::io::Result<()> {
    match path.symlink_metadata() {
        Ok(m) if m.is_dir() => crate::rooms::remove(path).map_err(std::io::Error::other),
        Ok(_) => fs::remove_file(path),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

fn retain(dir: &Path, keep: &[&str]) -> std::io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        if !keep.iter().any(|name| entry.file_name() == *name) {
            remove(&entry.path())?;
        }
    }
    Ok(())
}

fn prepare(root: &Path, smart: bool) -> Result<(), Refusal> {
    let api = root.join("var/lib/enzimos-server");
    let system = root.join("var/lib/enzimos-server-system");
    let storage = StateFiles::new(system.join("storage.json"), root.join("run/imports.json"));
    let passwd = std::fs::read_to_string(root.join("etc/passwd")).unwrap_or_default();
    let last_uid = crate::config_backup::accounts(&passwd)
        .into_iter()
        .map(|a| a.1)
        .max();
    storage.update_durable(|data| {
        for share in &mut data.shares {
            share.access.clear();
            share.groups.clear();
            share.guest = None;
            share.nfs = None;
        }
        *data = Durable {
            pools: std::mem::take(&mut data.pools),
            shares: std::mem::take(&mut data.shares),
            backups: data.backups.take(),
            // The files in the pools keep the IDs of the accounts removed here.
            retired_uid: data.retired_uid.max(last_uid),
            ..Default::default()
        };
        Ok(())
    })?;
    retain(&api, &["install.json"]).map_err(failed)?;
    retain(
        &system,
        &[
            "boot",
            "storage.json",
            "pool-keys",
            "snapraid",
            "tpm-seal-pending",
            "update",
        ],
    )
    .map_err(failed)?;
    if system.join("update").try_exists().map_err(failed)? {
        retain(&system.join("update"), &["installed.json"]).map_err(failed)?;
    }
    crate::vms::trust::retire_roots(root).map_err(failed)?;
    // Remove libvirt's persistent domains and autostart links, leaving
    // network definitions and the pool's disk images alone.
    let domains = root.join("etc/libvirt/qemu");
    if domains.try_exists().map_err(failed)? {
        retain(&domains, &["networks"]).map_err(failed)?;
    }
    for path in [
        "etc/samba/smb.conf",
        "etc/avahi/services/enzimos-server-smb.service",
        "etc/wireguard/enzimos-vpn.conf",
        "etc/systemd/logind.conf.d/50-enzimos-server-power-key.conf",
        "etc/nut/ups.conf",
        "etc/nut/upsd.users",
        "etc/nut/upsmon.conf",
        "etc/nut/upsd.conf",
        "etc/nut/nut.conf",
        "var/lib/samba/private/passdb.tdb",
        "var/lib/enzimos-server-ai",
        "var/lib/enzimos-server-agents",
        "var/lib/enzimos-server-programs",
        "etc/docker/daemon.json",
        "etc/systemd/system/multi-user.target.wants/docker.service",
        "etc/systemd/system/sockets.target.wants/docker.socket",
        "etc/NetworkManager/system-connections",
        "var/lib/NetworkManager",
        "etc/localtime",
    ] {
        remove(&root.join(path)).map_err(failed)?;
    }
    let passwd = fs::read_to_string(root.join("etc/passwd")).map_err(failed)?;
    for row in passwd.lines() {
        let fields: Vec<_> = row.split(':').collect();
        if fields.len() == 7
            && (fields[4] == crate::storage::shares::COMMENT
                || fields[4] == crate::rooms::COMMENT
                || fields[4].starts_with("enzimos-ssh-"))
        {
            if fields[4].starts_with("enzimos-ssh-")
                && fields[5] == format!("/home/{}", fields[0])
                && !fields[0].contains('/')
                && !matches!(fields[0], "" | "." | "..")
            {
                remove(&root.join("home").join(fields[0])).map_err(failed)?;
            }
            run(
                "userdel",
                &["--prefix", &root.to_string_lossy(), "--", fields[0]],
            )?;
        }
    }
    for name in ["passwd-", "shadow-", "group-", "gshadow-"] {
        remove(&root.join("etc").join(name)).map_err(failed)?;
    }
    fs::write(root.join(MARKER), if smart { "smart" } else { "pending" }).map_err(failed)
}

pub(crate) fn request(
    hostname: &str,
    apply: bool,
    mount: Option<IntentMount>,
) -> Result<Value, Refusal> {
    if hostname.is_empty()
        || fs::read_to_string("/proc/sys/kernel/hostname")
            .map_err(failed)?
            .trim()
            != hostname
    {
        return Err(refuse("hostname-mismatch", "Type the exact server name"));
    }
    crate::vms::bootctl::refuse_while_pending()?;
    if committed()
        || current_subvolume().as_deref() != Some(ROOT)
        || !confirmed_boot(Path::new(ESP_LINUX))
        || (state("journal.json").try_exists().map_err(failed)?
            && super::read_json::<super::Journal>(&state("journal.json"))
                .is_none_or(|j| j.phase != super::Phase::Done))
        || !Path::new("/var/lib/enzimos-server-system/setup-closed").is_file()
    {
        return Err(refuse(
            "reset-unavailable",
            "Reset requires a configured server on a confirmed system boot",
        ));
    }
    drop(crate::automation::authority::Guard::open().map_err(failed)?);
    let data = StateFiles::system().durable_checked()?;
    let smart = mount
        .clone()
        .map(|m| Store::review(m)?.reset_inventory())
        .transpose()?
        .unwrap_or_default();
    let preview = json!({
        "applied": apply,
        "erased": [
            "accounts, sessions, alerts and dashboard history",
            "SSH and VPN keys, TLS certificates and device pairings",
            "sandboxes with everything in them",
            "app configuration, active VM definitions and autostart, automation scripts and credentials",
            "network profiles, time zone, UPS, power and maintenance settings",
            "share permissions, Smart Pool account grants, network exports and remote mount credentials",
            "custom update source and system restore point"
        ],
        "kept": [
            "server name, installed system, Secure Boot and disk unlock keys",
            "storage pools, Smart Pools and their folders, pool keys, datasets, share definitions and data",
            "app data and virtual disks on storage pools; old VM configurations require manual import",
            "system logs and automation audit history"
        ],
        "smartPools":smart,
        "pools": data.pools.iter().map(|p|&p.name).chain(smart.iter()).collect::<Vec<_>>(),
        "shares": data.shares.iter().map(|s|&s.name).collect::<Vec<_>>()
    });
    if !apply {
        return Ok(preview);
    }
    let top = Top::mount()?;
    let staged = top.path(STAGE);
    if staged.try_exists().map_err(failed)? {
        return Err(refuse(
            "reset-unavailable",
            "A previous reset needs cleanup",
        ));
    }
    super::write_json(&state("reset-preparing"), &true)?;
    run(
        "btrfs",
        &["subvolume", "snapshot", "/", &staged.to_string_lossy()],
    )?;
    // Only the snapshot is edited. The signed boot entry always names @, even
    // if power is lost during the exchange.
    let result = (|| {
        prepare(&staged, mount.is_some())?;
        run("sync", &[])?;
        rustix::fs::renameat_with(
            rustix::fs::CWD,
            &staged,
            rustix::fs::CWD,
            top.path(ROOT),
            rustix::fs::RenameFlags::EXCHANGE,
        )
        .map_err(failed)?;
        Ok::<_, Refusal>(())
    })();
    if let Err(e) = result {
        delete_subvolume(&top, STAGE)?;
        remove(&state("reset-preparing")).map_err(failed)?;
        return Err(e);
    }
    COMMITTED.store(true, Ordering::Release);
    tracing::warn!("factory reset committed; restarting into setup");
    run("sync", &[])?;
    if let Err(e) = retire_restore(&top) {
        tracing::error!(%e,"retrying restore point removal on startup");
    }
    run(
        "systemd-run",
        &[
            "--on-active=4",
            "--unit=enzimos-server-reset-restart",
            "systemctl",
            "reboot",
        ],
    )
    .or_else(|_| run("systemctl", &["--no-block", "reboot"]))?;
    Ok(preview)
}

// Never retire the fallback until the new @ and cleanup marker are durable.
fn retire_restore(top: &Top) -> Result<(), Refusal> {
    remove(&Path::new(ESP_LINUX).join(RESTORE_IMAGE)).map_err(failed)?;
    run("sync", &[])?;
    delete_subvolume(top, RESTORE)
}

fn discard_retired_root() -> Result<(), Refusal> {
    let top = Top::mount()?;
    let old = top.path(STAGE);
    if old.try_exists().map_err(failed)? {
        // systemd creates empty subvolumes here. A snapshot omits them,
        // and their parent cannot be deleted while they exist.
        for child in ["var/lib/machines", "var/lib/portables"] {
            let path = old.join(child);
            if path.is_dir()
                && fs::read_dir(&path).map_err(failed)?.next().is_none()
                && run("btrfs", &["subvolume", "show", &path.to_string_lossy()]).is_ok()
            {
                run("btrfs", &["subvolume", "delete", &path.to_string_lossy()])?;
            }
        }
        // Agent programs can have made subvolumes too.
        remove(&old.join("var/lib/enzimos-server-agents")).map_err(failed)?;
        delete_subvolume(&top, STAGE)?;
    }
    run("sync", &[])?;
    Ok(())
}

pub fn finish(mount: Option<IntentMount>) -> Result<(), Refusal> {
    let marker = Path::new("/").join(MARKER);
    let preparing = state("reset-preparing");
    // Only the exchanged @ carries the cleanup marker. Revoke automation
    // once, before the scheduler or the setup grant can start.
    if marker.try_exists().map_err(failed)? {
        if current_subvolume().as_deref() != Some(ROOT) {
            return Err(refuse("reset-pending", "Restart to finish the reset"));
        }
        retire_restore(&Top::mount()?)?;
        if fs::read(&marker).map_err(failed)? == b"smart" {
            Store::open(mount.ok_or_else(|| failed("Smart Pool ledger unavailable"))?)?
                .revoke_all_grants()?;
        }
        let _guard = crate::automation::authority::Guard::open().map_err(failed)?;
        retain(
            Path::new(crate::automation::authority::DIR),
            &["audit.jsonl", "audit.previous"],
        )
        .map_err(failed)?;
        // They can be on a subvolume of their own, which no snapshot of @ holds.
        super::stop_sandboxes();
        let sandboxes = Path::new("/var/lib/enzimos-sandboxes");
        if sandboxes.try_exists().map_err(failed)? {
            retain(sandboxes, &[]).map_err(failed)?;
        }
        run("sync", &[])?;
        fs::rename(&marker, marker.with_extension("retired")).map_err(failed)?;
    }
    let retired = marker.with_extension("retired");
    if preparing.try_exists().map_err(failed)? || retired.try_exists().map_err(failed)? {
        if current_subvolume().as_deref() != Some(ROOT) {
            return Err(refuse("reset-pending", "Restart to finish the reset"));
        }
        // Failure to reclaim an unbootable snapshot must not lock out setup.
        if let Err(e) = discard_retired_root() {
            tracing::error!(%e,"retrying factory reset snapshot cleanup next boot");
        } else {
            remove(&preparing).map_err(failed)?;
            remove(&retired).map_err(failed)?;
            tracing::info!("factory reset snapshot cleanup completed");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reset_keeps_storage_and_revokes_old_grants() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let api = root.join("var/lib/enzimos-server");
        let system = root.join("var/lib/enzimos-server-system");
        for path in [
            api.join("tls"),
            system.join("boot"),
            system.join("pool-keys"),
            system.join("apps"),
            root.join("etc/libvirt/qemu/networks"),
        ] {
            fs::create_dir_all(path).unwrap();
        }
        fs::write(root.join("etc/passwd"), "").unwrap();
        fs::write(system.join("setup-closed"), "").unwrap();
        let state = system.join("storage.json");
        fs::write(&state,serde_json::to_vec(&json!({
            "pools":[{"name":"tank","kind":"btrfs","layout":"single","disks":["one"],"datasets":["tank/docs"]}],
            "shares":[{"name":"docs","path":"/srv/pools/tank/docs","source":"tank/docs","readOnly":false,"access":[{"user":"owner","level":"read"}],"groups":[{"group":"g1","level":"read"}]}],
            "groups":[{"id":"g1","name":"Family","members":["owner"]}]
        })).unwrap()).unwrap();
        fs::write(root.join("etc/libvirt/qemu/old.xml"), "old").unwrap();
        prepare(root, true).unwrap();
        assert!(!root.join("etc/libvirt/qemu/old.xml").exists());
        assert!(root.join("etc/libvirt/qemu/networks").exists());
        assert!(system.join("vm-owner").exists());
        assert_eq!(fs::read(root.join(MARKER)).unwrap(), b"smart");
        let data = StateFiles::new(state, root.join("runtime"))
            .durable_checked()
            .unwrap();
        assert_eq!(data.pools[0].datasets, ["tank/docs"]);
        assert_eq!(data.shares[0].name, "docs");
        assert!(data.shares[0].access.is_empty() && data.shares[0].groups.is_empty());
        assert!(system.join("boot").exists() && system.join("pool-keys").exists());
        assert!(
            !api.join("tls").exists()
                && !system.join("setup-closed").exists()
                && !system.join("apps").exists()
        );
    }
}
