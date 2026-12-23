import { canCreateVm } from "../src/lib/vms/vmHelpers.ts";
import test from "node:test";
import assert from "node:assert/strict";
import { computeHostHeadroom, isWindowsImage, validateVmName } from "../src/lib/vms/vmHelpers.ts";

const GIB = 1024 ** 3;

const VMS = [
  {
    name: "home-assistant",
    description: "Home Assistant OS",
    os: "linux",
    state: "running",
    pool: "tank",
    vcpus: 2,
    memoryBytes: 4 * GIB,
    diskBytes: 9 * GIB,
    autostart: { enabled: true, order: 10, delaySeconds: 60 },
    template: false,
    addresses: ["192.168.1.40"],
    passthrough: ["Sonoff Zigbee 3.0"],
    cpuPercent: 6.4,
    memoryUsedBytes: 1.8 * GIB,
    isoAttached: false,
    installing: false,
  },
  {
    name: "win11",
    description: "Gaming and Office",
    os: "windows11",
    state: "running",
    pool: "tank",
    vcpus: 8,
    memoryBytes: 16 * GIB,
    diskBytes: 182 * GIB,
    autostart: { enabled: true, order: 20, delaySeconds: 30 },
    template: false,
    addresses: ["fe80::1", "192.168.1.52"],
    passthrough: ["GeForce RTX 3060"],
    cpuPercent: 24.2,
    memoryUsedBytes: 8.6 * GIB,
    isoAttached: true,
    installing: false,
  },
  {
    name: "debian-lab",
    description: "Debian 13 installer",
    os: "linux",
    state: "running",
    pool: "fast",
    vcpus: 4,
    memoryBytes: 8 * GIB,
    diskBytes: 21 * GIB,
    autostart: { enabled: false, order: 10, delaySeconds: 0 },
    template: false,
    addresses: [],
    passthrough: [],
    cpuPercent: 48.5,
    memoryUsedBytes: 1.2 * GIB,
    isoAttached: true,
    installing: true,
  },
  {
    name: "debian-dev",
    description: "",
    os: "linux",
    state: "stopped",
    pool: "fast",
    vcpus: 4,
    memoryBytes: 8 * GIB,
    diskBytes: 21 * GIB,
    autostart: { enabled: false, order: 10, delaySeconds: 0 },
    template: false,
    addresses: [],
    passthrough: [],
    isoAttached: false,
    installing: false,
  },
  {
    name: "ubuntu-base",
    description: "Ubuntu template",
    os: "linux",
    state: "stopped",
    pool: "tank",
    vcpus: 2,
    memoryBytes: 4 * GIB,
    diskBytes: 6 * GIB,
    autostart: { enabled: false, order: 10, delaySeconds: 0 },
    template: true,
    addresses: [],
    passthrough: [],
  },
];

const HOST = {
  kvm: true,
  cpuVendor: "intel",
  cpuModel: "Intel Core i7-12700",
  iommu: true,
  cpus: Array.from({ length: 20 }, (_, id) => ({ id, core: id % 10, socket: 0, online: true })),
  memoryTotalBytes: 64 * GIB,
  memoryAvailableBytes: 29 * GIB,
  hugepageBytes: 2 * 1024 * 1024,
  hugepagesFree: 0,
  interfaces: [],
  pci: [],
  iommuGroups: [],
  usb: [],
  disks: [],
  pools: ["tank", "fast"],
  shares: [],
  boot: {
    configured: { vfio: [], isolatedCpus: [], acsOverride: false, iommu: true },
    active: { vfio: [], isolatedCpus: [], acsOverride: false, iommu: true },
    restartNeeded: false,
    acsOverrideSupported: false,
  },
};

test("computeHostHeadroom counts only active non-template VMs", () => {
  const hr = computeHostHeadroom(VMS, HOST);
  assert.equal(hr.activeVcpus, 14);
  assert.equal(hr.totalThreads, 20);
  assert.equal(hr.vcpuPercent, 70);
  assert.equal(hr.allocatedRamBytes, 28 * GIB);
  assert.equal(hr.totalRamBytes, 64 * GIB);
  assert.equal(hr.freeRamBytes, 29 * GIB);
  assert.equal(hr.ramPercent, 44);
});

test("validateVmName enforces naming rules and uniqueness", () => {
  assert.equal(validateVmName("", ["win11"]), "empty");
  assert.equal(validateVmName("Bad_Name", ["win11"]), "invalid");
  assert.equal(validateVmName("win11", ["win11"]), "taken");
  assert.equal(validateVmName("media-box", ["win11"]), null);
});

test("isWindowsImage knows Microsoft's names from other installers", () => {
  for (const name of ["Win11_25H2_English_x64.iso", "en-us_windows_11_business.iso", "Windows Server 2025.vhdx", "26100.1.x_SERVER_EVAL_x64FRE_en-us.iso"]) assert.ok(isWindowsImage(name), name);
  for (const name of ["", "ubuntu-24.04-live-server-amd64.iso", "debian-13-netinst.iso", "darwin-10.iso", "virtio-win.iso"]) assert.ok(!isWindowsImage(name), name);
});

test("canCreateVm requires both KVM and at least one usable pool", () => {
  assert.equal(canCreateVm(true, 0), false);
  assert.equal(canCreateVm(false, 1), false);
  assert.equal(canCreateVm(true, 1), true);
});
