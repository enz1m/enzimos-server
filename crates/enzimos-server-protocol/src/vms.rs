//! Virtual machines: their configuration as the server stores it, what the
//! host offers them, and the dashboard's views of both.
//!
//! A VM's configuration lives next to its disks on a pool (`vm.json` in the
//! VM's dataset), so pool snapshots, clones and backups carry it, and a
//! return to a system restore point never rolls it back.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

macro_rules! vm_type {
    ($item:item) => {
        #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
        #[ts(export, export_to = "../../../web/src/lib/api/generated/")]
        #[serde(rename_all = "camelCase")]
        $item
    };
}

/// Like `vm_type!`, for records with floating-point fields.
macro_rules! vm_value {
    ($item:item) => {
        #[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
        #[ts(export, export_to = "../../../web/src/lib/api/generated/")]
        #[serde(rename_all = "camelCase")]
        $item
    };
}

/// The guest a VM was created for; it picks sensible hardware.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../web/src/lib/api/generated/")]
#[serde(rename_all = "camelCase")]
pub enum VmOs {
    /// Windows 11: UEFI with Secure Boot, a TPM and Hyper-V enlightenments.
    Windows11,
    /// A Linux distribution: UEFI and virtio devices.
    Linux,
    /// Anything else: widely compatible emulated devices.
    Generic,
}

/// How the VM starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../web/src/lib/api/generated/")]
#[serde(rename_all = "camelCase")]
pub enum VmFirmware {
    /// Legacy BIOS (SeaBIOS).
    Bios,
    /// UEFI (OVMF).
    Uefi,
    /// UEFI with Secure Boot on and Microsoft's keys enrolled.
    UefiSecureBoot,
}

/// The bus a virtual disk is attached to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../web/src/lib/api/generated/")]
#[serde(rename_all = "camelCase")]
pub enum VmDiskBus {
    /// Fastest; Windows needs the virtio drivers.
    Virtio,
    /// Works with every guest without drivers.
    Sata,
    /// virtio-scsi: supports discard well; Windows needs the drivers.
    Scsi,
}

/// The image format of a disk file on a btrfs pool. ZFS pools always use a
/// volume (zvol).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../web/src/lib/api/generated/")]
#[serde(rename_all = "camelCase")]
pub enum VmImageFormat {
    Raw,
    Qcow2,
}

vm_type! {
/// Where a VM disk's data lives.
#[serde(tag = "kind")]
pub enum VmDiskSource {
    /// A volume the server manages in the VM's dataset: a zvol on ZFS, a file
    /// on btrfs.
    #[serde(rename_all = "camelCase")]
    Volume {
        #[ts(type = "number")]
        size_bytes: u64,
        format: VmImageFormat,
    },
    /// A whole physical disk given to the VM.
    #[serde(rename_all = "camelCase")]
    Physical {
        /// The disk id from the storage inventory.
        disk_id: String,
        /// Its `/dev/disk/by-id` path, checked again before every start.
        by_id: String,
        model: String,
        serial: String,
        #[ts(type = "number")]
        size_bytes: u64,
    },
}
}

vm_type! {
/// One disk of a VM.
pub struct VmDisk {
    /// `disk0`, `disk1`, ...; names the volume and stays the same for the
    /// disk's life.
    pub id: String,
    pub bus: VmDiskBus,
    pub source: VmDiskSource,
}
}

vm_type! {
/// A CD/DVD drive. `iso` names an image in the ISO library; empty means the
/// drive is empty.
pub struct VmCdrom {
    pub iso: String,
    /// The SHA-256 of the image the drive was given, checked before every
    /// start: a different file under the same name never boots. Empty while
    /// the image is still downloading.
    #[serde(default)]
    pub sha256: String,
    /// For an image still downloading: the transfer it must come from.
    #[serde(default)]
    pub transfer: String,
}
}

vm_type! {
/// How a network adapter reaches the network.
#[serde(tag = "kind")]
pub enum VmNetworkMode {
    /// Behind the server's own address (NAT): the VM can reach out, but
    /// nothing on the home network can reach it.
    Nat,
    /// Directly on the home network through a physical interface (macvtap):
    /// it gets its own address from the router. The server itself cannot
    /// reach the VM this way.
    #[serde(rename_all = "camelCase")]
    Lan { interface: String },
    /// Through an existing Linux bridge on the server.
    #[serde(rename_all = "camelCase")]
    Bridge { bridge: String },
}
}

/// The emulated network card.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../web/src/lib/api/generated/")]
#[serde(rename_all = "camelCase")]
pub enum VmNicModel {
    Virtio,
    /// Intel e1000e: works without drivers.
    E1000e,
}

vm_type! {
pub struct VmNetwork {
    pub mode: VmNetworkMode,
    /// `52:54:00:xx:xx:xx`; generated when empty.
    pub mac: String,
    pub model: VmNicModel,
}
}

vm_type! {
pub struct VmCpu {
    pub sockets: u32,
    pub cores: u32,
    pub threads: u32,
    /// Host CPU for each virtual CPU, in order; empty lets the host schedule
    /// them freely.
    pub pinning: Vec<u32>,
}
}

vm_type! {
pub struct VmMemory {
    /// The most the guest may use.
    #[ts(type = "number")]
    pub max_bytes: u64,
    /// With a balloon, what the guest starts with; it may be raised up to
    /// `max_bytes` while running. Equal to `max_bytes` without one.
    #[ts(type = "number")]
    pub current_bytes: u64,
    /// A virtio balloon lets the host take unused memory back.
    pub balloon: bool,
    /// Back the guest's memory with 2 MiB huge pages, reserved when it starts.
    pub hugepages: bool,
}
}

vm_type! {
/// A PCI device given to the VM.
pub struct VmPci {
    /// `0000:01:00.0`.
    pub address: String,
    /// What it was when chosen, for display and to notice a moved card.
    pub vendor_id: String,
    pub device_id: String,
    pub name: String,
    /// A ROM file from the library's vBIOS folder to present as the card's
    /// option ROM; empty uses the card's own.
    #[serde(default)]
    pub rom: String,
    /// The ROM file's SHA-256 when it was chosen.
    #[serde(default)]
    pub rom_sha256: String,
    /// Its slot when it was chosen, like `PciDevice::path`.
    #[serde(default)]
    pub path: String,
    /// An NVMe drive's serial number when it was chosen.
    #[serde(default)]
    pub serial: String,
}
}

vm_type! {
/// 3D graphics acceleration for the VM's virtual display.
#[derive(Default)]
pub struct VmGraphics {
    /// Use virtio-gpu with VirGL 3D acceleration via egl-headless. The
    /// browser VNC console stays active.
    #[serde(default)]
    pub accel3d: bool,
    /// Also enable Venus (Vulkan) on top of virtio-gpu when the host stack
    /// supports it. Requires shared guest memory (`memfd`) and `blob='on'`.
    #[serde(default)]
    pub vulkan: bool,
    /// Explicit DRM render node (for example `/dev/dri/renderD128`); empty
    /// auto-detects the best usable hardware render node on the host.
    #[serde(default)]
    pub render_node: String,
    /// Keep the dashboard's screen on a VM that has the server's built-in
    /// graphics, to repair it when nothing shows on its monitor.
    #[serde(default)]
    pub rescue_screen: bool,
}
}

vm_type! {
/// A mediated virtual GPU (Intel GVT-g or NVIDIA vGPU) assigned to a VM.
pub struct VmMdev {
    /// Parent physical GPU PCI address (`0000:00:02.0`).
    pub parent_address: String,
    /// Mediated device type name (`i915-GVTg_V5_4`, `nvidia-256`, ...).
    pub type_name: String,
    /// Stable UUID of the mediated device instance; generated when empty.
    #[serde(default)]
    pub uuid: String,
    /// Friendly label for display.
    #[serde(default)]
    pub name: String,
    /// Expose the mediated GPU's framebuffer to the VM console (`display='on'`).
    #[serde(default)]
    pub display: bool,
}
}

vm_type! {
/// A USB device given to the VM, matched by its vendor/product IDs and
/// optionally disambiguated by serial number or physical port path.
pub struct VmUsb {
    /// Four hex digits each.
    pub vendor_id: String,
    pub product_id: String,
    pub name: String,
    /// USB serial number when the device reports one; identifies the exact
    /// device across ports.
    #[serde(default)]
    pub serial: String,
    /// Physical sysfs port path (`1-4`, `1-4.2`); disambiguates identical
    /// devices that have no serial number.
    #[serde(default)]
    pub port: String,
}
}

vm_type! {
/// A server share the guest can mount (virtiofs).
pub struct VmSharedFolder {
    /// The share's name on the server.
    pub share: String,
    /// What the guest mounts: `mount -t virtiofs TAG /mnt`.
    pub tag: String,
    pub read_only: bool,
}
}

vm_type! {
pub struct VmAutostart {
    pub enabled: bool,
    /// Lower starts first.
    pub order: u32,
    /// Seconds to wait after starting this VM before starting the next one.
    pub delay_seconds: u32,
}
}

/// How often scheduled backups run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../web/src/lib/api/generated/")]
#[serde(rename_all = "camelCase")]
pub enum VmBackupFrequency {
    Daily,
    Weekly,
}

vm_type! {
/// Scheduled backups of one VM.
pub struct VmBackupSchedule {
    pub frequency: VmBackupFrequency,
    /// Local hour, 0 to 23.
    pub hour: u32,
    /// For weekly backups, 0 (Monday) to 6.
    pub weekday: u32,
    /// The pool the backups go to (its `vm-backups` dataset).
    pub pool: String,
    /// How many backups to keep; older ones are removed after a new one
    /// completes.
    pub keep: u32,
}
}

vm_type! {
/// A VM as the server stores it.
pub struct VmConfig {
    /// Lowercase letters, digits and `-`, starting with a letter; at most 32.
    pub name: String,
    #[serde(default)]
    pub description: String,
    /// Fixed at creation; libvirt's identity of the VM.
    pub uuid: String,
    pub os: VmOs,
    /// The pool that holds its disks and state.
    pub pool: String,
    pub firmware: VmFirmware,
    /// An emulated TPM 2.0 (swtpm), kept with the VM's disks.
    pub tpm: bool,
    pub cpu: VmCpu,
    pub memory: VmMemory,
    pub disks: Vec<VmDisk>,
    pub cdroms: Vec<VmCdrom>,
    pub networks: Vec<VmNetwork>,
    #[serde(default)]
    pub pci: Vec<VmPci>,
    #[serde(default)]
    pub mdev: Vec<VmMdev>,
    #[serde(default)]
    pub usb: Vec<VmUsb>,
    #[serde(default)]
    pub graphics: VmGraphics,
    #[serde(default)]
    pub shared_folders: Vec<VmSharedFolder>,
    pub autostart: VmAutostart,
    /// Templates cannot start; new VMs are cloned from them.
    #[serde(default)]
    pub template: bool,
    /// The administrator confirmed that a passed-through GPU showing the
    /// server's own screen leaves that screen dark while the VM runs.
    #[serde(default)]
    pub console_loss_accepted: bool,
    #[serde(default)]
    #[ts(optional)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub backup_schedule: Option<VmBackupSchedule>,
    /// Unix seconds.
    #[ts(type = "number")]
    pub created_at: i64,
}
}

/// What a VM is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../web/src/lib/api/generated/")]
#[serde(rename_all = "camelCase")]
pub enum VmState {
    Running,
    Paused,
    /// The guest is shutting down after a request.
    ShuttingDown,
    Stopped,
    /// The guest crashed or QEMU failed.
    Crashed,
    /// The VM's pool is not mounted or libvirt does not know it.
    Unavailable,
}

vm_value! {
/// One VM in the list.
pub struct VmSummary {
    pub name: String,
    pub description: String,
    pub os: VmOs,
    pub state: VmState,
    pub pool: String,
    pub vcpus: u32,
    #[ts(type = "number")]
    pub memory_bytes: u64,
    #[ts(type = "number")]
    pub disk_bytes: u64,
    pub autostart: VmAutostart,
    pub template: bool,
    /// Addresses the guest agent or the NAT network's leases report.
    pub addresses: Vec<String>,
    /// Passthrough devices, by name, for the list's badges.
    pub passthrough: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub cpu_percent: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub memory_used_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub iso_attached: Option<bool>,
    // The first drive holds installer media. The guest does not report setup progress.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub installing: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub backup_health: Option<VmBackupHealth>,
}
}

vm_type! {
/// How a VM's backups are doing.
pub struct VmBackupHealth {
    /// When the last backup failed, unless one succeeded since.
    #[ts(type = "number | null")]
    pub failed_at: Option<i64>,
    /// The schedule passed a whole day or week without a backup.
    pub overdue: bool,
    /// When the last complete backup was made.
    #[ts(type = "number | null")]
    pub last_at: Option<i64>,
}
}

vm_type! {
/// A snapshot of a VM: disks, firmware variables, TPM and configuration.
pub struct VmSnapshot {
    /// The snapshot's id, such as `vm-20310504-080910`.
    pub id: String,
    pub label: String,
    #[ts(type = "number")]
    pub created_at: i64,
    /// Whether the VM was running when it was taken (crash-consistent).
    pub while_running: bool,
    #[ts(type = "number")]
    pub used_bytes: u64,
}
}

vm_type! {
/// A backup of a VM in a pool's `vm-backups` dataset.
pub struct VmBackup {
    /// `POOL:VM:STAMP`.
    pub id: String,
    pub vm: String,
    pub pool: String,
    #[ts(type = "number")]
    pub created_at: i64,
    #[ts(type = "number")]
    pub size_bytes: u64,
    /// SHA-256 of each stored file, from the backup's manifest.
    pub files: Vec<VmBackupFile>,
    /// False while it is being written or if it was interrupted.
    pub complete: bool,
    /// Made by the schedule, which also removes it. Others stay until
    /// someone deletes them.
    #[serde(default)]
    pub scheduled: bool,
}
}

vm_type! {
pub struct VmBackupFile {
    pub name: String,
    #[ts(type = "number")]
    pub size_bytes: u64,
    pub sha256: String,
}
}

vm_value! {
/// Background work on VMs: backups and restores.
pub struct VmJob {
    pub id: String,
    /// `backup` or `restore`.
    pub kind: String,
    pub vm: String,
    /// `queued`, `running`, `completed` or `failed`.
    pub state: String,
    /// 0 to 1.
    pub progress: f64,
    pub detail: String,
    #[ts(type = "number")]
    pub started_at: i64,
    /// Unix seconds; 0 while it runs.
    #[serde(default)]
    #[ts(type = "number")]
    pub finished_at: i64,
}
}

vm_type! {
/// `GET /api/v1/vms/{name}`.
pub struct VmDetails {
    pub config: VmConfig,
    pub state: VmState,
    pub addresses: Vec<String>,
    pub snapshots: Vec<VmSnapshot>,
    pub backups: Vec<VmBackup>,
    /// Space each volume uses on the pool.
    pub disk_usage: Vec<VmDiskUsage>,
    /// Templates and VMs cloned from this one, which keep its snapshots.
    pub clones: Vec<String>,
    /// What stops it from starting now, if anything (a missing passthrough
    /// device, no KVM, ...).
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_problem: Option<String>,
    /// Something to act on now: a guest that may still be frozen after a
    /// snapshot, an autostart held back.
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attention: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub uptime_seconds: Option<u64>,
    /// USB devices currently tracked for this running VM (both persistent and
    /// live hot-plugged for this run only).
    #[serde(default)]
    pub live_usb: Vec<VmUsbAttachment>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub backup_health: Option<VmBackupHealth>,
}
}

vm_type! {
/// A USB device tracked for a running VM session (live or persistent).
pub struct VmUsbAttachment {
    pub vendor_id: String,
    pub product_id: String,
    pub name: String,
    #[serde(default)]
    pub serial: String,
    #[serde(default)]
    pub port: String,
    #[serde(default)]
    pub bus: u32,
    #[serde(default)]
    pub device: u32,
    /// True if stored in the VM's persistent config; false if live-attached
    /// for this run only (forgotten when the VM stops).
    pub persistent: bool,
    /// True while plugged in and attached; false when unplugged and waiting
    /// for automatic reconnection during this run.
    pub connected: bool,
    /// Re-attach automatically if the same device disconnects and returns.
    pub auto_reconnect: bool,
}
}

vm_type! {
pub struct VmDiskUsage {
    pub disk: String,
    #[ts(type = "number")]
    pub used_bytes: u64,
}
}

vm_type! {
/// A host CPU, for pinning.
pub struct HostCpu {
    pub id: u32,
    pub core: u32,
    pub socket: u32,
    pub online: bool,
}
}

/// What a PCI device is, for grouping and warnings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../web/src/lib/api/generated/")]
#[serde(rename_all = "camelCase")]
pub enum PciKind {
    Gpu,
    Audio,
    Usb,
    Network,
    Storage,
    Bridge,
    Other,
}

/// Virtual GPU sharing mechanism supported by a physical GPU.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../web/src/lib/api/generated/")]
#[serde(rename_all = "camelCase")]
pub enum GpuSharingKind {
    /// Intel Gen12+ / Xe SR-IOV virtual functions.
    IntelSriov,
    /// Legacy Intel Gen8–Gen9.5 GVT-g mediated devices.
    IntelGvtg,
    /// NVIDIA vGPU mediated devices (when host driver exposes them).
    NvidiaVgpu,
    /// AMD MxGPU SR-IOV virtual functions (when host driver exposes them).
    AmdSriov,
}

vm_type! {
/// A mediated device profile exposed under `mdev_supported_types`.
pub struct MdevType {
    pub name: String,
    pub description: String,
    pub available: u32,
    pub device_api: String,
}
}

vm_type! {
/// Virtual GPU sharing status for a physical GPU.
pub struct GpuSharingInfo {
    pub kind: GpuSharingKind,
    /// Human-friendly GPU family name (e.g. `Intel Alder Lake (Gen12)`).
    pub family: String,
    /// Maximum virtual functions supported (0 for mdev-only GPUs).
    pub total_vfs: u32,
    /// Virtual functions active right now in sysfs (`sriov_numvfs`).
    pub active_vfs: u32,
    /// Virtual functions configured in boot options.
    pub configured_vfs: u32,
    /// True when VFs or mediated types are ready to assign now; false when
    /// boot parameters and a restart are needed first.
    pub ready: bool,
    /// Plain-language status or next step.
    pub note: String,
    /// Available mediated device profiles (GVT-g or NVIDIA vGPU).
    #[serde(default)]
    pub mdev_types: Vec<MdevType>,
    /// PCI addresses of active VFs belonging to this physical GPU.
    #[serde(default)]
    pub vf_addresses: Vec<String>,
}
}

vm_type! {
pub struct PciDevice {
    pub address: String,
    pub vendor_id: String,
    pub device_id: String,
    pub vendor: String,
    pub name: String,
    pub kind: PciKind,
    /// The way to its slot through the PCI bridges, `pci0000:00/1b.4/00.0`:
    /// bus numbers, which can change when a card is added, are left out.
    #[serde(default)]
    pub path: String,
    /// An NVMe drive's serial number, while the server's driver has it.
    #[serde(default)]
    pub serial: String,
    /// The kernel driver bound now; `vfio-pci` while a VM uses it.
    pub driver: String,
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub iommu_group: Option<u32>,
    /// Why the server itself needs this device, if it does (it holds the
    /// system disk, carries the network, shows the console).
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_use: Option<String>,
    /// VMs configured to use it.
    pub used_by: Vec<String>,
    /// True when this GPU is the host's primary boot display (`boot_vga=1`).
    #[serde(default)]
    pub boot_vga: bool,
    /// For an SR-IOV Virtual Function, the PCI address of its parent PF.
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub physfn: Option<String>,
    /// Virtual GPU sharing capability (SR-IOV or mediated devices), if any.
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sharing: Option<GpuSharingInfo>,
}
}

vm_type! {
pub struct IommuGroup {
    pub id: u32,
    /// Device addresses in the group.
    pub devices: Vec<String>,
}
}

vm_type! {
pub struct UsbDevice {
    pub vendor_id: String,
    pub product_id: String,
    pub name: String,
    /// `bus-port`, such as `1-4`.
    pub port: String,
    /// USB serial number, if reported by the device.
    #[serde(default)]
    pub serial: String,
    /// Current USB bus number (`busnum`).
    #[serde(default)]
    pub bus: u32,
    /// Current USB device address on the bus (`devnum`).
    #[serde(default)]
    pub device: u32,
    /// Link speed in Mbps (`12`, `480`, `5000`, `10000`), if known.
    #[serde(default)]
    pub speed: String,
    /// Active kernel driver on the host, if any.
    #[serde(default)]
    pub driver: String,
    /// Why the server itself needs this USB device, if it does (network
    /// uplink, system or pool disk).
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_use: Option<String>,
    /// VMs persistently configured to use it.
    pub used_by: Vec<String>,
    /// Running VM that currently has this device attached (live or persistent).
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub live_vm: Option<String>,
}
}

vm_type! {
/// A DRM render node on the host (`/dev/dri/renderD128`).
pub struct HostRenderNode {
    pub path: String,
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pci_address: Option<String>,
    pub name: String,
    pub driver: String,
    /// True for a real hardware GPU render node; false for software/vgem.
    pub hardware: bool,
    pub virgl: bool,
    pub venus: bool,
}
}

vm_type! {
/// Host 3D graphics (VirGL / Venus) capabilities for VMs.
#[derive(Default)]
pub struct HostGraphics {
    pub accel3d_available: bool,
    pub venus_available: bool,
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub venus_problem: Option<String>,
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_render_node: Option<String>,
    #[serde(default)]
    pub render_nodes: Vec<HostRenderNode>,
}
}

vm_type! {
/// A network interface or bridge a VM can use.
pub struct HostInterface {
    pub name: String,
    /// `ethernet`, `bridge` or `wifi`.
    pub kind: String,
    pub up: bool,
    /// Carries the server's default route.
    pub default_route: bool,
}
}

vm_type! {
/// A physical disk a VM may take over: not the system disk, not in a pool,
/// not imported.
pub struct PassthroughDisk {
    pub disk_id: String,
    pub by_id: String,
    pub model: String,
    pub serial: String,
    #[ts(type = "number")]
    pub size_bytes: u64,
    /// What is on it now, such as `ntfs "Games"`; empty for an empty disk.
    pub contents: String,
    pub used_by: Vec<String>,
}
}

vm_type! {
/// `GET /api/v1/vms/host`: what this server can give VMs.
pub struct VmHost {
    /// KVM is available.
    pub kvm: bool,
    /// Why not, in plain words.
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kvm_problem: Option<String>,
    /// `intel`, `amd` or empty.
    pub cpu_vendor: String,
    pub cpu_model: String,
    /// The IOMMU is on, so PCI devices can be passed through.
    pub iommu: bool,
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub iommu_problem: Option<String>,
    pub cpus: Vec<HostCpu>,
    #[ts(type = "number")]
    pub memory_total_bytes: u64,
    #[ts(type = "number")]
    pub memory_available_bytes: u64,
    #[ts(type = "number")]
    pub hugepage_bytes: u64,
    #[ts(type = "number")]
    pub hugepages_free: u64,
    pub interfaces: Vec<HostInterface>,
    pub pci: Vec<PciDevice>,
    pub iommu_groups: Vec<IommuGroup>,
    pub usb: Vec<UsbDevice>,
    pub disks: Vec<PassthroughDisk>,
    /// 3D acceleration (VirGL / Venus) capabilities on this host.
    #[serde(default)]
    pub graphics: HostGraphics,
    /// Pools VMs can live on.
    pub pools: Vec<String>,
    /// Shares a VM can mount.
    pub shares: Vec<String>,
    pub boot: BootOptionsStatus,
}
}

vm_type! {
/// Persistent SR-IOV virtual function configuration for one physical GPU.
pub struct SriovVfConfig {
    /// Physical function PCI address (`0000:00:02.0`).
    pub address: String,
    /// Number of virtual functions to create at boot (0 disables sharing).
    pub num_vfs: u32,
    /// Host driver (`i915`, `xe`, `amdgpu`, ...).
    #[serde(default)]
    pub driver: String,
}
}

vm_type! {
/// Kernel settings for passthrough, applied at the next start. They change
/// the kernel command line and the initramfs, so the server rebuilds and
/// signs its kernel image with its own key.
pub struct BootOptions {
    /// PCI addresses that `vfio-pci` claims at boot, before any host driver.
    pub vfio: Vec<String>,
    /// Host CPUs kept free of the server's own work (`isolcpus`,
    /// `nohz_full`, `rcu_nocbs`), for pinned VMs.
    pub isolated_cpus: Vec<u32>,
    /// `pcie_acs_override=downstream,multifunction`: splits IOMMU groups
    /// on boards that do not isolate their slots. Weakens isolation between
    /// devices; only kernels with the ACS override patch honour it.
    pub acs_override: bool,
    /// `intel_iommu=on iommu=pt` (Intel) or `iommu=pt` (AMD).
    pub iommu: bool,
    /// Physical GPUs configured to create SR-IOV virtual functions at boot.
    #[serde(default)]
    pub sriov_vfs: Vec<SriovVfConfig>,
    /// Enable legacy Intel GVT-g (`i915.enable_gvt=1`) for Gen8–Gen9.5 iGPUs.
    #[serde(default)]
    pub gvtg: bool,
}
}

vm_type! {
pub struct BootOptionsStatus {
    /// What the next start uses.
    pub configured: BootOptions,
    /// What this start used.
    pub active: BootOptions,
    /// Configured and active differ.
    pub restart_needed: bool,
    /// The running kernel honours `pcie_acs_override`.
    pub acs_override_supported: bool,
    /// Why boot options cannot change now (a system update is waiting for
    /// its restart), if they cannot.
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub locked: Option<String>,
    /// The last change did not start: the server returned to the boot
    /// options before it, and says so here.
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reverted: Option<String>,
}
}

vm_type! {
/// An installer image in the ISO library.
pub struct IsoImage {
    pub name: String,
    #[ts(type = "number")]
    pub size_bytes: u64,
    /// Lowercase hex, computed when it was added.
    pub sha256: String,
    #[ts(type = "number")]
    pub added_at: i64,
    /// Where it was downloaded from, if it was.
    #[serde(default)]
    pub source: String,
    /// VMs whose drive holds it.
    pub used_by: Vec<String>,
}
}

vm_value! {
/// An ISO being downloaded or uploaded.
pub struct IsoTransfer {
    pub name: String,
    /// The URL, or `upload`.
    pub source: String,
    #[ts(type = "number")]
    pub received_bytes: u64,
    #[ts(optional, type = "number")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_bytes: Option<u64>,
    /// `running`, `failed` or `verifying`.
    pub state: String,
    #[serde(default)]
    pub error: String,
    /// The SHA-256 the administrator expects, checked at the end.
    #[serde(default)]
    pub expected_sha256: String,
}
}

vm_value! {
/// `GET /api/v1/vms/library`.
pub struct IsoLibrary {
    /// The dataset holding the library, once set up.
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dataset: Option<String>,
    #[ts(type = "number")]
    pub free_bytes: u64,
    pub images: Vec<IsoImage>,
    /// GPU option ROM files (`.rom`), for passthrough.
    pub roms: Vec<IsoImage>,
    pub transfers: Vec<IsoTransfer>,
}
}

vm_value! {
/// `GET /api/v1/vms`.
pub struct VmsOverview {
    pub kvm: bool,
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kvm_problem: Option<String>,
    pub vms: Vec<VmSummary>,
    pub jobs: Vec<VmJobSummary>,
    /// Pools whose `vms` dataset this server did not create (another
    /// server's VMs, or files from elsewhere): shown, never used, until an
    /// administrator imports them.
    #[serde(default)]
    pub foreign: Vec<ForeignVms>,
}
}

vm_type! {
pub struct ForeignVms {
    pub pool: String,
    /// The VMs found there, by name.
    pub vms: Vec<String>,
    /// Why they are not used as they are.
    pub reason: String,
}
}

vm_type! {
/// A running or recent job, as the list shows it.
pub struct VmJobSummary {
    pub id: String,
    pub kind: String,
    pub vm: String,
    pub state: String,
    /// 0 to 1000.
    pub permille: u32,
    pub detail: String,
}
}

vm_value! {
/// One sample of a running VM.
pub struct VmSample {
    #[ts(type = "number")]
    pub at: i64,
    /// Of the VM's own CPUs, 0 to 100.
    pub cpu_percent: f64,
    /// What the guest uses, when the balloon reports it; otherwise its size.
    #[ts(type = "number")]
    pub memory_used_bytes: u64,
    #[ts(type = "number")]
    pub memory_bytes: u64,
    pub disk_read_bytes_per_second: f64,
    pub disk_write_bytes_per_second: f64,
    pub net_receive_bytes_per_second: f64,
    pub net_transmit_bytes_per_second: f64,
}
}

vm_value! {
/// `GET /api/v1/vms/{name}/stats`: recent samples, oldest first, every two
/// seconds while someone watches.
pub struct VmStats {
    pub samples: Vec<VmSample>,
}
}

vm_type! {
/// One app or VM on the Overview. `GET /api/v1/workloads`.
pub struct Workload {
    /// `app` or `vm`.
    pub kind: String,
    /// The app id or VM name.
    pub id: String,
    pub name: String,
    /// Apps: `running`, `starting`, `unhealthy`, `stopped`. VMs: the
    /// `VmState` names.
    pub status: String,
    /// Apps: their version. VMs: `4 CPUs · 8 GiB`.
    pub detail: String,
    /// Where to open it: the app's web address; empty for VMs.
    pub url: String,
    /// The dashboard page that manages it: `apps` or `vms`.
    pub page: String,
}
}

vm_type! {
/// `GET /api/v1/workloads`: apps and VMs together for the Overview. Members
/// get an empty list.
pub struct Workloads {
    pub items: Vec<Workload>,
    /// Counts by kind and whether they are running, for summary tiles.
    pub apps_running: u32,
    pub apps_total: u32,
    pub vms_running: u32,
    pub vms_total: u32,
}
}

/// How one point of the computer check turned out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../web/src/lib/api/generated/")]
#[serde(rename_all = "camelCase")]
pub enum CheckState {
    /// As it should be.
    Good,
    /// Can work, with something to know first.
    Note,
    /// Stands in the way.
    Problem,
}

vm_type! {
/// One point of the computer check, in words for people.
pub struct CheckPoint {
    pub state: CheckState,
    pub title: String,
    pub text: String,
}
}

vm_type! {
/// `GET /api/v1/vms/computer-check`: whether a VM could have this computer's
/// graphics, monitor and SSDs. Found by reading only; nothing is changed and
/// no disk is opened.
pub struct ComputerCheck {
    /// The answer in one sentence.
    pub summary: String,
    pub state: CheckState,
    pub points: Vec<CheckPoint>,
}
}

vm_type! {
/// `POST /api/v1/vms/{name}/console`: a single-use ticket for the console's
/// WebSocket, valid for 30 seconds.
pub struct ConsoleTicket {
    pub ticket: String,
}
}

vm_type! {
/// `POST /api/v1/vms/library/downloads`.
pub struct IsoDownloadRequest {
    pub url: String,
    /// The file name to save as; must end in `.iso`.
    pub name: String,
    /// Optional; the download fails if the result differs.
    #[serde(default)]
    pub sha256: String,
}
}
