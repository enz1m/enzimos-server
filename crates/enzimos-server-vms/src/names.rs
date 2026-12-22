//! Names and identities: VM names, MAC addresses, UUIDs, snapshot ids and
//! the virtiofs tags guests mount.

/// Names the API uses for its own pages under `/vms/`.
const RESERVED: &[&str] = &["host", "library", "presets"];

/// VM names: a lowercase letter, then up to 31 lowercase letters, digits and
/// `-`. They name datasets, libvirt domains and files, so nothing else is
/// allowed.
pub fn valid_vm_name(name: &str) -> bool {
    if RESERVED.contains(&name) {
        return false;
    }
    let mut bytes = name.bytes();
    matches!(bytes.next(), Some(b'a'..=b'z'))
        && name.len() <= 32
        && !name.ends_with('-')
        && bytes.all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'-'))
}

/// Network interface names as the kernel allows them.
pub fn valid_iface(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 15
        && name != "."
        && name != ".."
        && name.bytes().all(|b| b.is_ascii_graphic() && b != b'/')
}

/// Disk ids: `disk0` to `disk99`. They name volumes and image files.
pub fn valid_disk_id(id: &str) -> bool {
    id.strip_prefix("disk")
        .is_some_and(|n| !n.is_empty() && n.len() <= 2 && n.bytes().all(|b| b.is_ascii_digit()))
}

/// Pool and dataset names as storage allows them: a lowercase letter, then
/// up to 31 lowercase letters, digits, `-` and `_`.
pub fn valid_pool_name(name: &str) -> bool {
    let mut bytes = name.bytes();
    matches!(bytes.next(), Some(b'a'..=b'z'))
        && name.len() <= 32
        && bytes.all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_'))
}

/// Top-level datasets the VM manager owns on every pool. Storage must not
/// create, share or import anything at or below them, so nobody but the
/// root service can write the VM state they hold.
pub const RESERVED_DATASETS: &[&str] = &["vms", "vm-library", "vm-backups"];

/// Whether `pool/name[/...]` is at or below a reserved dataset.
pub fn is_reserved_dataset(dataset: &str) -> bool {
    dataset
        .split('/')
        .nth(1)
        .is_some_and(|top| RESERVED_DATASETS.contains(&top))
}

/// `52:54:00:xx:xx:xx`, the prefix QEMU's own MACs use, with lowercase hex.
pub fn valid_mac(mac: &str) -> bool {
    let parts: Vec<&str> = mac.split(':').collect();
    parts.len() == 6
        && parts
            .iter()
            .all(|p| p.len() == 2 && p.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()))
        // Unicast, so the first octet's lowest bit is clear.
        && u8::from_str_radix(parts[0], 16).is_ok_and(|b| b & 1 == 0)
}

fn random<const N: usize>() -> [u8; N] {
    let mut out = [0u8; N];
    getrandom::fill(&mut out).expect("the kernel's random source");
    out
}

/// A new locally administered MAC under QEMU's prefix that is not in `taken`.
pub fn new_mac(taken: &[String]) -> String {
    loop {
        let [a, b, c] = random::<3>();
        let mac = format!("52:54:00:{a:02x}:{b:02x}:{c:02x}");
        if !taken.contains(&mac) {
            return mac;
        }
    }
}

/// A random (version 4) UUID.
pub fn new_uuid() -> String {
    let mut b = random::<16>();
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let hex: String = b.iter().map(|x| format!("{x:02x}")).collect();
    format!(
        "{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    )
}

pub fn valid_uuid(uuid: &str) -> bool {
    let groups: Vec<&str> = uuid.split('-').collect();
    groups.iter().map(|g| g.len()).collect::<Vec<_>>() == [8, 4, 4, 4, 12]
        && groups.iter().all(|g| {
            g.bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        })
}

/// Snapshot ids: `vm-` and the UTC time, such as `vm-20310504-080910`.
pub fn snapshot_id(unix: i64) -> String {
    let t = jiff::Timestamp::from_second(unix).unwrap_or(jiff::Timestamp::UNIX_EPOCH);
    format!("vm-{}", t.strftime("%Y%m%d-%H%M%S"))
}

/// The time a snapshot id names, if it is one of ours.
pub fn parse_snapshot_id(id: &str) -> Option<i64> {
    let stamp = id.strip_prefix("vm-")?;
    if stamp.len() != 15 {
        return None;
    }
    let civil = jiff::civil::DateTime::strptime("%Y%m%d-%H%M%S", stamp).ok()?;
    civil
        .to_zoned(jiff::tz::TimeZone::UTC)
        .ok()
        .map(|z| z.timestamp().as_second())
}

/// Labels administrators give snapshots: printable, at most 64 characters.
pub fn valid_label(label: &str) -> bool {
    label.chars().count() <= 64 && !label.chars().any(char::is_control)
}

/// virtiofs tags: what a guest passes to `mount -t virtiofs`. At most 36
/// bytes (the device's limit), letters, digits, `-` and `_`.
pub fn valid_tag(tag: &str) -> bool {
    !tag.is_empty()
        && tag.len() <= 36
        && tag
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// ISO library file names: printable ASCII without `/`, ending in `.iso`,
/// not hidden.
pub fn valid_iso_name(name: &str) -> bool {
    name.len() <= 128
        && name.len() > 4
        && name.to_ascii_lowercase().ends_with(".iso")
        && !name.starts_with('.')
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_' | b'+'))
}

/// A graphics card's option ROM, in the library's own folder for them.
pub fn valid_rom_name(name: &str) -> bool {
    name.len() > 4
        && name.to_ascii_lowercase().ends_with(".rom")
        && valid_iso_name(&format!("{}.iso", &name[..name.len() - 4]))
}

/// Standalone disk images are library files, never CD media.
pub fn disk_format(name: &str) -> Option<&'static str> {
    let (stem, ext) = name.rsplit_once('.')?;
    if name.len() > 128 || !valid_iso_name(&format!("{stem}.iso")) {
        return None;
    }
    match ext.to_ascii_lowercase().as_str() {
        "raw" | "img" => Some("raw"),
        "qcow2" => Some("qcow2"),
        "vmdk" => Some("vmdk"),
        "vhdx" => Some("vhdx"),
        _ => None,
    }
}

/// Hex digits of a PCI address `0000:01:00.0`.
pub fn valid_pci_address(address: &str) -> bool {
    let bytes = address.as_bytes();
    bytes.len() == 12
        && bytes[4] == b':'
        && bytes[7] == b':'
        && bytes[10] == b'.'
        && address
            .bytes()
            .enumerate()
            .filter(|(i, _)| ![4, 7, 10].contains(i))
            .all(|(_, b)| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        && (b'0'..=b'7').contains(&bytes[11])
}

/// Four lowercase hex digits, as USB and PCI ids are written.
pub fn valid_hex4(id: &str) -> bool {
    id.len() == 4
        && id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vm_names() {
        for good in ["win11", "ubuntu-24", "a", "home-assistant"] {
            assert!(valid_vm_name(good), "{good}");
        }
        for bad in [
            "",
            "1vm",
            "Win",
            "a_b",
            "a.b",
            "trailing-",
            &"x".repeat(33),
            "a/b",
        ] {
            assert!(!valid_vm_name(bad), "{bad}");
        }
    }

    #[test]
    fn macs_are_unicast_and_unique() {
        assert!(valid_mac("52:54:00:ab:cd:ef"));
        assert!(!valid_mac("52:54:00:AB:cd:ef"));
        assert!(!valid_mac("53:54:00:ab:cd:ef"), "multicast");
        assert!(!valid_mac("52:54:00:ab:cd"));
        let taken: Vec<String> = (0..20).map(|_| new_mac(&[])).collect();
        let mac = new_mac(&taken);
        assert!(valid_mac(&mac) && !taken.contains(&mac));
    }

    #[test]
    fn uuids_are_version_4() {
        let u = new_uuid();
        assert!(valid_uuid(&u), "{u}");
        assert_eq!(&u[14..15], "4");
        assert!(matches!(&u[19..20], "8" | "9" | "a" | "b"));
        assert!(!valid_uuid("not-a-uuid"));
    }

    #[test]
    fn snapshot_ids_round_trip() {
        let at = 1_935_648_550; // 2031-05-04 08:09:10 UTC
        let id = snapshot_id(at);
        assert_eq!(id, "vm-20310504-080910");
        assert_eq!(parse_snapshot_id(&id), Some(at));
        assert_eq!(parse_snapshot_id("auto-daily-20310504"), None);
        assert_eq!(parse_snapshot_id("vm-2031"), None);
    }

    #[test]
    fn reserved_datasets() {
        for reserved in [
            "tank/vms",
            "tank/vms/win11/disk0",
            "fast/vm-library",
            "tank/vm-backups",
        ] {
            assert!(is_reserved_dataset(reserved), "{reserved}");
        }
        for free in ["tank", "tank/media", "tank/vmsx", "tank/media/vms"] {
            assert!(!is_reserved_dataset(free), "{free}");
        }
        assert!(valid_pool_name("tank") && valid_pool_name("fast_2"));
        for bad in ["", "..", "tank/media", "Tank", "1tank", "a b"] {
            assert!(!valid_pool_name(bad), "{bad}");
        }
    }

    #[test]
    fn other_names() {
        assert!(valid_tag("media") && valid_tag("my_share-2"));
        assert!(!valid_tag("") && !valid_tag("a b") && !valid_tag(&"t".repeat(37)));
        assert!(valid_iso_name("ubuntu-24.04.3-live-server-amd64.iso"));
        assert!(valid_iso_name("Win11_25H2_English_x64.ISO"));
        for bad in ["../x.iso", ".hidden.iso", "a.img", "a b.iso", ".iso"] {
            assert!(!valid_iso_name(bad), "{bad}");
        }
        assert!(valid_rom_name("RTX-3060.rom") && valid_rom_name("a.ROM"));
        for bad in [
            "../../etc/x.rom",
            "a/b.rom",
            ".hidden.rom",
            ".rom",
            "x.iso",
            "",
        ] {
            assert!(!valid_rom_name(bad), "{bad}");
        }
        assert!(valid_pci_address("0000:01:00.0"));
        assert!(valid_pci_address("0000:0a:1f.7"));
        assert!(!valid_pci_address("0000:01:00.8") && !valid_pci_address("01:00.0"));
        assert!(valid_hex4("10de") && !valid_hex4("10DE") && !valid_hex4("10d"));
        assert!(valid_label("Before the 25H2 update") && !valid_label("a\nb"));
    }
}
