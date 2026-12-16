// Sample storage for the demo screens: a server with a new ZFS mirror and
// the disks of an Unraid server connected for import.
import type { Account } from "./lib/api/generated/Account";
import type { Disk } from "./lib/api/generated/Disk";
import type { Snapshot } from "./lib/api/generated/Snapshot";
import type { StorageDisk } from "./lib/api/generated/StorageDisk";
import type { StorageOverview } from "./lib/api/generated/StorageOverview";

const TB = 1_000_000_000_000;
function disk(name: string, model: string, serial: string, size: number, transport: string, role: StorageDisk["role"], health: Disk["health"] = "good", notes: string[] = []): StorageDisk {
  return {
    disk: { name, id: `wwn-${serial}`, model, serial, sizeBytes: size, rotational: transport !== "nvme", transport, health, healthNotes: notes, temperatureCelsius: 34 },
    role,
    byId: `/dev/disk/by-id/ata-${model.replace(/ /g, "_")}_${serial}`,
  };
}

export const storage: StorageOverview = {
  disks: [
    disk("nvme0n1", "Samsung SSD 980 PRO 1TB", "S5GXNF0R123456", 1_000_204_886_016, "nvme", { kind: "system" }),
    disk("sda", "WDC WD120EFBX", "5QG4ABCD", 12 * TB, "sata", { kind: "pool", pool: "tank" }),
    disk("sdb", "WDC WD120EFBX", "5QG4EFGH", 12 * TB, "sata", { kind: "pool", pool: "tank" }),
    disk("sdc", "WDC WD80EFZZ", "ZA1K2L3M", 8 * TB, "sata", { kind: "unraidData", filesystem: "xfs" }),
    disk("sdd", "ST8000VN004", "WKD1A2B3", 8 * TB, "sata", { kind: "unraidData", filesystem: "xfs" }),
    disk("sde", "WDC WD40EFRX", "WCC4N5P6", 4 * TB, "sata", { kind: "unraidData", filesystem: "btrfs" }, "attention", ["12 bad sectors replaced"]),
    disk("sdf", "ST10000VN0008", "ZA2Q7R8S", 10 * TB, "sata", { kind: "unraidParity" }),
    disk("sdg", "SanDisk Cruzer Fit", "4C530001", 16_000_000_000, "usb", { kind: "unraidFlash", serverName: "tower", shares: ["appdata", "backups", "media", "photos"] }, "unknown"),
    disk("sdh", "ST4000VN008", "ZGY9T1U2", 4 * TB, "sata", { kind: "empty" }),
    disk("sdi", "ST4000VN008", "ZGY9V3W4", 4 * TB, "sata", { kind: "empty" }),
  ],
  pools: [
    {
      name: "tank",
      kind: "zfs",
      layout: "mirror",
      health: "online",
      parity: null,
      sizeBytes: 11_900_000_000_000,
      usedBytes: 2_310_000_000_000,
      path: "/srv/pools/tank",
      disks: ["wwn-5QG4ABCD", "wwn-5QG4EFGH"],
      datasets: [
        { name: "tank/media", path: "/srv/pools/tank/media", usedBytes: 1_920_000_000_000, snapshotPolicy: { hourly: 0, daily: 7, weekly: 4, monthly: 6 } },
        { name: "tank/photos", path: "/srv/pools/tank/photos", usedBytes: 384_000_000_000, snapshotPolicy: { hourly: 24, daily: 30, weekly: 8, monthly: 12 } },
        { name: "tank/backups", path: "/srv/pools/tank/backups", usedBytes: 6_000_000_000, snapshotPolicy: { hourly: 0, daily: 0, weekly: 0, monthly: 0 } },
      ],
    },
  ],
  imports: [
    {
      id: "unraid",
      kind: "unraidArray",
      name: "tower",
      disks: ["wwn-ZA1K2L3M", "wwn-WKD1A2B3", "wwn-WCC4N5P6"],
      untouchedDisks: ["wwn-ZA2Q7R8S"],
      importable: true,
      notes: [{ id: "parity-untouched", value: "" }, { id: "flash-shares", value: "appdata, backups, media, photos" }],
      imported: false,
      shares: [],
    },
  ],
  shares: [
    { name: "media", path: "/srv/pools/tank/media", source: "tank/media", readOnly: false, access: [{ user: "anna", level: "write" }, { user: "ben", level: "read" }] },
    { name: "photos", path: "/srv/pools/tank/photos", source: "tank/photos", readOnly: false, access: [{ user: "anna", level: "write" }, { user: "ben", level: "write" }] },
  ],
};

export const accounts: Account[] = [
  { name: "anna", role: "admin", totpEnabled: true, sharePassword: true },
  { name: "ben", role: "member", totpEnabled: false, sharePassword: false },
];

const now = Math.floor(Date.now() / 1000);
const stamp = (t: number) => new Date(t * 1000).toISOString().replace(/[-:]/g, "").replace(/\.\d+/, "");
export const snapshots: Snapshot[] = [
  ...[0, 1, 2, 3].map((h) => ({ dataset: "tank/media", name: `auto-hourly-${stamp(now - h * 3600 - 900)}`, createdAt: now - h * 3600 - 900, automatic: true })),
  { dataset: "tank/media", name: "before-cleanup", createdAt: now - 26 * 3600, automatic: false },
  ...[1, 2, 3].map((d) => ({ dataset: "tank/media", name: `auto-daily-${stamp(now - d * 86400)}`, createdAt: now - d * 86400, automatic: true })),
];

export const poolPlan = {
  kind: "zfs",
  name: "fast",
  layout: "mirror",
  path: "/srv/pools/fast",
  capacityBytes: 4 * TB,
  erases: "yes",
  disks: [
    { id: "a", byId: "/dev/disk/by-id/ata-ST4000VN008_ZGY9T1U2", model: "ST4000VN008", serial: "ZGY9T1U2", sizeBytes: 4 * TB },
    { id: "b", byId: "/dev/disk/by-id/ata-ST4000VN008_ZGY9V3W4", model: "ST4000VN008", serial: "ZGY9V3W4", sizeBytes: 4 * TB },
  ],
  commands: [["zpool", "create", "-o", "ashift=12", "-O", "compression=lz4", "-m", "/srv/pools/fast", "fast", "mirror", "/dev/disk/by-id/ata-ST4000VN008_ZGY9T1U2", "/dev/disk/by-id/ata-ST4000VN008_ZGY9V3W4"]],
};

export const importPlan = {
  candidate: "unraid",
  writes: "nothing",
  disks: [
    { model: "WDC WD80EFZZ", serial: "ZA1K2L3M", sizeBytes: 8 * TB, filesystem: "xfs" },
    { model: "ST8000VN004", serial: "WKD1A2B3", sizeBytes: 8 * TB, filesystem: "xfs" },
    { model: "WDC WD40EFRX", serial: "WCC4N5P6", sizeBytes: 4 * TB, filesystem: "btrfs" },
  ],
  untouchedDisks: [{ model: "ST10000VN0008", serial: "ZA2Q7R8S", sizeBytes: 10 * TB }],
  stepIds: ["unraid-mount", "unraid-merge", "share-folders", "parity-untouched"],
  commands: [["mount", "-t", "xfs", "-o", "ro,norecovery,nouuid"], ["mount", "-t", "btrfs", "-o", "ro,rescue=nologreplay"]],
};

export const adoptPlan = {
  candidate: "unraid",
  name: "tower",
  path: "/srv/pools/tower",
  adopts: true,
  disks: importPlan.disks,
  untouchedDisks: importPlan.untouchedDisks,
  stepIds: ["array-mount", "array-merge", "array-shares", "parity-untouched"],
};

/** The same server after adopting the Unraid array, with or without parity. */
export function adopted(mode: "none" | "snapraid"): StorageOverview {
  const members = ["wwn-ZA1K2L3M", "wwn-WKD1A2B3", "wwn-WCC4N5P6", "wwn-ZA2Q7R8S"];
  return {
    ...storage,
    disks: storage.disks.map((d) => (members.includes(d.disk.id) ? { ...d, role: { kind: "pool", pool: "tower" } } : d)),
    imports: [],
    pools: [
      ...storage.pools,
      {
        name: "tower",
        kind: "array",
        layout: mode === "none" ? "independent" : "snapraid",
        health: "online",
        parity: { mode, disk: "wwn-ZA2Q7R8S", lastSync: mode === "none" ? null : now - 5 * 3600 },
        sizeBytes: 19_900_000_000_000,
        usedBytes: 13_400_000_000_000,
        path: "/srv/pools/tower",
        disks: members.slice(0, mode === "none" ? 3 : 4),
        datasets: ["appdata", "backups", "media", "photos"].map((f) => ({
          name: `tower/${f}`,
          path: `/srv/pools/tower/${f}`,
          usedBytes: 0,
          snapshotPolicy: { hourly: 0, daily: 0, weekly: 0, monthly: 0 },
        })),
      },
    ],
  };
}

export const parityPlan = {
  pool: "tower",
  mode: "snapraid",
  erases: "parity",
  disks: [{ model: "ST10000VN0008", serial: "ZA2Q7R8S", sizeBytes: 10 * TB }],
  stepIds: ["parity-erase", "parity-format", "parity-config", "parity-sync"],
};
