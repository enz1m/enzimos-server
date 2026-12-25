import type { BackupsDemoData } from "./pages/Backups.svelte";
import type { CloudHistoryEntry } from "./lib/backups/model";

const DAY = 86400;

/** Realistic home server backup fixture with a USB disk that is fine or missing, or a storage service that refuses its key. */
export function makeBackupsDemo(variant: "ok" | "bad" | "none" | "restore" | "fix" | "busy" | "bring" | "bring-list" | "bring-stuck" | "bring-kept" | "bring-part" = "ok"): BackupsDemoData {
  const today = new Date();
  today.setHours(10, 0, 0, 0);
  const nowSec = Math.floor(today.getTime() / 1000);

  const dayOffset = (d: number, hour: number, minute: number) => {
    const dt = new Date(today.getTime());
    dt.setDate(dt.getDate() - d);
    dt.setHours(hour, minute, 0, 0);
    return Math.floor(dt.getTime() / 1000);
  };

  // Local snapshots across 10 days with referencedBytes
  const photoSnaps = [];
  const docSnaps = [];
  for (let d = 0; d < 10; d++) {
    const hours = d === 0 ? [10, 9, 8, 7, 6] : [22, 16, 10, 4];
    for (const h of hours) {
      const ts = dayOffset(d, h, 0);
      photoSnaps.push({
        dataset: "tank/photos",
        name: `auto-hourly-${d}-${h}`,
        createdAt: ts,
        automatic: true,
        referencedBytes: 412_000_000_000 + d * 1_200_000_000,
      });
    }
    docSnaps.push({
      dataset: "tank/media",
      name: `auto-daily-${d}`,
      createdAt: dayOffset(d, 3, 0),
      automatic: true,
      referencedBytes: 1_840_000_000_000,
    });
  }

  // App Vault points across 10 days with archive byte sizes & multi-day history
  const appPoints = [];
  const apps = [
    { item: "app:immich", bytes: 42_600_000_000 },
    { item: "app:nextcloud", bytes: 18_400_000_000 },
    { item: "app:home-assistant", bytes: 1_900_000_000 },
  ];
  const appHistories: Record<string, { at: number; action: "backup"; result: "success" }[]> = {};
  for (const a of apps) appHistories[a.item] = [];

  for (let d = 0; d < 10; d++) {
    for (let i = 0; i < apps.length; i++) {
      const at = dayOffset(d, 3, 1 + i * 4);
      appPoints.push({
        id: `pt-${d}-${i}`,
        item: apps[i].item,
        at,
        scheduled: true,
        bytes: apps[i].bytes,
        target: "tank/app-backups",
      });
      appHistories[apps[i].item].push({ at, action: "backup", result: "success" });
    }
  }

  // Cloud snapshots + multi-day history (Today failed with expired key 401; days 1..9 succeeded with bytesAdded)
  const cloudSnapshots = [];
  const cloudHistory: CloudHistoryEntry[] = [
    {
      startedAt: dayOffset(0, 3, 30),
      endedAt: dayOffset(0, 3, 30) + 6,
      result: "failed" as const,
      bytesAdded: null,
      error: "Key expired (401): application key rejected by Backblaze B2",
    },
  ];
  for (let d = 1; d < 10; d++) {
    const ts = dayOffset(d, 3, 30);
    cloudSnapshots.push({
      id: `b2snap0${d}a9c4e1`,
      time: new Date(ts * 1000).toISOString(),
      host: "tower",
      kept: d === 9 ? ["films", "old-laptop"] : [],
    });
    cloudHistory.push({
      startedAt: ts,
      endedAt: ts + 420,
      result: "success" as const,
      bytesAdded: 1_450_000_000 + d * 210_000_000,
      error: null,
    });
  }

  // Replication outgoing history + incoming verified points
  const replHistory = [];
  const replicaPoints = [];
  for (let d = 0; d < 10; d++) {
    const at = dayOffset(d, 4, 18);
    replHistory.push({
      at,
      result: "success" as const,
      bytes: 2_300_000_000 + d * 180_000_000,
      error: null,
    });
    replicaPoints.push({
      id: `rp-${d}`,
      created: at,
      guid: `guid-cabin-${d}`,
    });
  }

  const away = variant === "bad";
  const saved = Object.fromEntries(
    ["config", "share:photos", "share:media", "folder:tank/old-laptop", "app:immich", "custom:recipes", "vm:windows-11"].map((id) => [id, dayOffset(away ? 5 : 0, 3, 12)]),
  );
  const disk = {
    id: "default",
    plan: { kind: "local", endpoint: "/srv/enzimos-mounts/WD Elements/server-backup", policy: { all: true, except: [], sources: [], keep: 14, limit: 0, hour: 3 } },
    last: dayOffset(away ? 5 : 0, 3, 12),
    due: dayOffset(-1, 3, 0),
    repositoryBytes: 2_700_000_000_000,
    history: [],
    saved,
    tried: { at: dayOffset(12, 3, 40), folders: { good: 40, of: 40 }, apps: { good: 3, of: 3 }, vms: { good: 1, of: 1 }, settings: true, badCount: 0 },
  };

  // Things that come back: a list under way, or one that needs an answer.
  const stuck = variant === "bring-stuck", finished = variant === "bring-kept" || variant === "bring-part";
  const night = new Date(dayOffset(2, 3, 12) * 1000).toISOString();
  const held = [
    { id: "share:documents", name: "documents", place: "tank/documents", bytes: 42_000_000_000 },
    { id: "share:photos", name: "photos", place: "tank/photos", bytes: 384_000_000_000 },
    { id: "share:films", name: "films", place: "tank/films", bytes: 1_900_000_000_000 },
    { id: "folder:tank/old-laptop", name: "old-laptop", place: "tank/old-laptop", bytes: 120_000_000_000 },
    { id: "app:immich", name: "Immich", place: "fast/apps/immich", bytes: 46_000_000_000, agreed: "a", uses: [{ kind: "folder", name: "photos", write: true }] },
    { id: "app:home-assistant", name: "Home Assistant", place: "fast/apps/home-assistant", bytes: 2_000_000_000 },
    { id: "custom:notes", name: "Notes", place: "fast/app-notes", bytes: 800_000_000, agreed: "b", uses: [{ kind: "image", name: "ghcr.io/example/notes:2" }, { kind: "folder", name: "documents", write: false }, { kind: "port", name: "8090" }] },
    { id: "custom:cameras", name: "Cameras", place: "fast/app-cameras", bytes: 6_000_000_000, agreed: "c", uses: [{ kind: "image", name: "ghcr.io/example/cameras:1" }, { kind: "address", name: "192.168.1.60" }, { kind: "device", name: "/dev/dri/renderD128" }] },
    { id: "vm:windows-11", name: "windows-11", place: "tank/vms/windows-11", bytes: 80_000_000_000 },
  ];
  const back = { state: "back" as const, result: { badCount: 0, bad: [] } };
  const bring = {
    since: nowSec - 2 * 3600,
    ended: finished ? nowSec - 60 : null,
    rest: variant === "bring-part" ? { stayed: [{ id: "smart:1", name: "holidays", path: "/srv/pools/smart/holidays", time: night }, { id: "smart:2", name: "music", path: "/run/enzimos-server/pools/7c1d/p20/f9ab3", time: night }], unsaved: [], pools: [], skipped: false } : null,
    items: held.map((h, i) => ({
      ...h,
      time: night,
      ...(stuck
        ? h.name === "films"
          ? { state: "failed" as const, error: "There is not enough free space on this pool.", missing: 640_000_000_000 }
          : h.name === "old-laptop"
          ? { state: "waits" as const, error: "Its pool is not here, or it is locked." }
          : { ...back, result: h.name === "photos" ? { badCount: 2, bad: ["2024/IMG_2041.jpg", "2024/IMG_2042.jpg"] }
              : h.name === "Cameras" ? { approve: true }
              : h.name === "windows-11" ? { uses: [{ kind: "folder", name: "documents", write: true }, { kind: "home" }] }
              : back.result }
        : variant === "bring-kept" && h.name === "documents"
          ? { state: "kept" as const, error: "There is already something with this name. Nothing was replaced. Choose another name or place." }
        : i < 2 || finished
          ? back
          : { state: "waits" as const }),
    })),
  };
  const contents = {
    server: "tower",
    snapshot: "a",
    time: night,
    items: held.map((h) => ({ ...h, path: `/srv/pools/${h.place}`, snapshot: "a", time: night })),
    copies: [2, 3, 4].map((d) => ({ snapshot: "abc"[d - 2], time: new Date(dayOffset(d, 3, 12) * 1000).toISOString(), host: "tower" })),
  };

  return {
    nowSec,
    datasetSnapshots: {
      "tank/photos": photoSnaps,
      "tank/media": docSnaps,
    },
    smartFolders: [],
    appInventory: {
      keySaved: true,
      customPools: {},
      items: apps.map((a) => a.item),
      targets: ["tank/app-backups"],
      pools: ["tank"],
      settings: {
        schedules: {
          "app:immich": { target: "tank/app-backups", daily: 7, weekly: 4, hour: 3 },
          "app:nextcloud": { target: "tank/app-backups", daily: 7, weekly: 4, hour: 3 },
          "app:home-assistant": { target: "tank/app-backups", daily: 7, weekly: 4, hour: 3 },
        },
        last: {
          "app:immich": { at: dayOffset(0, 3, 1), status: "complete", history: appHistories["app:immich"] },
          "app:nextcloud": { at: dayOffset(0, 3, 5), status: "complete", history: appHistories["app:nextcloud"] },
          "app:home-assistant": {
            at: dayOffset(0, 3, 9),
            status: "complete",
            history: appHistories["app:home-assistant"],
          },
        },
      },
    },
    appPoints,
    appNames: {
      immich: "Immich",
      nextcloud: "Nextcloud",
      "home-assistant": "Home Assistant",
    },
    cloudStatus: variant === "none" ? {} : variant === "fix" || variant === "restore" ? {
      id: "default",
      plan: {
        kind: "s3",
        endpoint: "https://s3.us-west-004.backblazeb2.com/home-tower-vault",
        region: "us-west-004",
        policy: {
          sources: ["config", "share:photos", "share:media", "app:immich"],
          keep: 14,
          limit: 0,
          hour: 3,
        },
      },
      last: dayOffset(1, 3, 30),
      due: dayOffset(-1, 3, 0),
      repositoryBytes: 1_120_000_000_000,
      history: cloudHistory,
      job: {
        id: "cloud-job-fail",
        action: "backup",
        done: true,
        bytes: 0,
        total: 0,
        phase: "error",
        error: "Key expired (401): application key rejected by Backblaze B2",
      },
    } : variant === "bring-list" || finished || stuck ? {
      ...disk,
      bring,
      bringing: variant !== "bring-list" ? null : "share:films",
      job: { id: "bring", action: "bring", done: variant !== "bring-list", bytes: 1_200_000_000_000, total: 1_900_000_000_000, phase: "bring" },
    } : variant === "busy" ? { ...disk, job: { id: "cloud-job-busy", action: "backup", done: false, bytes: 0, total: 0, phase: "locked" } } : disk,
    contents: variant === "bring" ? contents : undefined,
    cloudSnapshots,
    cloudSources: [
      { id: "share:photos", path: "/srv/pools/tank/photos", writable: true, bytes: 384_000_000_000 },
      { id: "share:media", path: "/srv/pools/tank/media", writable: true, bytes: 1_900_000_000_000 },
      { id: "folder:tank/old-laptop", path: "/srv/pools/tank/old-laptop", writable: true, bytes: 120_000_000_000 },
      { id: "app:immich", path: "/srv/pools/tank/apps/immich", writable: true, name: "Immich", bytes: 46_000_000_000 },
      { id: "custom:recipes", path: "/srv/pools/tank/apps/recipes", writable: true, name: "Recipes", bytes: 300_000_000 },
      { id: "vm:windows-11", path: "/srv/pools/tank/vms/windows-11", writable: false, bytes: 80_000_000_000 },
    ],
    places: away ? [] : [{ path: "/srv/enzimos-mounts/WD Elements", name: "WD Elements", disk: true, total: 4_000_000_000_000, free: 1_300_000_000_000 }, ...(variant.startsWith("bring") ? [{ path: "/srv/pools/fast", name: "fast", disk: false, total: 1_000_000_000_000, free: 660_000_000_000 }] : [])],
    replication: {
      jobs: [
        {
          id: "repl-cabin-1",
          peer: "peer-cabin",
          source: { dataset: "tank/photos", raw: true },
          enabled: true,
          status: "Up to date",
          cron: "18 4 * * *",
          zone: "UTC",
          lastSuccess: dayOffset(0, 4, 18),
          nextRun: dayOffset(-1, 4, 18),
          missed: null,
          pinned: 14,
          retiring: 0,
          fencePending: false,
          history: replHistory,
        },
      ],
      targets: [
        {
          id: "target-cabin-1",
          peer: "peer-cabin",
          pool: "tank",
          dataset: "cabin/documents",
          quota: 256 * 1024 ** 3,
          points: replicaPoints,
          enabled: true,
          raw: true,
          partial: false,
          expires: null,
          cleanup: false,
        },
      ],
    },
    peers: [
      {
        id: "peer-cabin",
        name: "cabin-nas",
        host: "cabin-nas.local",
        port: 8443,
        linkedBy: "anna",
        linkedAt: nowSec - 30 * DAY,
        lastSeen: nowSec - 120,
        state: "online",
      } as BackupsDemoData["peers"][number],
    ],
    openRestore:
      variant === "restore"
        ? {
            kind: "cloud",
            cloudSnapshotId: cloudSnapshots[0].id,
            dayLabel: "yesterday",
          }
        : null,
    demoLocalEntries: [
      { name: "Summer-Trip", kind: "folder", size: 0, modified: nowSec - 4 * DAY },
      { name: "Family-Videos", kind: "folder", size: 0, modified: nowSec - 12 * DAY },
      { name: "Album-Index.pdf", kind: "file", size: 4_300_000, modified: nowSec - 2 * DAY },
    ],
    demoCloudEntries: [
      { path: "/srv/pools/tank/photos/Summer-Trip", type: "dir", size: 0 },
      { path: "/srv/pools/tank/photos/Family-Videos", type: "dir", size: 0 },
      { path: "/srv/pools/tank/photos/Album-Index.pdf", type: "file", size: 4_300_000 },
    ],
  };
}
