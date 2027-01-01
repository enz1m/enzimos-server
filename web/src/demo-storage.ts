// Sample storage for the demo screens: a server with a new ZFS mirror and
// the disks of an Unraid server connected for import.
import type { Account } from "./lib/api/generated/Account";
import type { Disk } from "./lib/api/generated/Disk";
import type { EffectiveAccess } from "./lib/api/generated/EffectiveAccess";
import type { Share } from "./lib/api/generated/Share";
import type { ShareGroup } from "./lib/api/generated/ShareGroup";
import type { Snapshot } from "./lib/api/generated/Snapshot";
import type { StorageDisk } from "./lib/api/generated/StorageDisk";
import type { StorageOverview } from "./lib/api/generated/StorageOverview";

const TB = 1_000_000_000_000;
const now = Math.floor(Date.now() / 1000);
const RESTING = ["ZGY9V3W4"];
function disk(name: string, model: string, serial: string, size: number, transport: string, role: StorageDisk["role"], health: Disk["health"] = "good", notes: string[] = []): StorageDisk {
  return {
    disk: { name, id: `wwn-${serial}`, model, serial, sizeBytes: size, rotational: transport !== "nvme", transport, health, healthNotes: notes, temperatureCelsius: 34, asleep: RESTING.includes(serial) },
    role,
    byId: `/dev/disk/by-id/ata-${model.replace(/ /g, "_")}_${serial}`,
    identityShared: false,
    silent: serial === new URLSearchParams(location.search).get("silent"),
  };
}

const groups: ShareGroup[] = [
  { id: "00000000000000a1", name: "Family", members: ["anna", "ben"] },
  { id: "00000000000000a2", name: "Team", members: ["anna"] },
];

export function withAccess(share: Omit<Share, "effective">, users = ["anna", "ben"]): Share {
  const effective = users.map((user): EffectiveAccess => {
    const own = share.access.find((a) => a.user === user);
    if (own) return { user, level: own.level, reason: { kind: "direct" } };
    if (share.guest) return { user, level: share.guest, reason: { kind: "public" } };
    const entry = share.groups.find((e) => groups.some((g) => g.id === e.group && g.members.includes(user)));
    if (!entry) return { user, level: "none", reason: { kind: "unlisted" } };
    return { user, level: entry.level, reason: { kind: "groups", groups: groups.filter((g) => g.id === entry.group).map((g) => g.name) } };
  });
  return { ...share, effective };
}

export const storage: StorageOverview = {
  multichannel: false,
  disks: [
    disk("nvme0n1", "Samsung SSD 980 PRO 1TB", "S5GXNF0R123456", 1_000_204_886_016, "nvme", { kind: "system" }),
    disk("sda", "WDC WD120EFBX", "5QG4ABCD", 12 * TB, "sata", { kind: "pool", pool: "tank" }),
    disk("sdb", "WDC WD120EFBX", "5QG4EFGH", 12 * TB, "sata", { kind: "pool", pool: "tank" }),
    disk("sdc", "WDC WD80EFZZ", "ZA1K2L3M", 8 * TB, "sata", { kind: "unraidData", filesystem: "xfs", encrypted: false, unlocked: "" }),
    disk("sdd", "ST8000VN004", "WKD1A2B3", 8 * TB, "sata", { kind: "unraidData", filesystem: "xfs", encrypted: false, unlocked: "" }),
    disk("sde", "WDC WD40EFRX", "WCC4N5P6", 4 * TB, "sata", { kind: "unraidData", filesystem: "btrfs", encrypted: false, unlocked: "" }, "attention", ["12 bad sectors replaced"]),
    disk("sdf", "ST10000VN0008", "ZA2Q7R8S", 10 * TB, "sata", { kind: "unraidParity" }),
    disk("sdg", "SanDisk Cruzer Fit", "4C530001", 16_000_000_000, "usb", { kind: "unraidFlash", serverName: "demo1", shares: ["appdata", "backups", "media", "photos"], arrayDisks: [], parityDisks: [], cachedShares: [] }, "unknown"),
    disk("sdh", "ST4000VN008", "ZGY9T1U2", 4 * TB, "sata", { kind: "empty" }),
    disk("sdi", "ST4000VN008", "ZGY9V3W4", 4 * TB, "sata", { kind: "empty" }),
    disk("sdj", "ST4000VN008", "ZGY9X5Y6", 4 * TB, "sata", { kind: "zfsMember", pool: "scratch", guid: "9120044718023341", lastHost: "demo1" }),
    disk("nvme1n1", "WD_BLACK SN850X 1TB", "23101A800123", 1_000_204_886_016, "nvme", { kind: "pool", pool: "tank" }),
    disk("nvme2n1", "Samsung SSD 990 EVO 1TB", "S7M3NS0X400211", 1_000_204_886_016, "nvme", { kind: "empty" }),
  ],
  pools: [
    {
      name: "tank",
      kind: "zfs",
      layout: "mirror",
      health: "online",
      parity: null,
      checks: [{ kind: "scrub", schedule: "monthly", running: false, lastStarted: now - 9 * 86400, lastFinished: now - 9 * 86400 + 5400, lastResult: "ok", detail: "", nextDue: now + 21 * 86400 }],
      replaceable: [],
      adopted: false,
      filesOpened: false,
      replaceInterrupted: false,
      sizeBytes: 11_900_000_000_000,
      usedBytes: 2_310_000_000_000,
      path: "/srv/pools/tank",
      disks: ["wwn-5QG4ABCD", "wwn-5QG4EFGH", "wwn-23101A800123"],
      vdevs: [
        { role: "data", kind: "mirror", name: "mirror-0", disks: ["/dev/disk/by-id/ata-WDC_WD120EFBX_5QG4ABCD", "/dev/disk/by-id/ata-WDC_WD120EFBX_5QG4EFGH"] },
        { role: "cache", kind: "disk", name: "/dev/disk/by-id/ata-WD_BLACK_SN850X_1TB_23101A800123", disks: ["/dev/disk/by-id/ata-WD_BLACK_SN850X_1TB_23101A800123"] },
      ],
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
      name: "demo1",
      importName: "demo1",
      disks: ["wwn-ZA1K2L3M", "wwn-WKD1A2B3", "wwn-WCC4N5P6"],
      untouchedDisks: ["wwn-ZA2Q7R8S"],
      importable: true,
      notes: [{ id: "parity-untouched", value: "" }, { id: "flash-shares", value: "appdata, backups, media, photos" }],
      imported: false,
      shares: [],
      missing: [],
      encrypted: false,
      unlocked: "",
      lockedDatasets: [],
      adoptable: false,
      adoptRefused: "",
      otherSystem: null,
        recoveryKey: false,
    },
  ],
  groups,
  shares: [
    withAccess({ name: "media", path: "/srv/pools/tank/media", source: "tank/media", readOnly: false, access: [{ user: "anna", level: "write" }, { user: "ben", level: "read" }], groups: [], nfs: { clients: ["192.168.1.0/24"], readOnly: false }, recycleDays: 0, previousVersions: true, timeMachine: null, guest: "read" }),
    withAccess({ name: "photos", path: "/srv/pools/tank/photos", source: "tank/photos", readOnly: false, access: [{ user: "anna", level: "write" }], groups: [{ group: "00000000000000a1", level: "write" }], nfs: null, recycleDays: 0, previousVersions: true, timeMachine: { maxBytes: 1000000000000 }, guest: null }),
  ],
};

export const accounts: Account[] = [
  { uid128: "00000000000000000000000000000001", name: "anna", role: "admin", totpEnabled: true, sharePassword: true },
  { uid128: "00000000000000000000000000000002", name: "ben", role: "member", totpEnabled: false, sharePassword: false },
];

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
  name: "demo1",
  path: "/srv/pools/demo1",
  adopts: true,
  disks: importPlan.disks,
  untouchedDisks: importPlan.untouchedDisks,
  stepIds: ["array-mount", "array-merge", "array-shares", "parity-untouched"],
};

export function lockedEncrypted(): StorageOverview {
  return {
    ...storage,
    pools: [
      {
        name: "vault",
        kind: "zfs",
        layout: "mirror",
        health: "unavailable",
        sizeBytes: 8 * TB,
        usedBytes: 0,
        path: "/srv/pools/vault",
        disks: ["wwn-ZGY9T1U2", "wwn-ZGY9V3W4"],
        datasets: [],
        parity: null,
        checks: [],
        replaceable: [],
        adopted: false,
        filesOpened: false,
        replaceInterrupted: false,
        vdevs: [],
        encrypted: true,
        tpmAutoUnlock: true,
        locked: true,
        lockReason: "tpm-refused",
      },
      {
        ...storage.pools[0],
        encrypted: true,
        tpmAutoUnlock: true,
        locked: false,
      },
    ],
  };
}

export function adopted(mode: "none" | "snapraid"): StorageOverview {
  const members = ["wwn-ZA1K2L3M", "wwn-WKD1A2B3", "wwn-WCC4N5P6", "wwn-ZA2Q7R8S"];
  return {
    ...storage,
    disks: storage.disks.map((d) => (members.includes(d.disk.id) ? { ...d, role: { kind: "pool", pool: "demo1" } } : d)),
    imports: [],
    pools: [
      ...storage.pools,
      {
        name: "demo1",
        kind: "array",
        layout: mode === "none" ? "independent" : "snapraid",
        health: "online",
        parity: { mode, disk: "wwn-ZA2Q7R8S", lastSync: mode === "none" ? null : now - 5 * 3600, encrypted: false },
        checks:
          mode === "none"
            ? []
            : [
                { kind: "sync", schedule: "daily", running: false, lastStarted: now - 5 * 3600, lastFinished: now - 5 * 3600 + 1200, lastResult: "ok", detail: "", nextDue: now + 19 * 3600 },
                { kind: "scrub", schedule: "weekly", running: false, lastStarted: now - 2 * 86400, lastFinished: now - 2 * 86400 + 3600, lastResult: "ok", detail: "", nextDue: now + 5 * 86400 },
              ],
        replaceable: [],
        adopted: true,
        filesOpened: false,
        replaceInterrupted: false,
        vdevs: [],
        sizeBytes: 19_900_000_000_000,
        usedBytes: 13_400_000_000_000,
        path: "/srv/pools/demo1",
        disks: members.slice(0, mode === "none" ? 3 : 4),
        datasets: ["appdata", "backups", "media", "photos"].map((f) => ({
          name: `demo1/${f}`,
          path: `/srv/pools/demo1/${f}`,
          usedBytes: 0,
          snapshotPolicy: { hourly: 0, daily: 0, weekly: 0, monthly: 0 },
        })),
      },
    ],
  };
}

export const parityPlan = {
  pool: "demo1",
  mode: "snapraid",
  erases: "parity",
  disks: [{ model: "ST10000VN0008", serial: "ZA2Q7R8S", sizeBytes: 10 * TB }],
  stepIds: ["parity-erase", "parity-format", "parity-config", "parity-sync"],
};

/** An Unraid array whose configuration names a disk that isn't connected, with encrypted, locked disks. */
export function incompleteImport(): StorageOverview {
  const locked = { kind: "unraidData" as const, filesystem: "", encrypted: true, unlocked: "" };
  return {
    ...storage,
    disks: storage.disks.map((d) => (d.role.kind === "unraidData" ? { ...d, role: locked } : d)),
    imports: [
      {
        ...storage.imports[0],
        notes: storage.imports[0].notes,
        missing: [{ name: "WDC_WD80EFAX-68KNBN0_VAJ5T6Y7", reason: "missing", detail: "", parity: false }],
        encrypted: true,
        unlocked: "",
        lockedDatasets: [],
        adoptable: false,
        adoptRefused: "",
        otherSystem: null,
        recoveryKey: false,
      },
    ],
  };
}

export function rebuilding(): StorageOverview {
  const sda = disk("sda", "Seagate IronWolf 8TB", "WKD49A21", 8 * TB, "sata", { kind: "pool", pool: "home" });
  sda.disk.temperatureCelsius = 36;
  sda.disk.powerOnHours = 12400;
  (sda.disk as { slot?: number | null }).slot = 1;
  const sdb = disk("sdb", "Seagate IronWolf 8TB", "WKD49A22", 8 * TB, "sata", { kind: "pool", pool: "home" });
  sdb.disk.temperatureCelsius = 37;
  sdb.disk.powerOnHours = 12400;
  (sdb.disk as { slot?: number | null }).slot = 2;
  const sdc = disk("sdc", "Seagate IronWolf 8TB", "WKD49A2P", 8 * TB, "sata", { kind: "pool", pool: "home" });
  sdc.disk.temperatureCelsius = 44;
  sdc.disk.powerOnHours = 12;
  (sdc.disk as { slot?: number | null }).slot = 3;
  const sdd = disk("sdd", "Seagate IronWolf 8TB", "WKD49A24", 8 * TB, "sata", { kind: "pool", pool: "home" });
  sdd.disk.temperatureCelsius = 38;
  sdd.disk.powerOnHours = 12400;
  (sdd.disk as { slot?: number | null }).slot = 4;
  const sde = disk("sde", "Seagate IronWolf 8TB", "WKD49A25", 8 * TB, "sata", { kind: "pool", pool: "home" });
  sde.disk.temperatureCelsius = 29;
  sde.disk.asleep = true;
  sde.disk.powerOnHours = 12400;
  (sde.disk as { slot?: number | null }).slot = 5;
  const nvme0 = disk("nvme0n1", "Samsung SSD 990 PRO 2TB", "S64GNX01", 2 * TB, "nvme", { kind: "pool", pool: "home" });
  nvme0.disk.temperatureCelsius = 42;
  nvme0.disk.powerOnHours = 4320;
  const sdf = disk("sdf", "WD Red Plus 4TB", "WCC7K101", 4 * TB, "sata", { kind: "pool", pool: "archive" });
  sdf.disk.temperatureCelsius = 33;
  sdf.disk.powerOnHours = 18600;
  (sdf.disk as { slot?: number | null }).slot = 6;
  const sdg = disk("sdg", "WD Red Plus 4TB", "WCC7K102", 4 * TB, "sata", { kind: "pool", pool: "archive" });
  sdg.disk.temperatureCelsius = 34;
  sdg.disk.powerOnHours = 18600;
  (sdg.disk as { slot?: number | null }).slot = 7;
  const sdh = disk("sdh", "Samsung 870 EVO 2TB", "S6PNNM0T88", 2 * TB, "sata", { kind: "empty" });
  sdh.disk.rotational = false;
  sdh.disk.temperatureCelsius = 31;
  sdh.disk.powerOnHours = 24;
  (sdh.disk as { slot?: number | null }).slot = 8;
  const sys = disk("nvme1n1", "Samsung SSD 980 PRO 1TB", "S5GXNF0R123456", 1 * TB, "nvme", { kind: "system" });
  sys.disk.temperatureCelsius = 40;
  sys.disk.powerOnHours = 9100;

  return {
    ...storage,
    disks: [sys, nvme0, sda, sdb, sdc, sdd, sde, sdf, sdg, sdh],
    pools: [
      {
        name: "home",
        kind: "zfs",
        layout: "raidz1",
        health: "degraded",
        activity: "resilver in progress, 64% done, 1h 18m to go at 148 MB/s",
        encrypted: true,
        tpmAutoUnlock: true,
        locked: false,
        parity: null,
        checks: [
          {
            kind: "scrub",
            schedule: "monthly",
            running: false,
            lastStarted: now - 4 * 86400,
            lastFinished: now - 4 * 86400 + 7200,
            lastResult: "ok",
            detail: "",
            nextDue: now + 26 * 86400,
          },
        ],
        replaceable: [],
        adopted: false,
        filesOpened: false,
        replaceInterrupted: false,
        sizeBytes: 32 * TB,
        usedBytes: 21_400_000_000_000,
        path: "/srv/pools/home",
        disks: [nvme0.disk.id, sda.disk.id, sdb.disk.id, sdc.disk.id, sdd.disk.id, sde.disk.id],
        vdevs: [
          { role: "data", kind: "raidz1", name: "raidz1-0", disks: [sda.byId, sdb.byId, sdc.byId, sdd.byId, sde.byId] },
          { role: "cache", kind: "disk", name: nvme0.byId, disks: [nvme0.byId] },
        ],
        datasets: [
          { name: "home/media", path: "/srv/pools/home/media", usedBytes: 12_800_000_000_000, snapshotPolicy: { hourly: 0, daily: 7, weekly: 4, monthly: 6 } },
          { name: "home/photos", path: "/srv/pools/home/photos", usedBytes: 4_900_000_000_000, snapshotPolicy: { hourly: 24, daily: 30, weekly: 8, monthly: 12 } },
          { name: "home/app-data", path: "/srv/pools/home/app-data", usedBytes: 610_000_000_000, snapshotPolicy: { hourly: 12, daily: 14, weekly: 4, monthly: 6 } },
          { name: "home/backups", path: "/srv/pools/home/backups", usedBytes: 3_090_000_000_000, snapshotPolicy: { hourly: 0, daily: 7, weekly: 4, monthly: 6 } },
        ],
      },
      {
        name: "archive",
        kind: "zfs",
        layout: "mirror",
        health: "online",
        encrypted: true,
        tpmAutoUnlock: false,
        locked: false,
        parity: null,
        checks: [
          {
            kind: "scrub",
            schedule: "monthly",
            running: false,
            lastStarted: now - 11 * 86400,
            lastFinished: now - 11 * 86400 + 3600,
            lastResult: "ok",
            detail: "",
            nextDue: now + 19 * 86400,
          },
        ],
        replaceable: [],
        adopted: false,
        filesOpened: false,
        replaceInterrupted: false,
        sizeBytes: 4 * TB,
        usedBytes: 1_800_000_000_000,
        path: "/srv/pools/archive",
        disks: [sdf.disk.id, sdg.disk.id],
        vdevs: [{ role: "data", kind: "mirror", name: "mirror-0", disks: [sdf.byId, sdg.byId] }],
        datasets: [
          { name: "archive/documents", path: "/srv/pools/archive/documents", usedBytes: 1_100_000_000_000, snapshotPolicy: { hourly: 0, daily: 7, weekly: 4, monthly: 12 } },
          { name: "archive/cold", path: "/srv/pools/archive/cold", usedBytes: 700_000_000_000, snapshotPolicy: { hourly: 0, daily: 0, weekly: 4, monthly: 12 } },
        ],
      },
    ],
  };
}

/** Pools with trouble: tank lost a disk, demo1 is locked after a restart and its last parity update failed. */
export function troubled(): StorageOverview {
  const base = adopted("snapraid");
  return {
    ...base,
    disks: base.disks.filter((d) => d.disk.id !== "wwn-5QG4EFGH"),
    pools: base.pools.map((p) =>
      p.name === "tank"
        ? { ...p, health: "degraded", replaceable: ["wwn-5QG4EFGH"] }
        : {
            ...p,
            health: "locked",
            sizeBytes: 0,
            usedBytes: 0,
            datasets: [],
            parity: p.parity ? { ...p.parity, encrypted: true } : null,
            checks: p.checks.map((c) =>
              c.kind === "sync" ? { ...c, lastResult: "failed", detail: "Disk WKD1A2B3 is not mounted." } : c,
            ),
          },
    ),
  };
}

export function checking(): StorageOverview {
  return {
    ...storage,
    pools: storage.pools.map((p) => ({ ...p, checks: p.checks.map((c) => ({ ...c, running: true, detail: "42.6% done, 02:14:00 to go" })) })),
  };
}

export const replacePlan = {
  pool: "tank",
  kind: "zfs",
  old: { id: "wwn-5QG4EFGH", model: "", serial: "5QG4EFGH", sizeBytes: 12 * TB, present: false, byId: "" },
  disks: [{ id: "wwn-ZGY9T1U2", byId: "/dev/disk/by-id/ata-ST4000VN008_ZGY9T1U2", model: "WDC WD120EFBX", serial: "ZGY9T1U2", sizeBytes: 12 * TB }],
  erases: "replace",
  stepIds: ["replace-zfs", "replace-resilver"],
};

export const arrayReplacePlan = {
  ...replacePlan,
  pool: "demo1",
  kind: "array",
  old: { id: "wwn-WKD1A2B3", model: "ST8000VN004", serial: "WKD1A2B3", sizeBytes: 8 * TB, present: true, byId: "" },
  fromParity: true,
  lastParityUpdate: { at: now - 5 * 3600, failed: true },
  encrypted: true,
  stepIds: ["replace-format", "replace-rebuild", "replace-check", "replace-sync"],
};

export function realImports(): StorageOverview {
  return {
    ...storage,
    disks: [
      ...storage.disks.filter((d) => !["unraidParity"].includes(d.role.kind)),
      disk("sdj", "Samsung SSD 870 EVO 500GB", "S6PNNM0T1234", 500_107_862_016, "sata", { kind: "proxmoxLvmThin", volumeGroup: "pve" }),
      disk("sdk", "WDC WD40EFRX", "WCC7K1AB2345", 4 * TB, "sata", { kind: "zfsMember", pool: "tank", guid: "470017889987800042", lastHost: "pve" }),
      disk("sdl", "WDC WD40EFRX", "WCC7K1AB6789", 4 * TB, "sata", { kind: "zfsMember", pool: "tank", guid: "470017889987800042", lastHost: "pve" }),
      disk("sdn", "ST4000VN006", "ZW60ABCD", 4 * TB, "sata", { kind: "zfsMember", pool: "tank", guid: "9120475533180042117", lastHost: "truenas" }),
      disk("sdm", "Kingston DC600M 240GB", "50026B7686ABCDEF", 240_057_409_536, "sata", { kind: "zfsMember", pool: "boot-pool", guid: "18196618279186048768", lastHost: "truenas" }),
      disk("sdo", "ST4000VN006", "ZW61EFGH", 4 * TB, "sata", { kind: "unknown", reason: "Holds encrypted files this server can't read. They may belong to another system or a virtual machine" }),
      disk("sdp", "ST4000VN006", "ZW61JKLM", 4 * TB, "sata", { kind: "unknown", reason: "Holds encrypted files this server can't read. They may belong to another system or a virtual machine" }),
    ],
    imports: [
      {
        id: "encrypted-disks",
        kind: "encryptedDisks",
        name: "",
        importName: "",
        disks: ["wwn-ZW61EFGH", "wwn-ZW61JKLM"],
        untouchedDisks: [],
        importable: false,
        notes: [],
        imported: false,
        shares: [],
        missing: [],
        encrypted: false,
        unlocked: "",
        lockedDatasets: [],
        adoptable: false,
        adoptRefused: "",
        otherSystem: null,
        recoveryKey: true,
      },
      {
        id: "zfs-470017889987800042",
        kind: "zfsPool",
        name: "tank",
        importName: "tank-2",
        disks: ["wwn-WCC7K1AB2345", "wwn-WCC7K1AB6789"],
        untouchedDisks: [],
        importable: true,
        notes: [{ id: "last-used-by", value: "pve" }, { id: "imported-as", value: "tank-2" }],
        imported: true,
        shares: ["media"],
        missing: [],
        encrypted: false,
        unlocked: "",
        lockedDatasets: [
          { name: "tank-2/secret", keyFormat: "passphrase", children: 0 },
          { name: "tank-2/vault", keyFormat: "hex", children: 2 },
        ],
        adoptable: false,
        adoptRefused: "encrypted",
        otherSystem: null,
        recoveryKey: false,
      },
      {
        id: "zfs-9120475533180042117",
        kind: "zfsPool",
        name: "tank",
        importName: "tank-3",
        disks: ["wwn-ZW60ABCD"],
        untouchedDisks: [],
        importable: true,
        notes: [{ id: "last-used-by", value: "truenas" }, { id: "name-taken", value: "tank" }],
        imported: false,
        shares: [],
        missing: [],
        encrypted: false,
        unlocked: "",
        lockedDatasets: [],
        adoptable: true,
        adoptRefused: "",
        otherSystem: "truenas",
        recoveryKey: false,
      },
      {
        id: "lvm-pve",
        kind: "lvmVolumeGroup",
        name: "pve",
        importName: "",
        disks: ["wwn-S6PNNM0T1234"],
        untouchedDisks: [],
        importable: true,
        notes: [{ id: "lvm-volumes", value: "" }],
        imported: true,
        shares: ["root", "vm-100-disk-0", "vm-101-disk-0-part2"],
        missing: [],
        encrypted: false,
        unlocked: "",
        lockedDatasets: [],
        adoptable: false,
        adoptRefused: "",
        otherSystem: null,
        recoveryKey: false,
      },
      {
        id: "zfs-18196618279186048768",
        kind: "zfsPool",
        name: "boot-pool",
        importName: "boot-pool",
        disks: ["wwn-50026B7686ABCDEF"],
        untouchedDisks: [],
        importable: true,
        notes: [{ id: "last-used-by", value: "truenas" }, { id: "system-pool", value: "" }],
        imported: false,
        shares: [],
        missing: [],
        encrypted: false,
        unlocked: "",
        lockedDatasets: [],
        adoptable: false,
        adoptRefused: "",
        otherSystem: null,
        recoveryKey: false,
      },
      {
        ...storage.imports[0],
        untouchedDisks: [],
        missing: [{ name: "ST10000VN0008-2PJ103_ZA2Q7R8S", reason: "missing", detail: "", parity: true }],
      },
    ],
  };
}

export const cachePlan = {
  pool: "tank",
  role: "cache",
  disks: [{ id: "wwn-S7M3NS0X400211", byId: "/dev/disk/by-id/nvme-Samsung_SSD_990_EVO_1TB_S7M3NS0X400211", model: "Samsung SSD 990 EVO 1TB", serial: "S7M3NS0X400211", sizeBytes: 1_000_204_886_016 }],
  addedBytes: 0,
  erases: "Everything on these disks is replaced.",
  noRedundancy: false,
  specialRisk: false,
  cacheSafe: true,
  commands: [["zpool", "add", "-o", "ashift=12", "tank", "cache", "/dev/disk/by-id/nvme-Samsung_SSD_990_EVO_1TB_S7M3NS0X400211"]],
  stepIds: ["checking-disks", "pool-add"],
};

export const erasePlan = {
  disk: "wwn-ZGY9X5Y6",
  disks: [{ id: "wwn-ZGY9X5Y6", byId: "/dev/disk/by-id/ata-ST4000VN008_ZGY9X5Y6", model: "ST4000VN008", serial: "ZGY9X5Y6", sizeBytes: 4 * TB }],
  erases: "disk",
  stepIds: ["disk-erase"],
};

export const destroyPlan = {
  name: "tank",
  confirm: "tank",
  kind: "zfs",
  destroys: true,
  dependents: {
    shares: ["media", "photos"],
    apps: [{ id: "jellyfin", name: "Jellyfin" }, { id: "immich", name: "Immich" }, { id: "vaultwarden", name: "Vaultwarden" }],
    stops: [{ id: "navidrome", name: "Navidrome" }],
    vms: ["desktop"],
    libraryVms: ["router"],
    libraryUnknown: false,
    backups: "tank/backups",
    datasets: ["tank/media", "tank/photos", "tank/backups"],
    snapshots: 142,
  },
  disks: [
    { id: "wwn-5QG4ABCD", byId: "", model: "WDC WD120EFBX", serial: "5QG4ABCD", sizeBytes: 12 * TB },
    { id: "wwn-5QG4EFGH", byId: "", model: "WDC WD120EFBX", serial: "5QG4EFGH", sizeBytes: 12 * TB },
    { id: "wwn-23101A800123", byId: "", model: "WD_BLACK SN850X 1TB", serial: "23101A800123", sizeBytes: 1_000_204_886_016 },
  ],
  stepIds: ["pool-stop-apps", "pool-remove-shares", "pool-destroy"],
};
