//! Giving a VM the server's built-in Intel graphics, with the monitor connected to it.

use std::path::Path;

pub const ADDRESS: &str = "0000:00:02.0";
/// The option ROM that installs the OpRegion (package `enzimos-igd-rom`).
pub const HELPER_ROM: &str = "/usr/share/enzimos-igd-rom/igd.rom";
/// The `driver_override` that reserves the chip: no driver has this name.
pub const RESERVED: &str = "enzimos-vm-reserved";

pub fn is_igd(vendor_id: &str, address: &str) -> bool {
    vendor_id == "8086" && address == ADDRESS
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Held {
    Reserved,
    /// With vfio-pci: a VM uses it, or used it since the server started.
    Vfio,
    /// The server uses it, or would when its driver loads.
    Server,
}

pub fn held(root: &Path) -> Held {
    let dir = root.join("sys/bus/pci/devices").join(ADDRESS);
    let driver = std::fs::read_link(dir.join("driver")).ok();
    let driver = driver.as_ref().and_then(|d| d.file_name()?.to_str());
    let wanted = std::fs::read_to_string(dir.join("driver_override")).unwrap_or_default();
    match driver {
        Some("vfio-pci") => Held::Vfio,
        None if wanted.trim() == RESERVED => Held::Reserved,
        _ => Held::Server,
    }
}

/// The stolen memory setting (`x-igd-gms`, in 32 MiB) a VM needs for this
/// chip. The 12th generation's desktop chips are known to work with 64 MiB;
/// others keep what the server's firmware set.
pub fn gms(device_id: &str) -> Option<u32> {
    let id = u16::from_str_radix(device_id, 16).ok()?;
    matches!(id, 0x4680..=0x4693 | 0xa780..=0xa78b).then_some(2)
}
