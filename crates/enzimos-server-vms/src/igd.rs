//! Giving a VM the server's built-in Intel graphics, with the monitor
//! connected to it.
//!
//! The chip differs from a graphics card. The guest finds its monitor
//! connectors in a table of the server's firmware (the OpRegion), which only
//! an option ROM can put in place. The chip sits at `00:02.0` in every
//! machine. And once a VM used it, giving it back to the server's own driver
//! can hang the server.
//!
//! So it is reserved when the server starts: `driver_override` names a
//! driver that doesn't exist, which keeps i915 and xe away while the simple
//! picture of the firmware goes on showing the server's screen and its
//! question for a recovery key. The first start of the VM hands it to
//! vfio-pci, where it stays until the server restarts.

use std::path::Path;

/// Where the chip is, in the server and in the VM.
pub const ADDRESS: &str = "0000:00:02.0";
/// The option ROM that installs the OpRegion (package `enzimos-igd-rom`).
pub const HELPER_ROM: &str = "/usr/share/enzimos-igd-rom/igd.rom";
/// The `driver_override` that reserves the chip: no driver has this name.
pub const RESERVED: &str = "enzimos-vm-reserved";

pub fn is_igd(vendor_id: &str, address: &str) -> bool {
    vendor_id == "8086" && address == ADDRESS
}

/// How the chip is held now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Held {
    /// Kept free for a VM since the server started.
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
