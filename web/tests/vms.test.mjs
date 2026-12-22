import { canCreateVm } from "../src/lib/vms/vmHelpers.ts";
import test from "node:test";
import assert from "node:assert/strict";
import {
  classifyPassthrough,
  computeHostHeadroom,
  filterVms,
  formatUptime,
  osVisual,
  primaryAddress,
  validateVmName,
  vmIconBadges,
} from "../src/lib/vms/vmHelpers.ts";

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

test("filterVms excludes templates and filters by state, installing, and query", () => {
  assert.deepEqual(
    filterVms(VMS, "", "all").map((v) => v.name),
    ["home-assistant", "win11", "debian-lab", "debian-dev"],
  );
  assert.deepEqual(
    filterVms(VMS, "", "running").map((v) => v.name),
    ["home-assistant", "win11", "debian-lab"],
  );
  assert.deepEqual(
    filterVms(VMS, "", "installing").map((v) => v.name),
    ["debian-lab"],
  );
  assert.deepEqual(
    filterVms(VMS, "", "stopped").map((v) => v.name),
    ["debian-dev"],
  );
  assert.deepEqual(
    filterVms(VMS, "zigbee", "all").map((v) => v.name),
    ["home-assistant"],
  );
  assert.deepEqual(
    filterVms(VMS, "192.168.1.52", "all").map((v) => v.name),
    ["win11"],
  );
});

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

test("classifyPassthrough distinguishes GPU, USB, and generic PCI", () => {
  assert.equal(classifyPassthrough("GeForce RTX 3060").kind, "gpu");
  assert.equal(classifyPassthrough("Sonoff Zigbee 3.0").kind, "usb");
  assert.equal(classifyPassthrough("Intel I225-V Ethernet").kind, "pci");
});

test("vmIconBadges builds localized badge descriptors without running state badges", () => {
  const badges = vmIconBadges(
    ["GeForce RTX 3060", "Logitech USB Receiver"],
    { enabled: true, order: 20, delaySeconds: 30 },
    { firmware: "uefiSecureBoot", tpm: true, installing: true, isoAttached: true },
  );
  assert.equal(badges.length, 5);
  assert.equal(badges[0].kind, "installing");
  assert.equal(badges[0].labelKey, "vm-badge-installing");
  assert.equal(badges[1].kind, "gpu");
  assert.equal(badges[1].labelKey, "vm-badge-gpu");
  assert.deepEqual(badges[1].labelVars, { device: "GeForce RTX 3060" });
  assert.equal(badges[2].kind, "usb");
  assert.equal(badges[3].kind, "autostart");
  assert.equal(badges[3].labelKey, "vm-badge-autostart-delay");
  assert.equal(badges[4].kind, "secure");
  assert.equal(badges[4].labelKey, "vm-badge-secure-tpm");
});

test("primaryAddress prefers IPv4 over link-local IPv6", () => {
  assert.equal(primaryAddress(["fe80::1", "192.168.1.52"]), "192.168.1.52");
  assert.equal(primaryAddress(["fe80::1"]), "fe80::1");
  assert.equal(primaryAddress([]), null);
});

test("osVisual maps OS and common distro names", () => {
  assert.equal(osVisual("windows11", "win11").glyph, "windows");
  assert.equal(osVisual("linux", "home-assistant", "Home Assistant OS").glyph, "home-assistant");
  assert.equal(osVisual("linux", "debian-dev").glyph, "debian");
  assert.equal(osVisual("linux", "ubuntu-server").glyph, "ubuntu");
  assert.equal(osVisual("generic", "bsd").glyph, "generic");
});

test("validateVmName enforces naming rules and uniqueness", () => {
  assert.equal(validateVmName("", ["win11"]), "empty");
  assert.equal(validateVmName("Bad_Name", ["win11"]), "invalid");
  assert.equal(validateVmName("win11", ["win11"]), "taken");
  assert.equal(validateVmName("media-box", ["win11"]), null);
});

test("formatUptime formats days, hours, and minutes compactly", () => {
  assert.equal(formatUptime(18 * 86400 + 4 * 3600), "18d 4h");
  assert.equal(formatUptime(2 * 86400), "2d");
  assert.equal(formatUptime(3 * 3600 + 25 * 60), "3h 25m");
  assert.equal(formatUptime(42), "1m");
});

import { parseWholeNumber } from "../src/lib/vms/vmHelpers.ts";

test("parseWholeNumber accepts both string and numeric input values", () => {
  assert.equal(parseWholeNumber("2"), 2);
  assert.equal(parseWholeNumber(" 4 "), 4);
  assert.equal(parseWholeNumber(1), 1);
  assert.equal(parseWholeNumber(8), 8);
  assert.ok(Number.isNaN(parseWholeNumber("")));
  assert.ok(Number.isNaN(parseWholeNumber(null)));
  assert.ok(Number.isNaN(parseWholeNumber(undefined)));
  assert.ok(Number.isNaN(parseWholeNumber(-1)));
  assert.ok(Number.isNaN(parseWholeNumber(1.5)));
  assert.ok(Number.isNaN(parseWholeNumber("abc")));
});

test("canCreateVm requires both KVM and at least one usable pool", () => {
  assert.equal(canCreateVm(true, 0), false);
  assert.equal(canCreateVm(false, 1), false);
  assert.equal(canCreateVm(true, 1), true);
});
