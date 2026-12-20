//! The installation plan: the boot disk, the host name and the network. Pure
//! functions of what was read, so the rules are tested without disks.

use std::net::Ipv4Addr;

use enzimos_server_protocol::{DiskRole, StorageDisk};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// A boot disk smaller than this cannot hold the system and its updates.
pub const MINIMUM_DISK: u64 = 16 * 1024 * 1024 * 1024;

/// Whether a disk can become the boot disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Eligibility {
    /// Nothing on it.
    Empty,
    /// It holds data, described; erasing it needs its serial number typed.
    HasData(String),
    /// It cannot be chosen, and why.
    Refused(String),
}

/// What a disk holds, in a few words.
pub fn describe(role: &DiskRole) -> String {
    match role {
        DiskRole::Empty => "nothing".into(),
        DiskRole::System => "the running installer".into(),
        DiskRole::Pool { pool } => format!("the enzimOS Server pool “{pool}”"),
        DiskRole::ZfsMember { pool, .. } => {
            format!("the ZFS pool “{pool}” (TrueNAS, Proxmox or similar)")
        }
        DiskRole::UnraidData {
            encrypted: true, ..
        } => "an encrypted Unraid data disk".into(),
        DiskRole::UnraidData { filesystem, .. } => format!("an Unraid data disk ({filesystem})"),
        DiskRole::UnraidParity => "probably an Unraid parity disk".into(),
        DiskRole::UnraidFlash { server_name, .. } => {
            format!("the Unraid flash drive of “{server_name}”")
        }
        DiskRole::ProxmoxLvmThin { volume_group } => {
            format!("the Proxmox volume group “{volume_group}”")
        }
        DiskRole::PlainData { filesystem, label } if label.is_empty() => {
            format!("a {filesystem} file system")
        }
        DiskRole::PlainData { filesystem, label } => {
            format!("a {filesystem} file system “{label}”")
        }
        DiskRole::InUse { reason } => format!("something in use ({reason})"),
        DiskRole::Unknown { reason } => format!("unknown contents ({reason})"),
    }
}

/// Whether `disk` can be the boot disk; `mounted` is true when anything on it
/// is mounted, such as the installer medium itself.
pub fn eligibility(disk: &StorageDisk, mounted: bool) -> Eligibility {
    if mounted || disk.role == DiskRole::System || matches!(disk.role, DiskRole::InUse { .. }) {
        return Eligibility::Refused("it is in use by the installer".into());
    }
    if disk.by_id.is_empty() {
        return Eligibility::Refused("it has no stable identity".into());
    }
    if disk.disk.size_bytes < MINIMUM_DISK {
        return Eligibility::Refused("it is smaller than 16 GB".into());
    }
    match &disk.role {
        DiskRole::Empty => Eligibility::Empty,
        role => Eligibility::HasData(describe(role)),
    }
}

/// How the server gets its address.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", tag = "mode")]
pub enum Network {
    /// From the router.
    Automatic,
    /// A fixed address such as `192.168.2.20/24`.
    Fixed {
        address: String,
        gateway: String,
        #[serde(default)]
        dns: Vec<String>,
    },
}

/// What the person chose, or an answers file for unattended installs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Answers {
    /// The boot disk, as its `/dev/disk/by-id/` path.
    pub disk: String,
    pub hostname: String,
    pub network: Network,
    /// The disk's serial number, typed to erase a disk that holds data.
    #[serde(default)]
    pub erase: Option<String>,
    /// After an unattended install: `reboot`, `poweroff` or nothing.
    #[serde(default)]
    pub after: Option<String>,
}

/// A disk the installation leaves alone.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Untouched {
    pub by_id: String,
    pub model: String,
    pub serial: String,
    pub holds: String,
}

/// The reviewed plan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Plan {
    pub by_id: String,
    /// `/dev/sda`, as found when the plan was made; checked again before use.
    pub device: String,
    pub model: String,
    pub serial: String,
    pub size_bytes: u64,
    pub erases: Option<String>,
    pub hostname: String,
    pub network: Network,
    pub untouched: Vec<Untouched>,
}

/// A host name: one lower-case label of letters, digits and hyphens.
pub fn hostname(value: &str) -> Result<String, String> {
    let value = value.trim().to_ascii_lowercase();
    let ok = (1..=63).contains(&value.len())
        && !value.starts_with('-')
        && !value.ends_with('-')
        && value
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && !value.bytes().all(|b| b.is_ascii_digit())
        && value != "localhost";
    if ok {
        Ok(value)
    } else {
        Err("Use letters, digits and hyphens, such as “tower”.".into())
    }
}

fn ipv4(value: &str) -> Result<Ipv4Addr, String> {
    let address: Ipv4Addr = value
        .trim()
        .parse()
        .map_err(|_| format!("“{value}” is not an address such as 192.168.2.20"))?;
    if address.is_unspecified() || address.is_broadcast() || address.is_multicast() {
        return Err(format!("“{value}” cannot be used"));
    }
    Ok(address)
}

/// Checks a fixed address: `ADDRESS/PREFIX` with a gateway in that network.
pub fn check_network(network: &Network) -> Result<(), String> {
    let Network::Fixed {
        address,
        gateway,
        dns,
    } = network
    else {
        return Ok(());
    };
    let (host, prefix) = address
        .split_once('/')
        .ok_or("Give the address with its prefix, such as 192.168.2.20/24.")?;
    let host = ipv4(host)?;
    let prefix: u32 = prefix
        .parse()
        .ok()
        .filter(|p| (8..=30).contains(p))
        .ok_or("The prefix must be between 8 and 30, such as 24.")?;
    let gateway = ipv4(gateway)?;
    let mask = u32::MAX << (32 - prefix);
    if u32::from(host) & mask != u32::from(gateway) & mask || host == gateway {
        return Err("The gateway must be another address in the same network.".into());
    }
    for server in dns {
        ipv4(server)?;
    }
    Ok(())
}

/// Builds the plan from the disks (each with whether it is mounted) and the
/// answers.
pub fn plan(disks: &[(StorageDisk, bool)], answers: &Answers) -> Result<Plan, String> {
    let (chosen, mounted) = disks
        .iter()
        .find(|(d, _)| !d.by_id.is_empty() && d.by_id == answers.disk)
        .ok_or_else(|| format!("No disk {} was found.", answers.disk))?;
    let erases = match eligibility(chosen, *mounted) {
        Eligibility::Refused(why) => {
            return Err(format!("This disk cannot be used: {why}."));
        }
        Eligibility::Empty => None,
        Eligibility::HasData(holds) => {
            let typed = answers.erase.as_deref().map(str::trim).unwrap_or_default();
            if chosen.disk.serial.is_empty() || typed != chosen.disk.serial {
                return Err(format!(
                    "This disk holds {holds}. Type its serial number to erase it."
                ));
            }
            Some(holds)
        }
    };
    check_network(&answers.network)?;
    let untouched = disks
        .iter()
        .filter(|(d, _)| d.by_id != chosen.by_id)
        .map(|(d, _)| Untouched {
            by_id: d.by_id.clone(),
            model: d.disk.model.clone(),
            serial: d.disk.serial.clone(),
            holds: describe(&d.role),
        })
        .collect();
    Ok(Plan {
        by_id: chosen.by_id.clone(),
        device: format!("/dev/{}", chosen.disk.name),
        model: chosen.disk.model.clone(),
        serial: chosen.disk.serial.clone(),
        size_bytes: chosen.disk.size_bytes,
        erases,
        hostname: hostname(&answers.hostname)?,
        network: answers.network.clone(),
        untouched,
    })
}

/// The new partition table: an EFI system partition and the root.
pub const PARTITIONS: &str = "label: gpt\n\
size=1GiB, type=uefi, name=\"EFI system\"\n\
type=linux, name=\"enzimOS Server\"\n";

/// The device of partition `number` on `device`.
pub fn partition(device: &str, number: u32) -> String {
    if device.ends_with(|c: char| c.is_ascii_digit()) {
        format!("{device}p{number}")
    } else {
        format!("{device}{number}")
    }
}

/// The name of the unlocked system partition.
pub const ROOT_MAPPING: &str = "enzimos-root";

/// The kernel command line in the unified kernel image: unlock the encrypted
/// system partition `luks_uuid` through the TPM (or the recovery key), and
/// lock the kernel down so root can't change it, keeping Secure Boot's
/// protection after boot.
pub fn kernel_options(luks_uuid: &str) -> String {
    format!(
        "rd.luks.name={luks_uuid}={ROOT_MAPPING} rd.luks.options={luks_uuid}=tpm2-device=auto,discard \
         root=/dev/mapper/{ROOT_MAPPING} rootflags=subvol=@ rw quiet lockdown=integrity\n"
    )
}

/// The btrfs subvolumes of the system partition, with where they are
/// mounted. `@` is the operating system and the only one a restore point
/// copies; a rollback must never revive revoked automation grants or
/// storage intents, and logs and caches keep their own history.
pub const SUBVOLUMES: [(&str, &str); 5] = [
    ("@", "/"),
    ("@var-log", "/var/log"),
    ("@var-cache", "/var/cache"),
    ("@automation", "/var/lib/enzimos-server-automation"),
    ("@storage-intents", INTENTS),
];

pub const INTENTS: &str = "/var/lib/enzimos-server-storage";

/// Only fresh installations receive a pinned identity and service drop-in.
/// The system service independently verifies UUID, mount ID and root path.
pub fn storage_config(root: &str, sub: &str) -> Result<(String, String, String), String> {
    let spec = format!("{root}/{sub}");
    let m = enzimos_server_system::storage::smart_pools::backend::mount(&spec)
        .map_err(|_| "invalid storage mount identity".to_owned())?;
    if m.subvolume_id.to_string() != sub {
        return Err("noncanonical storage ID".into());
    }
    let service = format!(
        "[Unit]\nAfter=local-fs.target\n[Service]\nExecStart=\nExecStart=/usr/lib/enzimos-server/enzimos-server-system --state-dir /var/lib/enzimos-server-system --allow-user enzimos-server --smart-pools {spec}\n"
    );
    let lvm = format!(
        "global {{ system_id_source = \"lvmlocal\" event_activation = 0 }}\nlocal {{ system_id = \"ez{root}\" }}\nactivation {{ auto_activation_volume_list = [ ] }}\n"
    );
    Ok((spec, service, lvm))
}

const BTRFS_OPTIONS: &str = "rw,relatime,compress=zstd:1";

/// `/etc/fstab`. The root line names no subvolume: the kernel command line
/// does (`rootflags=subvol=…`), so the restore point mounts as `/` too.
pub fn fstab(root_uuid: &str, esp_uuid: &str) -> String {
    let mut out = format!("UUID={root_uuid} / btrfs {BTRFS_OPTIONS} 0 0\n");
    for (name, path) in &SUBVOLUMES[1..] {
        out.push_str(&format!(
            "UUID={root_uuid} {path} btrfs {BTRFS_OPTIONS},subvol=/{name} 0 0\n"
        ));
    }
    out.push_str(&format!(
        "UUID={esp_uuid} /boot vfat rw,relatime,umask=0077 0 2\n"
    ));
    out
}

/// `/etc/pacman.conf`: the server's own repository first, then Arch's from
/// the archive snapshot of the installed release. Updates change only the
/// two included files.
pub const PACMAN_CONF: &str = "[options]\nArchitecture = auto\nSigLevel = Required DatabaseOptional\n\
LocalFileSigLevel = Optional\nHoldPkg = pacman glibc\n\n\
[enzimos-server]\nSigLevel = Required DatabaseRequired\nInclude = /etc/pacman.d/enzimos-server-repository\n\n\
[core]\nInclude = /etc/pacman.d/enzimos-server-archive\n\n\
[extra]\nInclude = /etc/pacman.d/enzimos-server-archive\n";

fn url_ok(url: &str) -> bool {
    url.strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .is_some_and(|r| {
            !r.is_empty()
                && r.len() < 400
                && r.chars()
                    .all(|c| c.is_ascii_alphanumeric() || "-._~/:%$".contains(c))
        })
}

/// From the medium's verified channel file: the two pacman includes and the
/// installed release record.
pub fn channel_files(channel: &serde_json::Value) -> Result<(String, String, Value), String> {
    let text = |key: &str| {
        channel[key]
            .as_str()
            .filter(|v| !v.is_empty())
            .ok_or(format!("the channel has no {key}"))
    };
    let (arch, repository) = (text("arch")?, text("repository")?);
    if channel["schema"] != 1 || !url_ok(arch) || !url_ok(repository) {
        return Err("the medium's update channel is not valid".into());
    }
    let sequence = channel["sequence"]
        .as_u64()
        .ok_or("the channel has no sequence")?;
    Ok((
        format!("Server = {}\n", repository.trim_end_matches('/')),
        format!("Server = {}/$repo/os/$arch\n", arch.trim_end_matches('/')),
        serde_json::json!({ "channel": text("channel")?, "sequence": sequence, "released": text("released")? }),
    ))
}

/// The recovery key in `systemd-cryptenroll --recovery-key` output: eight
/// groups of eight modhex characters.
pub fn recovery_key(output: &str) -> Option<String> {
    output.split_whitespace().find_map(|word| {
        let groups: Vec<&str> = word.split('-').collect();
        let modhex = |g: &&str| g.len() == 8 && g.bytes().all(|b| b"cbdefghijklnrtuv".contains(&b));
        (groups.len() == 8 && groups.iter().all(modhex)).then(|| word.to_owned())
    })
}

/// The NetworkManager profile for a fixed address; `None` for automatic.
pub fn connection(network: &Network) -> Option<String> {
    let Network::Fixed {
        address,
        gateway,
        dns,
    } = network
    else {
        return None;
    };
    let dns = if dns.is_empty() {
        gateway.clone()
    } else {
        dns.join(";")
    };
    Some(format!(
        "[connection]\nid=enzimOS Server\ntype=ethernet\nautoconnect=true\n\n\
[ipv4]\nmethod=manual\naddress1={address},{gateway}\ndns={dns};\n\n\
[ipv6]\nmethod=auto\n"
    ))
}

/// What the installation records about itself.
pub fn receipt(plan: &Plan, media: &Value, finished_unix: u64) -> Value {
    json!({
        "schema": 1,
        "media": media,
        "bootDisk": {
            "byId": plan.by_id,
            "model": plan.model,
            "serial": plan.serial,
            "sizeBytes": plan.size_bytes,
            "erased": plan.erases,
        },
        "untouched": plan.untouched,
        "hostname": plan.hostname,
        "network": plan.network,
        "finishedUnix": finished_unix,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use enzimos_server_protocol::{Disk, DiskHealth};

    fn disk(name: &str, serial: &str, size: u64, role: DiskRole) -> StorageDisk {
        StorageDisk {
            disk: Disk {
                name: name.into(),
                id: serial.into(),
                model: "Disk".into(),
                serial: serial.into(),
                size_bytes: size,
                rotational: false,
                transport: "sata".into(),
                health: DiskHealth::Good,
                health_notes: vec![],
                temperature_celsius: None,
                power_on_hours: None,
                asleep: false,
                slot: None,
            },
            role,
            by_id: format!("/dev/disk/by-id/ata-{serial}"),
            identity_shared: false,
        }
    }

    const GB: u64 = 1_000_000_000;

    fn disks() -> Vec<(StorageDisk, bool)> {
        vec![
            (disk("sda", "BOOT1", 64 * GB, DiskRole::Empty), false),
            (
                disk(
                    "sdb",
                    "DATA1",
                    4000 * GB,
                    DiskRole::ZfsMember {
                        pool: "tank".into(),
                        guid: "1".into(),
                        last_host: "truenas".into(),
                    },
                ),
                false,
            ),
            (disk("sdc", "USB1", 32 * GB, DiskRole::Empty), true),
            (disk("sdd", "TINY", 8 * GB, DiskRole::Empty), false),
        ]
    }

    fn answers(disk: &str) -> Answers {
        Answers {
            disk: format!("/dev/disk/by-id/ata-{disk}"),
            hostname: "Tower".into(),
            network: Network::Automatic,
            erase: None,
            after: None,
        }
    }

    #[test]
    fn an_empty_disk_is_planned_and_every_other_disk_is_left_alone() {
        let plan = plan(&disks(), &answers("BOOT1")).unwrap();
        assert_eq!(plan.device, "/dev/sda");
        assert_eq!(plan.hostname, "tower");
        assert_eq!(plan.erases, None);
        let untouched: Vec<_> = plan.untouched.iter().map(|u| u.serial.as_str()).collect();
        assert_eq!(untouched, ["DATA1", "USB1", "TINY"]);
        assert!(plan.untouched[0].holds.contains("tank"));
    }

    #[test]
    fn a_disk_with_data_needs_its_serial_typed() {
        let mut a = answers("DATA1");
        assert!(plan(&disks(), &a).unwrap_err().contains("serial"));
        a.erase = Some("DATA2".into());
        assert!(plan(&disks(), &a).is_err());
        a.erase = Some(" DATA1 ".into());
        let plan = plan(&disks(), &a).unwrap();
        assert!(plan.erases.unwrap().contains("tank"));
    }

    #[test]
    fn the_medium_small_and_unknown_disks_are_refused() {
        assert!(
            plan(&disks(), &answers("USB1"))
                .unwrap_err()
                .contains("in use")
        );
        assert!(
            plan(&disks(), &answers("TINY"))
                .unwrap_err()
                .contains("16 GB")
        );
        assert!(
            plan(&disks(), &answers("NONE"))
                .unwrap_err()
                .contains("No disk")
        );
        let mut system = disks();
        system[0].0.role = DiskRole::System;
        assert!(plan(&system, &answers("BOOT1")).is_err());
    }

    #[test]
    fn host_names_and_fixed_addresses_are_checked() {
        assert_eq!(hostname(" Tower ").unwrap(), "tower");
        for bad in [
            "",
            "-a",
            "a-",
            "tower.local",
            "a b",
            "localhost",
            "123",
            &"a".repeat(64),
        ] {
            assert!(hostname(bad).is_err(), "{bad}");
        }
        let fixed = |address: &str, gateway: &str| Network::Fixed {
            address: address.into(),
            gateway: gateway.into(),
            dns: vec!["192.168.2.1".into()],
        };
        assert!(check_network(&fixed("192.168.2.20/24", "192.168.2.1")).is_ok());
        assert!(check_network(&fixed("192.168.2.20", "192.168.2.1")).is_err());
        assert!(check_network(&fixed("192.168.2.20/24", "192.168.3.1")).is_err());
        assert!(check_network(&fixed("192.168.2.20/24", "192.168.2.20")).is_err());
        assert!(check_network(&fixed("192.168.2.20/33", "192.168.2.1")).is_err());
        assert!(check_network(&fixed("300.1.1.1/24", "192.168.2.1")).is_err());
    }

    #[test]
    fn partitions_entries_and_connections_are_written_as_expected() {
        assert_eq!(partition("/dev/sda", 2), "/dev/sda2");
        assert_eq!(partition("/dev/nvme0n1", 1), "/dev/nvme0n1p1");
        assert_eq!(partition("/dev/vda", 1), "/dev/vda1");
        assert_eq!(
            kernel_options("abc"),
            "rd.luks.name=abc=enzimos-root rd.luks.options=abc=tpm2-device=auto,discard \
             root=/dev/mapper/enzimos-root rootflags=subvol=@ rw quiet lockdown=integrity\n"
        );
        assert_eq!(
            fstab("R", "E"),
            "UUID=R / btrfs rw,relatime,compress=zstd:1 0 0\n\
             UUID=R /var/log btrfs rw,relatime,compress=zstd:1,subvol=/@var-log 0 0\n\
             UUID=R /var/cache btrfs rw,relatime,compress=zstd:1,subvol=/@var-cache 0 0\n\
             UUID=R /var/lib/enzimos-server-automation btrfs rw,relatime,compress=zstd:1,subvol=/@automation 0 0\n\
             UUID=R /var/lib/enzimos-server-storage btrfs rw,relatime,compress=zstd:1,subvol=/@storage-intents 0 0\n\
             UUID=E /boot vfat rw,relatime,umask=0077 0 2\n"
        );
        let uuid = "10000000-0000-0000-0000-000000000001";
        let (spec, unit, config) = storage_config(uuid, "260").unwrap();
        assert_eq!(spec, format!("{uuid}/260"));
        assert!(unit.contains(&format!("--smart-pools {spec}\n")));
        assert!(config.contains(&format!("ez{uuid}")));
        assert!(storage_config(uuid, "5").is_err());
        assert!(storage_config(uuid, "260\nExecStart=").is_err());
        assert!(storage_config("other", "260").is_err());
        let channel = serde_json::json!({"schema": 1, "channel": "alpha", "sequence": 1, "released": "2030-03-01",
            "expires": 2, "arch": "https://archive.archlinux.org/repos/2030/03/01", "repository": "https://packages.enzim.dev/server/repo/x86_64/"});
        let (repo, archive, installed) = channel_files(&channel).unwrap();
        assert_eq!(
            repo,
            "Server = https://packages.enzim.dev/server/repo/x86_64\n"
        );
        assert_eq!(
            archive,
            "Server = https://archive.archlinux.org/repos/2030/03/01/$repo/os/$arch\n"
        );
        assert_eq!(installed["sequence"], 1);
        let mut bad = channel.clone();
        bad["arch"] = "https://x\nServer = y".into();
        assert!(channel_files(&bad).is_err());
        assert!(PACMAN_CONF.find("[enzimos-server]") < PACMAN_CONF.find("[core]"));
        let key = "fcbiklrk-jtlejufc-ltlrrhrv-khvdbuhh-fbkkdgfn-utkdklhb-iejtgfil-vfkcuild";
        let output = format!("A key:\n\n    \u{1f510} {key}\n\nSave it.");
        assert_eq!(recovery_key(&output).as_deref(), Some(key));
        assert_eq!(recovery_key("no key here"), None);
        assert!(PARTITIONS.starts_with("label: gpt"));
        assert_eq!(connection(&Network::Automatic), None);
        let text = connection(&Network::Fixed {
            address: "192.168.2.20/24".into(),
            gateway: "192.168.2.1".into(),
            dns: vec![],
        })
        .unwrap();
        assert!(text.contains("address1=192.168.2.20/24,192.168.2.1"));
        assert!(text.contains("dns=192.168.2.1;"));
    }

    #[test]
    fn answers_files_are_strict() {
        let parsed: Answers = serde_json::from_str(
            r#"{"disk":"/dev/disk/by-id/x","hostname":"tower","network":{"mode":"automatic"}}"#,
        )
        .unwrap();
        assert_eq!(parsed.network, Network::Automatic);
        assert!(
            serde_json::from_str::<Answers>(
                r#"{"disk":"x","hostname":"t","network":{"mode":"automatic"},"wipe_all":true}"#
            )
            .is_err()
        );
    }
}
