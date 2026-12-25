// Sample virtual machines for the demo screens.
import type { IsoLibrary } from "./lib/api/generated/IsoLibrary";
import type { Operation } from "./lib/api/generated/Operation";
import type { PciDevice } from "./lib/api/generated/PciDevice";
import type { VmConfig } from "./lib/api/generated/VmConfig";
import type { VmDetails } from "./lib/api/generated/VmDetails";
import type { VmHost } from "./lib/api/generated/VmHost";
import type { VmSample } from "./lib/api/generated/VmSample";
import type { VmsOverview } from "./lib/api/generated/VmsOverview";
import type { Workloads } from "./lib/api/generated/Workloads";
import { storage } from "./demo-storage";
import type { VmSource } from "./lib/vms/source";

const GIB = 1024 ** 3;
const now = Math.floor(Date.now() / 1000);

const win11: VmConfig = {
  name: "win11",
  description: "Gaming and Office",
  uuid: "6f1b1e0a-8f3c-4d2e-9a7b-0c1d2e3f4a5b",
  os: "windows11",
  pool: "tank",
  firmware: "uefiSecureBoot",
  tpm: true,
  cpu: { sockets: 1, cores: 4, threads: 2, pinning: [4, 5, 6, 7, 12, 13, 14, 15] },
  memory: { maxBytes: 16 * GIB, currentBytes: 16 * GIB, balloon: false, hugepages: true },
  disks: [
    { id: "disk0", bus: "virtio", source: { kind: "volume", sizeBytes: 256 * GIB, format: "raw" } },
    { id: "disk1", bus: "sata", source: { kind: "physical", diskId: "wwn-0x5000c500a1b2c3d4", byId: "/dev/disk/by-id/wwn-0x5000c500a1b2c3d4", model: "WD Blue SN580 2TB", serial: "23411K801234", sizeBytes: 2_000_398_934_016 } },
  ],
  cdroms: [{ iso: "Win11_25H2_English_x64.iso", sha256: "", transfer: "" }, { iso: "virtio-win.iso", sha256: "", transfer: "" }],
  networks: [{ mode: { kind: "lan", interface: "enp3s0" }, mac: "52:54:00:3a:7f:21", model: "virtio" }],
  pci: [
    { address: "0000:02:00.0", vendorId: "10de", deviceId: "2504", name: "GeForce RTX 3060", rom: "rtx3060.rom", romSha256: "", path: "pci0000:00/02:00.0", serial: "" },
    { address: "0000:02:00.1", vendorId: "10de", deviceId: "228e", name: "GA106 High Definition Audio Controller", rom: "", romSha256: "", path: "pci0000:00/02:00.1", serial: "" },
  ],
  mdev: [],
  usb: [{ vendorId: "046d", productId: "c52b", name: "Logitech USB Receiver", serial: "", port: "1-4" }],
  graphics: { accel3d: false, vulkan: false, renderNode: "", rescueScreen: false },
  sharedFolders: [{ share: "media", tag: "media", readOnly: true }],
  autostart: { enabled: true, order: 20, delaySeconds: 30 },
  template: false,
  consoleLossAccepted: false,
  backupSchedule: { frequency: "weekly", hour: 3, weekday: 6, pool: "backup", keep: 4 },
  createdAt: now - 40 * 86400,
};

export const vmsOverview: VmsOverview = {
  kvm: true,
  foreign: [],
  vms: [
    { name: "home-assistant", description: "Home Assistant OS", os: "linux", state: "running", pool: "tank", vcpus: 2, memoryBytes: 4 * GIB, diskBytes: 9 * GIB, autostart: { enabled: true, order: 10, delaySeconds: 60 }, template: false, addresses: ["192.168.1.40"], passthrough: ["Sonoff Zigbee 3.0"], cpuPercent: 6.4, memoryUsedBytes: 1.8 * GIB, isoAttached: false, installing: false },
    { name: "win11", description: "Gaming and Office", os: "windows11", state: "running", pool: "tank", vcpus: 8, memoryBytes: 16 * GIB, diskBytes: 182 * GIB, autostart: { enabled: true, order: 20, delaySeconds: 30 }, template: false, addresses: ["192.168.1.52"], passthrough: ["GeForce RTX 3060"], cpuPercent: 24.2, memoryUsedBytes: 8.6 * GIB, isoAttached: true, installing: false },
    { name: "debian-lab", description: "Debian 13 installer", os: "linux", state: "running", pool: "fast", vcpus: 4, memoryBytes: 8 * GIB, diskBytes: 21 * GIB, autostart: { enabled: false, order: 10, delaySeconds: 0 }, template: false, addresses: [], passthrough: [], cpuPercent: 48.5, memoryUsedBytes: 1.2 * GIB, isoAttached: true, installing: true },
    { name: "debian-dev", description: "", os: "linux", state: "stopped", pool: "fast", vcpus: 4, memoryBytes: 8 * GIB, diskBytes: 21 * GIB, autostart: { enabled: false, order: 10, delaySeconds: 0 }, template: false, addresses: [], passthrough: [], isoAttached: false, installing: false },
    { name: "ubuntu-base", description: "Ubuntu 26.04 with updates", os: "linux", state: "stopped", pool: "tank", vcpus: 2, memoryBytes: 4 * GIB, diskBytes: 6 * GIB, autostart: { enabled: false, order: 10, delaySeconds: 0 }, template: true, addresses: [], passthrough: [] },
  ],
  jobs: [{ id: "j1", kind: "backup", vm: "home-assistant", state: "running", permille: 640, detail: "disk0: 5.8 of 9 GB" }],
};

export const vmDetails: VmDetails = {
  config: win11,
  state: "running",
  addresses: ["192.168.1.52", "fe80::5054:ff:fe3a:7f21"],
  snapshots: [
    { id: "vm-20310402-180000", label: "Before the 25H2 update", createdAt: now - 12 * 86400, whileRunning: false, usedBytes: 14_200_000_000 },
    { id: "vm-20310410-090000", label: "", createdAt: now - 4 * 86400, whileRunning: true, usedBytes: 3_100_000_000 },
  ],
  backups: [
    { id: "backup:win11:20310413-030000", vm: "win11", pool: "backup", createdAt: now - 3 * 86400, sizeBytes: 96_400_000_000, complete: true, scheduled: true, files: [
      { name: "disk0.qcow2", sizeBytes: 96_300_000_000, sha256: "9f2c4e0b7d1a6c3e5f8a2b4d6e0c1f3a5b7d9e1f2a4c6e8b0d2f4a6c8e0b2d4f" },
      { name: "nvram.fd", sizeBytes: 540_672, sha256: "1b3d5f7a9c2e4f6a8b0d2f4a6c8e0b2d4f6a8c0e2b4d6f8a0c2e4b6d8f0a2c4e" },
      { name: "tpm.tar", sizeBytes: 20_480, sha256: "7e9a1c3e5b7d9f1a3c5e7b9d1f3a5c7e9b1d3f5a7c9e1b3d5f7a9c1e3b5d7f9a" },
      { name: "vm.json", sizeBytes: 2_104, sha256: "3c5e7a9b1d3f5c7e9a1b3d5f7c9e1a3b5d7f9c1e3a5b7d9f1c3e5a7b9d1f3c5e" },
    ] },
    { id: "backup:win11:20310406-030000", vm: "win11", pool: "backup", createdAt: now - 10 * 86400, sizeBytes: 94_800_000_000, complete: true, scheduled: true, files: [] },
  ],
  diskUsage: [{ disk: "disk0", usedBytes: 182_000_000_000 }],
  clones: [],
  uptimeSeconds: 3 * 86400 + 11 * 3600,
  liveUsb: [
    { vendorId: "046d", productId: "c52b", name: "Logitech USB Receiver", serial: "", port: "1-4", bus: 1, device: 4, persistent: true, connected: true, autoReconnect: true },
  ],
};

const pci = (address: string, vendorId: string, deviceId: string, vendor: string, name: string, kind: PciDevice["kind"], driver: string, iommuGroup: number, extra: Partial<PciDevice> = {}): PciDevice => ({ address, vendorId, deviceId, vendor, name, kind, driver, iommuGroup, path: `pci0000:00/${address.slice(5)}`, serial: "", usedBy: [], bootVga: false, ...extra });

export const vmHost: VmHost = {
  kvm: true,
  cpuVendor: "intel",
  cpuModel: "Intel Core i7-12700",
  iommu: true,
  cpus: Array.from({ length: 20 }, (_, id) => ({ id, core: id % 10, socket: 0, online: true })),
  memoryTotalBytes: 64 * GIB,
  memoryAvailableBytes: 29 * GIB,
  hugepageBytes: 2 * 1024 * 1024,
  hugepagesFree: 0,
  interfaces: [
    { name: "enp3s0", kind: "ethernet", up: true, defaultRoute: true },
    { name: "enp4s0", kind: "ethernet", up: false, defaultRoute: false },
  ],
  pci: [
    pci("0000:00:02.0", "8086", "4680", "Intel Corporation", "AlderLake-S GT1", "gpu", "i915", 0, {
      hostUse: "shows the server's own screen",
      bootVga: true,
      sharing: {
        kind: "intelSriov",
        family: "Intel Alder Lake (Gen12)",
        totalVfs: 7,
        activeVfs: 2,
        configuredVfs: 2,
        ready: true,
        note: "2 of 7 virtual GPUs active. Assign one per VM while the server keeps its own display.",
        mdevTypes: [],
        vfAddresses: ["0000:00:02.1", "0000:00:02.2"],
      },
    }),
    pci("0000:00:02.1", "8086", "4680", "Intel Corporation", "AlderLake-S GT1 (VF #1)", "gpu", "vfio-pci", 20, { physfn: "0000:00:02.0", usedBy: ["debian-lab"] }),
    pci("0000:00:02.2", "8086", "4680", "Intel Corporation", "AlderLake-S GT1 (VF #2)", "gpu", "vfio-pci", 21, { physfn: "0000:00:02.0" }),
    pci("0000:00:14.0", "8086", "7ae0", "Intel Corporation", "Alder Lake-S PCH USB 3.2 xHCI", "usb", "xhci_hcd", 5),
    pci("0000:00:17.0", "8086", "7ae2", "Intel Corporation", "Alder Lake-S PCH SATA Controller", "storage", "ahci", 6, { hostUse: "holds a pool disk (sda)" }),
    pci("0000:01:00.0", "144d", "a80a", "Samsung Electronics", "NVMe SSD Controller PM9A1/980PRO", "storage", "nvme", 11, { hostUse: "holds the system disk (nvme0n1)" }),
    pci("0000:02:00.0", "10de", "2504", "NVIDIA Corporation", "GeForce RTX 3060", "gpu", "vfio-pci", 12, { usedBy: ["win11"] }),
    pci("0000:02:00.1", "10de", "228e", "NVIDIA Corporation", "GA106 High Definition Audio Controller", "audio", "vfio-pci", 12, { usedBy: ["win11"] }),
    pci("0000:03:00.0", "8086", "15f3", "Intel Corporation", "Ethernet Controller I225-V", "network", "igc", 13, { hostUse: "carries the server's network (enp3s0)" }),
    pci("0000:04:00.0", "8086", "15f3", "Intel Corporation", "Ethernet Controller I225-V", "network", "igc", 14),
    pci("0000:05:00.0", "1912", "0015", "Renesas Technology", "uPD720202 USB 3.0 Host Controller", "usb", "xhci_hcd", 15),
  ],
  iommuGroups: [0, 5, 6, 11, 12, 13, 14, 15, 20, 21].map((id) => ({ id, devices: [] })),
  usb: [
    { vendorId: "046d", productId: "c52b", name: "Logitech USB Receiver", port: "1-4", serial: "", bus: 1, device: 4, speed: "12", driver: "usbfs", usedBy: ["win11"], liveVm: "win11" },
    { vendorId: "10c4", productId: "ea60", name: "ITead Sonoff Zigbee 3.0 USB Dongle Plus", port: "1-6", serial: "SONOFF-Z3-9941", bus: 1, device: 6, speed: "12", driver: "usbfs", usedBy: ["home-assistant"], liveVm: "home-assistant" },
    { vendorId: "1050", productId: "0407", name: "Yubico YubiKey 5 NFC", port: "1-8", serial: "24810922", bus: 1, device: 9, speed: "12", driver: "usbfs", usedBy: [], liveVm: "home-assistant" },
    { vendorId: "0781", productId: "5583", name: "SanDisk Ultra Fit", port: "2-1", serial: "4C5300011805", bus: 2, device: 3, speed: "5000", driver: "usb-storage", usedBy: [] },
  ],
  graphics: {
    accel3dAvailable: true,
    venusAvailable: true,
    defaultRenderNode: "/dev/dri/renderD128",
    renderNodes: [
      { path: "/dev/dri/renderD128", pciAddress: "0000:00:02.0", name: "AlderLake-S GT1", driver: "i915", hardware: true, virgl: true, venus: true },
    ],
  },
  disks: [
    { diskId: "wwn-0x5000c500a1b2c3d4", byId: "/dev/disk/by-id/wwn-0x5000c500a1b2c3d4", model: "WD Blue SN580 2TB", serial: "23411K801234", sizeBytes: 2_000_398_934_016, contents: "ntfs \"Games\"", usedBy: ["win11"] },
  ],
  pools: ["tank", "fast", "backup"],
  shares: ["media", "photos", "documents"],
  boot: {
    configured: { vfio: ["0000:02:00.0", "0000:02:00.1"], isolatedCpus: [4, 5, 6, 7, 14, 15, 16, 17], acsOverride: false, iommu: true, sriovVfs: [{ address: "0000:00:02.0", numVfs: 2, driver: "i915" }], gvtg: false },
    active: { vfio: ["0000:02:00.0", "0000:02:00.1"], isolatedCpus: [4, 5, 6, 7], acsOverride: false, iommu: true, sriovVfs: [{ address: "0000:00:02.0", numVfs: 2, driver: "i915" }], gvtg: false },
    restartNeeded: true,
    acsOverrideSupported: false,
  },
};

export const isoLibrary: IsoLibrary = {
  dataset: "tank/vm-library",
  freeBytes: 2_310_000_000_000,
  images: [
    { name: "linux-cloud.qcow2", sizeBytes: 638_000_000, sha256: "9".repeat(64), addedAt: now - 86400, source: "upload", usedBy: [] },
    { name: "Win11_25H2_English_x64.iso", sizeBytes: 7_890_000_000, sha256: "d141f6030fed50f75e2b03e1eb2e53646c4b21e5386047cb860af5223f102a32", addedAt: now - 30 * 86400, source: "upload", usedBy: ["win11"] },
    { name: "virtio-win.iso", sizeBytes: 753_000_000, sha256: "57b0f6dc8dc92dc2ae8621f8b1bfbd8a873de9bedc788c4c4b305ea28acc77cd", addedAt: now - 30 * 86400, source: "https://fedorapeople.org/groups/virt/virtio-win/direct-downloads/stable-virtio/virtio-win.iso", usedBy: ["win11"] },
    { name: "debian-13.2.0-amd64-netinst.iso", sizeBytes: 784_000_000, sha256: "677c4d57aa034dc192b5191870141057574c1b05df2b9569c0ee08aa4e32125d", addedAt: now - 9 * 86400, source: "https://cdimage.debian.org/debian-cd/current/amd64/iso-cd/debian-13.2.0-amd64-netinst.iso", usedBy: [] },
  ],
  roms: [{ name: "rtx3060.rom", sizeBytes: 1_048_576, sha256: "4a6c8e0b2d4f6a8c0e2b4d6f8a0c2e4b6d8f0a2c4e6b8d0f2a4c6e8b0d2f4a6c", addedAt: now - 20 * 86400, source: "upload", usedBy: ["win11"] }],
  transfers: [{ name: "ubuntu-26.04-live-server-amd64.iso", source: "https://releases.ubuntu.com/26.04/ubuntu-26.04-live-server-amd64.iso", receivedBytes: 1_920_000_000, totalBytes: 3_100_000_000, state: "running", error: "", expectedSha256: "" }],
};

export const workloads: Workloads = {
  items: [
    { kind: "app", id: "jellyfin", name: "Jellyfin", status: "running", detail: "12.3", url: "https://tower-jellyfin.local", page: "apps" },
    { kind: "app", id: "vaultwarden", name: "Vaultwarden", status: "running", detail: "1.37.5", url: "https://tower-vaultwarden.local", page: "apps" },
    { kind: "vm", id: "home-assistant", name: "home-assistant", status: "running", detail: "2 CPUs · 4 GiB", url: "", page: "vms" },
    { kind: "vm", id: "win11", name: "win11", status: "running", detail: "8 CPUs · 16 GiB", url: "", page: "vms" },
    { kind: "vm", id: "debian-dev", name: "debian-dev", status: "stopped", detail: "4 CPUs · 8 GiB", url: "", page: "vms" },
  ],
  appsRunning: 2,
  appsTotal: 3,
  vmsRunning: 2,
  vmsTotal: 3,
};

function samples(): VmSample[] {
  return Array.from({ length: 40 }, (_, i) => ({
    at: now - (40 - i) * 2,
    cpuPercent: 22 + 18 * Math.sin(i / 4) + (i % 7) * 2,
    memoryUsedBytes: (9.5 + Math.sin(i / 9)) * GIB,
    memoryBytes: 16 * GIB,
    diskReadBytesPerSecond: 3_000_000 + 2_000_000 * Math.abs(Math.sin(i / 3)),
    diskWriteBytesPerSecond: 900_000 + 700_000 * Math.abs(Math.cos(i / 5)),
    netReceiveBytesPerSecond: 1_400_000 + 1_100_000 * Math.abs(Math.sin(i / 6)),
    netTransmitBytesPerSecond: 220_000 + 90_000 * Math.abs(Math.cos(i / 2)),
  }));
}

const done: Operation = { id: "0".repeat(32), operation: "vm-power", state: "completed", plan: {}, planSha256: "", progress: "", result: null };

const homeAssistant: VmConfig = {
  name: "home-assistant",
  description: "Home Assistant OS",
  uuid: "3a2d4e1f-9b8c-4a7d-8e6f-1a2b3c4d5e6f",
  os: "linux",
  pool: "tank",
  firmware: "uefi",
  tpm: false,
  cpu: { sockets: 1, cores: 2, threads: 1, pinning: [] },
  memory: { maxBytes: 4 * GIB, currentBytes: 4 * GIB, balloon: true, hugepages: false },
  disks: [{ id: "disk0", bus: "virtio", source: { kind: "volume", sizeBytes: 32 * GIB, format: "raw" } }],
  cdroms: [],
  networks: [{ mode: { kind: "lan", interface: "enp3s0" }, mac: "52:54:00:1a:2b:3c", model: "virtio" }],
  pci: [],
  mdev: [],
  usb: [{ vendorId: "10c4", productId: "ea60", name: "ITead Sonoff Zigbee 3.0 USB Dongle Plus", serial: "SONOFF-Z3-9941", port: "1-6" }],
  graphics: { accel3d: false, vulkan: false, renderNode: "", rescueScreen: false },
  sharedFolders: [],
  autostart: { enabled: true, order: 10, delaySeconds: 60 },
  template: false,
  consoleLossAccepted: false,
  backupSchedule: { frequency: "daily", hour: 2, weekday: 0, pool: "backup", keep: 7 },
  createdAt: now - 65 * 86400,
};

const debianDev: VmConfig = {
  name: "debian-dev",
  description: "Debian 13 lab",
  uuid: "9c8b7a6d-5e4f-3a2b-1c0d-9e8f7a6b5c4d",
  os: "linux",
  pool: "fast",
  firmware: "uefi",
  tpm: false,
  cpu: { sockets: 1, cores: 4, threads: 1, pinning: [] },
  memory: { maxBytes: 8 * GIB, currentBytes: 8 * GIB, balloon: true, hugepages: false },
  disks: [{ id: "disk0", bus: "virtio", source: { kind: "volume", sizeBytes: 64 * GIB, format: "raw" } }],
  cdroms: [{ iso: "debian-13.2.0-amd64-netinst.iso", sha256: "", transfer: "" }],
  networks: [{ mode: { kind: "nat" }, mac: "52:54:00:9a:8b:7c", model: "virtio" }],
  pci: [],
  mdev: [],
  usb: [],
  graphics: { accel3d: true, vulkan: true, renderNode: "", rescueScreen: false },
  sharedFolders: [],
  autostart: { enabled: false, order: 10, delaySeconds: 0 },
  template: false,
  consoleLossAccepted: false,
  createdAt: now - 14 * 86400,
};

const detailsByName: Record<string, VmDetails> = {
  "home-assistant": {
    config: homeAssistant,
    state: "running",
    addresses: ["192.168.1.40"],
    snapshots: [
      { id: "vm-20310408-030000", label: "Before 2026.12 core update", createdAt: now - 8 * 86400, whileRunning: true, usedBytes: 1_200_000_000 },
      { id: "vm-20310415-030000", label: "Zigbee coordinator setup", createdAt: now - 1 * 86400, whileRunning: true, usedBytes: 640_000_000 },
    ],
    backups: [
      { id: "backup:home-assistant:20310416-020000", vm: "home-assistant", pool: "backup", createdAt: now - 6 * 3600, sizeBytes: 8_900_000_000, complete: true, scheduled: true, files: [] },
    ],
    diskUsage: [{ disk: "disk0", usedBytes: 9_200_000_000 }],
    clones: [],
    uptimeSeconds: 18 * 86400 + 4 * 3600,
    liveUsb: [
      { vendorId: "10c4", productId: "ea60", name: "ITead Sonoff Zigbee 3.0 USB Dongle Plus", serial: "SONOFF-Z3-9941", port: "1-6", bus: 1, device: 6, persistent: true, connected: true, autoReconnect: true },
      { vendorId: "1050", productId: "0407", name: "Yubico YubiKey 5 NFC", serial: "24810922", port: "1-8", bus: 1, device: 9, persistent: false, connected: true, autoReconnect: true },
    ],
  },
  win11: vmDetails,
  "debian-lab": {
    config: { ...debianDev, name: "debian-lab" },
    state: "running",
    addresses: [],
    snapshots: [],
    backups: [],
    diskUsage: [{ disk: "disk0", usedBytes: 3_400_000_000 }],
    clones: [],
    uptimeSeconds: 14 * 60,
    liveUsb: [],
  },
  "debian-dev": {
    config: debianDev,
    state: "stopped",
    addresses: [],
    snapshots: [],
    backups: [],
    diskUsage: [{ disk: "disk0", usedBytes: 21_000_000_000 }],
    clones: [],
    liveUsb: [],
  },
};

function demoPreviewSvg(name: string): string {
  const lines =
    name === "home-assistant"
      ? [
          { y: 36, fill: "#38bdf8", text: "Home Assistant OS 14.2 - ha.local:8123" },
          { y: 62, fill: "#a1a1aa", text: "System information:" },
          { y: 84, fill: "#e4e4e7", text: "IPv4 addresses for enp1s0: 192.168.1.40/24" },
          { y: 104, fill: "#e4e4e7", text: "Core version: 2026.12.1 · Supervisor: 2026.12.0" },
          { y: 124, fill: "#e4e4e7", text: "Zigbee coordinator: /dev/ttyUSB0 (Sonoff 3.0)" },
          { y: 156, fill: "#4ade80", text: "ha &gt; _" },
        ]
      : name === "debian-lab"
        ? [
            { y: 36, fill: "#60a5fa", text: "Debian GNU/Linux 13 Installer" },
            { y: 66, fill: "#e4e4e7", text: "Installing the base system..." },
            { y: 92, fill: "#a1a1aa", text: "Unpacking linux-image-amd64 (68%)" },
            { y: 120, fill: "#38bdf8", text: "[################........] 68%" },
          ]
        : [
            { y: 36, fill: "#60a5fa", text: `${name} · 1920x1080` },
            { y: 66, fill: "#e4e4e7", text: "Guest display active via noVNC" },
            { y: 94, fill: "#4ade80", text: "Ready" },
          ];
  const body = lines
    .map((l) => `<text x="18" y="${l.y}" fill="${l.fill}" font-family="monospace" font-size="13">${l.text}</text>`)
    .join("");
  const svg = `<svg xmlns="http://www.w3.org/2000/svg" width="384" height="240" viewBox="0 0 384 240"><rect width="384" height="240" fill="#0d1117"/>${body}</svg>`;
  return `data:image/svg+xml;charset=utf-8,${encodeURIComponent(svg)}`;
}

export function demoSource(options: { noKvm?: boolean; noLibrary?: boolean } = {}): VmSource {
  return {
    overview: async () => (options.noKvm ? { ...vmsOverview, kvm: false, kvmProblem: "The processor supports virtualization, but it is turned off. Turn on Intel VT-x (Virtualization Technology) in the server's firmware settings, then restart." } : vmsOverview),
    host: async () => vmHost,
    computerCheck: async () => ({
      summary: "Nothing found stands in the way of giving this computer's devices to a VM. Whether the monitor then shows a picture, only a try can tell.",
      state: "note",
      points: [
        { state: "good", title: "Devices for VMs", text: "The computer can keep a VM's devices apart from everything else (IOMMU)." },
        { state: "note", title: "Monitor", text: "In use now: HDMI 1 of UHD Graphics 770. Give the VM the graphics the monitor is connected to." },
      ],
    }),
    preset: async (os, name, pool, iso) => ({ ...win11, name, pool, os, description: "", pci: [], usb: [], sharedFolders: [], autostart: { enabled: false, order: 10, delaySeconds: 0 }, backupSchedule: undefined, cpu: { sockets: 1, cores: 2, threads: 2, pinning: [] }, memory: { maxBytes: 8 * GIB, currentBytes: 8 * GIB, balloon: false, hugepages: false }, disks: [{ id: "disk0", bus: "sata", source: { kind: "volume", sizeBytes: 80 * GIB, format: "raw" } }], cdroms: [{ iso, sha256: "", transfer: "" }, { iso: "virtio-win.iso", sha256: "", transfer: "" }], networks: [{ mode: { kind: "nat" }, mac: "", model: "e1000e" }] }),
    details: async (name) => detailsByName[name] ?? { ...vmDetails, config: { ...vmDetails.config, name } },
    stats: async (name, _range = "live") => ({
      samples:
        name === "home-assistant"
          ? Array.from({ length: 40 }, (_, i) => ({
              at: now - (40 - i) * 2,
              cpuPercent: 6 + 3.5 * Math.sin(i / 4) + (i % 5) * 0.7,
              memoryUsedBytes: (1.75 + 0.12 * Math.sin(i / 8)) * GIB,
              memoryBytes: 4 * GIB,
              diskReadBytesPerSecond: 1_900_000 + 1_200_000 * Math.abs(Math.sin(i / 3)),
              diskWriteBytesPerSecond: 600_000 + 400_000 * Math.abs(Math.cos(i / 5)),
              netReceiveBytesPerSecond: 820_000 + 450_000 * Math.abs(Math.sin(i / 6)),
              netTransmitBytesPerSecond: 180_000 + 70_000 * Math.abs(Math.cos(i / 2)),
            }))
          : samples(),
    }),
    screenshotUrl: (name) => demoPreviewSvg(name),
    logs: async () => ({ logs: "2031-04-16 09:12:03.402+0000: starting up libvirt version: 12.10.0, qemu version: 11.1.4\n-name guest=win11,debug-threads=on\n2031-04-16 09:12:04.118+0000: Domain id=3 is tainted: host-cpu\n" }),
    power: async () => done,
    usbAttach: async () => done,
    usbDetach: async () => done,
    consoleTicket: async () => ({ ticket: "demo" }),
    library: async () => (options.noLibrary ? { freeBytes: 0, images: [], roms: [], transfers: [] } : isoLibrary),
    download: async () => {},
    removeImage: async () => {},
    workloads: async () => workloads,
    upload: async (_path, file) => ({ name: file.name, sizeBytes: file.size, sha256: "", addedAt: now, source: "upload", usedBy: [] }),
    storage: async () => storage,
  };
}
