//! The installation plan: the boot disk, the host name and the network. Pure
//! functions of what was read, so the rules are tested without disks.

use std::net::Ipv4Addr;

use enzimos_server_protocol::{DiskRole, StorageDisk};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::disk::Found;
use crate::keyboards::{self, Keyboard};
use crate::texts::Text;

/// A boot disk smaller than this cannot hold the system and its updates.
pub const MINIMUM_DISK: u64 = 16 * 1024 * 1024 * 1024;

/// Whether a disk can become the boot disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Eligibility {
    Empty,
    /// It holds data, described; erasing it needs [`erase_word`] typed.
    HasData(Text),
    /// It cannot be chosen, and why.
    Refused(Text),
}

pub fn holds(role: &DiskRole) -> Text {
    let named = |key, name: &str| Text::new(key).with("name", name);
    match role {
        DiskRole::Empty => Text::new("holds-nothing"),
        DiskRole::System => Text::new("holds-installer"),
        DiskRole::Pool { pool } => named("holds-pool", pool),
        DiskRole::Unfinished { pool } => named("holds-pool-unfinished", pool),
        DiskRole::Replaced { pool, .. } => named("holds-pool-replaced", pool),
        DiskRole::ZfsMember { pool, .. } => named("holds-zfs", pool),
        DiskRole::UnraidData {
            encrypted: true, ..
        } => Text::new("holds-unraid-encrypted"),
        DiskRole::UnraidData { filesystem, .. } => named("holds-unraid", filesystem),
        DiskRole::UnraidCache { .. } => Text::new("holds-unraid-encrypted"),
        DiskRole::UnraidParity => Text::new("holds-unraid-parity"),
        DiskRole::UnraidFlash { server_name, .. } => named("holds-unraid-flash", server_name),
        DiskRole::ProxmoxLvmThin { volume_group } => named("holds-proxmox", volume_group),
        DiskRole::PlainData { filesystem, label }
            if filesystem == "iso9660" && label == "ENZIMOS_SRV" =>
        {
            Text::new("holds-installer")
        }
        DiskRole::PlainData { label, .. } if label == SERVER => Text::new("holds-server"),
        DiskRole::PlainData { filesystem, label } if label.is_empty() => {
            named("holds-files", filesystem)
        }
        DiskRole::PlainData { filesystem, label } => {
            named("holds-files-named", label).with("kind", filesystem)
        }
        DiskRole::InUse { reason } if reason == "read-only" => Text::new("disk-read-only"),
        DiskRole::InUse { reason }
            if reason == "Smart Pool member or recovery disk"
                || reason.starts_with("was part of ") =>
        {
            Text::new("holds-smart-pool")
        }
        DiskRole::InUse { .. } | DiskRole::Vm { .. } => Text::new("holds-in-use"),
        DiskRole::Unknown { .. } => Text::new("holds-unknown"),
    }
}

/// Whether `disk` can be the boot disk; `mounted` is true when anything on it
/// is mounted, such as the installer medium itself.
pub fn eligibility(disk: &StorageDisk, mounted: bool) -> Eligibility {
    let refused = |key| Eligibility::Refused(Text::new(key));
    if disk.silent && disk.role != DiskRole::System {
        return refused("disk-silent");
    }
    if matches!(&disk.role, DiskRole::InUse { reason } if reason == "installer-media") {
        return refused("disk-installer-busy");
    }
    if mounted || disk.role == DiskRole::System {
        return refused("disk-in-use");
    }
    if matches!(disk.role, DiskRole::InUse { .. } | DiskRole::Vm { .. }) {
        return refused(match holds(&disk.role).key {
            "disk-read-only" => "disk-read-only",
            "holds-smart-pool" => "disk-in-smart-pool",
            _ => "disk-in-use",
        });
    }
    if disk.identity_shared {
        return refused("disk-same-identity");
    }
    if disk.by_id.is_empty() {
        return refused("disk-no-identity");
    }
    if disk.disk.size_bytes < MINIMUM_DISK {
        return refused("disk-too-small");
    }
    match &disk.role {
        DiskRole::Empty => Eligibility::Empty,
        role => Eligibility::HasData(holds(role)),
    }
}

/// A disk's size as every page shows it, such as `500 GB` or `4 TB`.
pub fn size(bytes: u64) -> String {
    if bytes < 999_500_000_000 {
        return format!("{:.0} GB", bytes as f64 / 1e9);
    }
    let text = format!("{:.1}", bytes as f64 / 1e12);
    format!("{} TB", text.trim_end_matches(".0"))
}

/// What a person types to erase a disk that holds data: the end of its serial
/// number, or its size when it has none.
pub fn erase_word(disk: &StorageDisk) -> Text {
    let serial: Vec<char> = disk.disk.serial.chars().collect();
    if serial.is_empty() {
        return Text::new("erase-type-size").with("word", &size(disk.disk.size_bytes));
    }
    let end: String = serial[serial.len().saturating_sub(4)..].iter().collect();
    Text::new("erase-type-serial").with("word", &end)
}

/// Whether `typed` allows erasing `disk`. The whole serial number counts too.
pub fn erase_confirmed(disk: &StorageDisk, typed: &str) -> bool {
    let plain = |text: &str| text.split_whitespace().collect::<String>().to_lowercase();
    let typed = plain(typed);
    !typed.is_empty()
        && (typed == plain(erase_word(disk).arg("word")) || typed == plain(&disk.disk.serial))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", tag = "mode")]
pub enum Network {
    Automatic,
    /// A fixed address such as `192.0.2.20/24`.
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
    /// Typed to erase a disk that holds data: see [`erase_word`].
    #[serde(default)]
    pub erase: Option<String>,
    /// The disk may belong to a pool with other disks, and that whole pool may be lost.
    #[serde(default)]
    pub erase_pool: bool,
    /// The keyboard at the server, such as `de`; US English without it.
    #[serde(default)]
    pub keyboard: Option<String>,
    /// Such as `Europe/Berlin`; UTC without it.
    #[serde(default)]
    pub time_zone: Option<String>,
    /// After an unattended install: `reboot`, `poweroff` or nothing.
    #[serde(default)]
    pub after: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Untouched {
    pub by_id: String,
    pub model: String,
    pub serial: String,
    pub holds: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Plan {
    pub encrypted: bool,
    #[serde(skip)]
    pub passphrase: Option<Secret>,
    pub by_id: String,
    /// What was reviewed: see [`Found::seen`].
    pub seen: String,
    pub model: String,
    pub serial: String,
    pub size_bytes: u64,
    /// The disk's name in the firmware's start menu, as far as it is known.
    #[serde(skip)]
    pub start_menu: String,
    pub erases: Option<String>,
    pub hostname: String,
    pub network: Network,
    pub keyboard: &'static Keyboard,
    pub time_zone: String,
    pub untouched: Vec<Untouched>,
}

#[derive(Clone, PartialEq, Eq)]
pub struct Secret(pub zeroize::Zeroizing<String>);

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("[redacted]")
    }
}

/// A host name: one lower-case label of letters, digits and hyphens.
pub fn hostname(value: &str) -> Result<String, Text> {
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
        Err(Text::new("problem-name"))
    }
}

fn ipv4(value: &str) -> Result<Ipv4Addr, Text> {
    value
        .trim()
        .parse()
        .ok()
        .filter(|a: &Ipv4Addr| {
            !(a.is_unspecified() || a.is_broadcast() || a.is_multicast() || a.is_loopback())
        })
        .ok_or_else(|| Text::new("problem-address").with("value", value.trim()))
}

pub fn checked_name(value: &str) -> Result<String, Text> {
    let name = hostname(value)?;
    if enzimos_server_system::network::names::taken(&name) {
        return Err(Text::new("problem-name-used").with("name", &name));
    }
    Ok(name)
}

pub fn outside_network(network: &Network) -> Option<Text> {
    let Network::Fixed { address, .. } = network else {
        return None;
    };
    let (host, _) = address.split_once('/')?;
    let all = if_addrs::get_if_addrs().ok()?;
    let addresses = all
        .into_iter()
        .filter_map(|interface| match interface.addr {
            if_addrs::IfAddr::V4(v4) => Some(format!("{}/{}", v4.ip, v4.prefixlen)),
            _ => None,
        });
    let current = enzimos_server_system::network::outside_network(address, addresses);
    current.map(|net| {
        Text::new("problem-network-outside")
            .with("network", &net)
            .with("address", host)
    })
}

pub fn network_length() -> u8 {
    let all = if_addrs::get_if_addrs().unwrap_or_default();
    all.iter()
        .find_map(|i| match &i.addr {
            if_addrs::IfAddr::V4(v4) if v4.ip.is_private() => Some(v4.prefixlen),
            _ => None,
        })
        .filter(|length| (8..=30).contains(length))
        .unwrap_or(24)
}

/// Checks a fixed address: `ADDRESS/PREFIX` with a gateway in that network.
pub fn check_network(network: &Network) -> Result<(), Text> {
    let Network::Fixed {
        address,
        gateway,
        dns,
    } = network
    else {
        return Ok(());
    };
    let (host, prefix) = address.split_once('/').ok_or(Text::new("problem-prefix"))?;
    let host = ipv4(host)?;
    let prefix: u32 = prefix
        .trim()
        .parse()
        .ok()
        .filter(|p| (8..=30).contains(p))
        .ok_or(Text::new("problem-prefix"))?;
    let gateway = ipv4(gateway)?;
    let mask = u32::MAX << (32 - prefix);
    if u32::from(host) & mask != u32::from(gateway) & mask || host == gateway {
        return Err(Text::new("problem-gateway"));
    }
    let edge = u32::from(host) & !mask;
    if edge == 0 || edge == !mask {
        return Err(Text::new("problem-address").with("value", &host.to_string()));
    }
    for server in dns {
        ipv4(server)?;
    }
    Ok(())
}

/// Builds the plan from the disks and the answers.
pub fn plan(disks: &[Found], answers: &Answers) -> Result<Plan, Text> {
    let found = disks
        .iter()
        .find(|d| !d.disk.by_id.is_empty() && d.disk.by_id == answers.disk)
        .ok_or_else(|| Text::new("problem-disk-gone"))?;
    let chosen = &found.disk;
    let erases = match eligibility(chosen, found.mounted) {
        Eligibility::Refused(why) => return Err(why),
        Eligibility::Empty => None,
        Eligibility::HasData(holds) => {
            if !erase_confirmed(chosen, answers.erase.as_deref().unwrap_or_default()) {
                return Err(erase_word(chosen));
            }
            if !found.pools.is_empty() && !answers.erase_pool {
                return Err(Text::new("problem-pool"));
            }
            Some(holds.english())
        }
    };
    let keyboard = answers.keyboard.as_deref().unwrap_or(keyboards::DEFAULT);
    let keyboard = keyboards::find(keyboard).ok_or(Text::new("problem-keyboard"))?;
    check_network(&answers.network)?;
    let untouched = disks
        .iter()
        .map(|found| &found.disk)
        .filter(|d| d.by_id != chosen.by_id)
        .map(|d| Untouched {
            by_id: d.by_id.clone(),
            model: d.disk.model.clone(),
            serial: d.disk.serial.clone(),
            holds: holds(&d.role).english(),
        })
        .collect();
    Ok(Plan {
        encrypted: true,
        passphrase: None,
        by_id: chosen.by_id.clone(),
        seen: found.seen.clone(),
        model: chosen.disk.model.clone(),
        serial: chosen.disk.serial.clone(),
        size_bytes: chosen.disk.size_bytes,
        start_menu: match chosen.disk.model.trim() {
            "" => size(chosen.disk.size_bytes),
            model => model.to_owned(),
        },
        erases,
        hostname: hostname(&answers.hostname)?,
        network: answers.network.clone(),
        keyboard,
        time_zone: answers
            .time_zone
            .clone()
            .filter(|zone| enzimos_server_system::timezone::known(zone))
            .unwrap_or_else(|| "UTC".into()),
        untouched,
    })
}

/// The name of the system partition in [`PARTITIONS`]: tells an installed server from other data.
pub const SERVER: &str = "enzimOS Server";

/// The new partition table: an EFI system partition and the root.
pub const PARTITIONS: &str = "label: gpt\n\
size=2GiB, type=uefi, name=\"EFI system\"\n\
type=linux, name=\"enzimOS Server\"\n";

/// `/etc/vconsole.conf`: the keyboard at the server, also for the recovery key at start.
pub fn vconsole(keyboard: &Keyboard) -> String {
    format!(
        "KEYMAP={}\nXKBLAYOUT={}\nXKBVARIANT={}\nXKBOPTIONS={}\n",
        keyboard.console, keyboard.layout, keyboard.variant, keyboard.options
    )
}

/// The name of the unlocked system partition.
pub const ROOT_MAPPING: &str = "enzimos-root";

/// Without module.async_probe, one unresponsive disk can stall every driver.
pub fn kernel_options(uuid: &str, encrypted: bool) -> String {
    let root = if encrypted {
        format!(
            "rd.luks.name={uuid}={ROOT_MAPPING} rd.luks.options={uuid}=tpm2-device=auto,discard root=/dev/mapper/{ROOT_MAPPING}"
        )
    } else {
        format!("root=UUID={uuid}")
    };
    format!("{root} rootflags=subvol=@ rw quiet module.async_probe=1\n")
}

/// The btrfs subvolumes of the system partition, with where they are mounted. `@` is the
/// operating system and the only one a restore point copies; a rollback must never revive revoked
/// automation grants or storage intents, logs and caches keep their own history, and old disks of
/// sandboxes would fill the system disk.
pub const SUBVOLUMES: [(&str, &str); 6] = [
    ("@", "/"),
    ("@var-log", "/var/log"),
    ("@var-cache", "/var/cache"),
    ("@automation", "/var/lib/enzimos-server-automation"),
    ("@storage-intents", INTENTS),
    ("@sandboxes", SANDBOXES),
];

pub const INTENTS: &str = "/var/lib/enzimos-server-storage";
pub const SANDBOXES: &str = "/var/lib/enzimos-sandboxes";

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
/// does (`rootflags=subvol=…`), so the restore point mounts as `/` too. The
/// server also starts without the boot partition, which only updates need.
pub fn fstab(root_uuid: &str, esp_uuid: &str) -> String {
    let mut out = format!("UUID={root_uuid} / btrfs {BTRFS_OPTIONS} 0 0\n");
    for (name, path) in &SUBVOLUMES[1..] {
        out.push_str(&format!(
            "UUID={root_uuid} {path} btrfs {BTRFS_OPTIONS},subvol=/{name} 0 0\n"
        ));
    }
    out.push_str(&format!(
        "UUID={esp_uuid} /boot vfat rw,relatime,umask=0077,nofail,x-systemd.device-timeout=60s,x-systemd.mount-timeout=60s 0 2\n"
    ));
    out
}

/// `/etc/pacman.conf`: the server's own repository first, then Arch's from the archive snapshot
/// of the installed release. Updates change only the two included files.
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

/// Where the dashboard opens after the restart: the name first, then the fixed
/// address or the one the router gave this computer `now`. A router normally
/// gives the same one again.
pub fn addresses(hostname: &str, network: &Network, now: &[Ipv4Addr]) -> Vec<String> {
    let numbers = match network {
        Network::Fixed { address, .. } => {
            vec![
                address
                    .split('/')
                    .next()
                    .unwrap_or(address)
                    .trim()
                    .to_owned(),
            ]
        }
        Network::Automatic => now.iter().take(2).map(Ipv4Addr::to_string).collect(),
    };
    std::iter::once(format!("{hostname}.local"))
        .chain(numbers)
        .map(|host| format!("https://{host}"))
        .collect()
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

pub fn receipt(plan: &Plan, media: &Value, finished_unix: u64) -> Value {
    json!({
        "schema": 1,
        "media": media,
        "bootDisk": {
            "encrypted": plan.encrypted,
            "byId": plan.by_id,
            "model": plan.model,
            "serial": plan.serial,
            "sizeBytes": plan.size_bytes,
            "erased": plan.erases,
        },
        "untouched": plan.untouched,
        "hostname": plan.hostname,
        "network": plan.network,
        "keyboard": plan.keyboard.id,
        "timeZone": plan.time_zone,
        "finishedUnix": finished_unix,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use enzimos_server_protocol::{Disk, DiskHealth};

    fn disk(name: &str, serial: &str, size: u64, role: DiskRole, mounted: bool) -> Found {
        let disk = StorageDisk {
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
            silent: false,
        };
        Found {
            disk,
            mounted,
            sequence: "1".into(),
            seen: serial.into(),
            pools: vec![],
            locked: false,
        }
    }

    const GB: u64 = 1_000_000_000;

    fn disks() -> Vec<Found> {
        vec![
            disk("sda", "BOOT1", 64 * GB, DiskRole::Empty, false),
            disk(
                "sdb",
                "DATA1",
                4000 * GB,
                DiskRole::ZfsMember {
                    pool: "tank".into(),
                    guid: "1".into(),
                    last_host: "truenas".into(),
                },
                false,
            ),
            disk("sdc", "USB1", 32 * GB, DiskRole::Empty, true),
            disk("sdd", "TINY", 8 * GB, DiskRole::Empty, false),
        ]
    }

    #[test]
    fn the_boot_image_selects_the_installed_root() {
        let plain = kernel_options("fs", false);
        assert!(plain.starts_with("root=UUID=fs rootflags=subvol=@ "));
        assert!(kernel_options("disk", true).contains(
            "rd.luks.options=disk=tpm2-device=auto,discard root=/dev/mapper/enzimos-root"
        ));
    }

    fn answers(disk: &str) -> Answers {
        Answers {
            disk: format!("/dev/disk/by-id/ata-{disk}"),
            hostname: "Demo1".into(),
            network: Network::Automatic,
            erase: None,
            erase_pool: false,
            keyboard: None,
            time_zone: None,
            after: None,
        }
    }

    #[test]
    fn the_installation_log_and_receipt_omit_the_passphrase() {
        let mut plan = plan(&disks(), &answers("BOOT1")).unwrap();
        let secret = enzimos_server_system::recovery_key::generate().unwrap();
        plan.passphrase = Some(Secret(secret.clone()));
        for output in [
            serde_json::to_string(&plan).unwrap(),
            format!("{plan:?}"),
            receipt(&plan, &Value::Null, 0).to_string(),
        ] {
            assert!(!output.contains(secret.as_str()));
        }
    }

    #[test]
    fn an_empty_disk_is_planned_and_every_other_disk_is_left_alone() {
        let plan = plan(&disks(), &answers("BOOT1")).unwrap();
        assert_eq!(plan.hostname, "demo1");
        assert_eq!(plan.erases, None);
        let untouched: Vec<_> = plan.untouched.iter().map(|u| u.serial.as_str()).collect();
        assert_eq!(untouched, ["DATA1", "USB1", "TINY"]);
        assert!(plan.untouched[0].holds.contains("tank"));
    }

    #[test]
    fn a_disk_with_data_needs_its_word_typed() {
        let mut a = answers("DATA1");
        assert_eq!(plan(&disks(), &a).unwrap_err().key, "erase-type-serial");
        for wrong in ["", "yes", "DATA2", "TA1"] {
            a.erase = Some(wrong.into());
            assert!(plan(&disks(), &a).is_err(), "{wrong}");
        }
        for right in [" DATA1 ", "ata1"] {
            a.erase = Some(right.into());
            assert!(plan(&disks(), &a).unwrap().erases.unwrap().contains("tank"));
        }
        let mut pool = disks();
        pool[1].pools = vec!["tank".into()];
        assert_eq!(plan(&pool, &a).unwrap_err().key, "problem-pool");
        a.erase_pool = true;
        assert!(plan(&pool, &a).is_ok());
        let mut unnamed = disks();
        unnamed[1].disk.disk.serial.clear();
        a.erase = Some(String::new());
        assert_eq!(plan(&unnamed, &a).unwrap_err().arg("word"), "4 TB");
        a.erase = Some("4tb".into());
        assert!(plan(&unnamed, &a).is_ok());
    }

    #[test]
    fn reusing_the_installer_requires_confirmation_and_an_unmounted_disk() {
        let mut disks = disks();
        disks[0].disk.role = DiskRole::PlainData {
            filesystem: "iso9660".into(),
            label: "ENZIMOS_SRV".into(),
        };
        let mut a = answers("BOOT1");
        assert_eq!(plan(&disks, &a).unwrap_err().arg("word"), "OOT1");
        a.erase = Some("OOT1".into());
        assert_eq!(
            plan(&disks, &a).unwrap().erases,
            Some(Text::new("holds-installer").english())
        );
        disks[0].mounted = true;
        assert_eq!(plan(&disks, &a).unwrap_err().key, "disk-in-use");
    }

    #[test]
    fn disks_that_must_not_be_erased_are_refused() {
        let refused = |disks: &[Found], disk: &str| {
            let mut a = answers(disk);
            a.erase = Some(disk.into());
            plan(disks, &a).unwrap_err().key
        };
        assert_eq!(refused(&disks(), "USB1"), "disk-in-use");
        assert_eq!(refused(&disks(), "TINY"), "disk-too-small");
        assert_eq!(refused(&disks(), "NONE"), "problem-disk-gone");
        let mut changed = disks();
        changed[0].disk.silent = true;
        assert_eq!(refused(&changed, "BOOT1"), "disk-silent");
        changed[0].disk.silent = false;
        changed[0].disk.role = DiskRole::System;
        changed[1].disk.identity_shared = true;
        assert_eq!(refused(&changed, "BOOT1"), "disk-in-use");
        changed[0].disk.role = DiskRole::InUse {
            reason: "Smart Pool member or recovery disk".into(),
        };
        assert_eq!(refused(&changed, "BOOT1"), "disk-in-smart-pool");
        changed[0].disk.role = DiskRole::InUse {
            reason: "read-only".into(),
        };
        assert_eq!(refused(&changed, "BOOT1"), "disk-read-only");
        assert_eq!(refused(&changed, "DATA1"), "disk-same-identity");
    }

    #[test]
    fn a_fixed_address_replaces_the_one_from_the_router() {
        let now = ["192.168.2.57".parse().unwrap()];
        assert_eq!(
            addresses("tower", &Network::Automatic, &now),
            ["https://tower.local", "https://192.168.2.57"]
        );
        let fixed = Network::Fixed {
            address: "192.168.2.9/24".into(),
            gateway: "192.168.2.1".into(),
            dns: vec![],
        };
        assert_eq!(
            addresses("tower", &fixed, &now),
            ["https://tower.local", "https://192.168.2.9"]
        );
    }
}
