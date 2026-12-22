import { nextTabIndex } from "../src/lib/ui/tabs.ts";
import test from "node:test";
import assert from "node:assert/strict";
import {
  buildTimeline,
  smartHistory,
  cloudProviderLabel,
  computeHealth,
  sharedAppBackups,
  dayKey,
  defaultSelectedDayKey,
  describeCron,
  formatSnapshotScheduleSummary,
  isCloudAuthError,
  isReplicationJobFailing,
} from "../src/lib/backups/model.ts";

const DAY = 86400;

test("describeCron converts common schedules to plain language", () => {
  assert.equal(describeCron("0 4 * * *"), "Daily 04:00");
  assert.equal(describeCron("18 4 * * *"), "Daily 04:18");
  assert.equal(describeCron("0 * * * *"), "Hourly");
  assert.equal(describeCron("15 * * * *"), "Hourly at :15");
  assert.equal(describeCron("30 2 * * 0"), "Weekly Sun 02:30");
  assert.equal(describeCron("*/15 * * * *"), "*/15 * * * *");
});

test("isCloudAuthError identifies expired keys and 401/403 responses", () => {
  assert.equal(isCloudAuthError("Key expired (401): application key rejected"), true);
  assert.equal(isCloudAuthError("HTTP 403 Forbidden: InvalidAccessKeyId"), true);
  assert.equal(isCloudAuthError("Permission denied (publickey)"), true);
  assert.equal(isCloudAuthError("connection timed out"), false);
  assert.equal(isCloudAuthError(""), false);
});

test("isReplicationJobFailing detects interrupted transfers and failed history", () => {
  const base = {
    id: "j1",
    peer: "p1",
    source: { dataset: "tank/photos", raw: true },
    enabled: true,
    status: "Transfer interrupted. Check the link, storage and receiver grant.",
    cron: "0 4 * * *",
    zone: "UTC",
    lastSuccess: null,
    nextRun: 0,
    missed: null,
    pinned: 0,
    retiring: 0,
    fencePending: false,
  };
  assert.equal(isReplicationJobFailing(base), true);
  assert.equal(
    isReplicationJobFailing({
      ...base,
      status: "Up to date",
      history: [{ at: 1000, result: "failed", bytes: null, error: "link closed" }],
    }),
    true,
  );
  assert.equal(
    isReplicationJobFailing({
      ...base,
      status: "Up to date",
      history: [{ at: 1000, result: "success", bytes: 4096, error: null }],
    }),
    false,
  );
});

test("cloudProviderLabel recognizes Backblaze B2, Cloudflare R2, S3, and SFTP", () => {
  assert.equal(cloudProviderLabel({ kind: "s3", endpoint: "https://s3.us-west-004.backblazeb2.com/vault" }), "Backblaze B2");
  assert.equal(cloudProviderLabel({ kind: "s3", endpoint: "https://abc.r2.cloudflarestorage.com/vault" }), "Cloudflare R2");
  assert.equal(cloudProviderLabel({ kind: "s3", endpoint: "https://s3.amazonaws.com/vault" }), "Amazon S3");
  assert.equal(cloudProviderLabel({ kind: "sftp", endpoint: "sftp://host:22/srv/backups" }), "SFTP backup");
  assert.equal(cloudProviderLabel({ kind: "gdrive", endpoint: "enzimos-backup" }), "Google Drive");
  assert.equal(cloudProviderLabel({ kind: "local", endpoint: "/srv/pools/tank/repo" }), "Local disk backup");
});

test("buildTimeline wires multi-day cloud, app, snapshot, and replication histories with sizes", () => {
  const base = new Date(2026, 11, 19, 10, 0, 0);
  const nowSec = Math.floor(base.getTime() / 1000);
  const yesterdaySec = nowSec - DAY;
  const twoDaysAgoSec = nowSec - 2 * DAY;

  const input = {
    nowSec,
    days: 5,
    storage: {
      pools: [
        {
          name: "tank",
          kind: "zfs",
          datasets: [{ name: "tank/photos", path: "/srv/pools/tank/photos", usedBytes: 1000, snapshotPolicy: { hourly: 24, daily: 14, weekly: 0, monthly: 0 } }],
        },
      ],
      shares: [{ name: "photos", source: "tank/photos" }],
    },
    datasetSnapshots: {
      "tank/photos": [
        { dataset: "tank/photos", name: "auto-hourly-1", createdAt: nowSec - 3600, automatic: true, referencedBytes: 5_000_000_000 },
        { dataset: "tank/photos", name: "auto-daily-1", createdAt: yesterdaySec, automatic: true, referencedBytes: 4_800_000_000 },
      ],
    },
    smartFolders: [],
    appInventory: {
      customPools: {},
      items: ["app:immich"],
      targets: ["tank/app-backups"],
      pools: ["tank"],
      settings: {
        schedules: { "app:immich": { target: "tank/app-backups", daily: 7, weekly: 4, hour: 3 } },
        last: {
          "app:immich": {
            at: yesterdaySec,
            status: "complete",
            history: [
              { at: yesterdaySec, action: "backup", result: "success" },
              { at: twoDaysAgoSec, action: "backup", result: "failed" },
            ],
          },
        },
      },
    },
    appPoints: [{ id: "p1", item: "app:immich", at: yesterdaySec, scheduled: true, bytes: 42_000_000_000, target: "tank/app-backups" }],
    appNames: { immich: "Immich" },
    cloudStatus: {
      plan: {
        kind: "s3",
        endpoint: "https://s3.us-west-004.backblazeb2.com/vault",
        policy: { sources: ["config", "share:photos"], keep: 14, limit: 0, hour: 3 },
      },
      last: yesterdaySec,
      repositoryBytes: 1_120_000_000_000,
      history: [
        { startedAt: nowSec - 600, endedAt: nowSec - 590, result: "failed", bytesAdded: null, error: "Key expired (401)" },
        { startedAt: yesterdaySec - 400, endedAt: yesterdaySec, result: "success", bytesAdded: 1_500_000_000, error: null },
      ],
    },
    cloudSnapshots: [],
    cloudSources: [{ id: "share:photos", path: "/srv/pools/tank/photos", writable: true }],
    replication: {
      jobs: [
        {
          id: "r1",
          peer: "peer-1",
          source: { dataset: "tank/photos", raw: true },
          enabled: true,
          status: "Up to date",
          cron: "0 4 * * *",
          zone: "UTC",
          lastSuccess: yesterdaySec,
          nextRun: nowSec + 3600,
          missed: null,
          pinned: 14,
          retiring: 0,
          fencePending: false,
          history: [
            { at: yesterdaySec, result: "success", bytes: 2_000_000_000, error: null },
            { at: twoDaysAgoSec, result: "failed", bytes: null, error: "Transfer interrupted" },
          ],
        },
      ],
      targets: [],
    },
    peers: [{ id: "peer-1", name: "cabin-nas" }],
  };

  const timeline = buildTimeline(input);
  assert.equal(timeline.length, 5);

  const today = timeline.at(-1);
  const yesterday = timeline.at(-2);
  const twoDaysAgo = timeline.at(-3);

  assert.equal(today.key, dayKey(nowSec * 1000));
  assert.equal(today.layers.cloud, "failed");
  assert.equal(today.hasFailure, true);

  assert.equal(yesterday.layers.snapshots, "ok");
  assert.equal(yesterday.layers.apps, "ok");
  assert.equal(yesterday.layers.cloud, "ok");
  assert.equal(yesterday.layers.replication, "ok");
  assert.equal(yesterday.hasFailure, false);

  // Multi-day historical failures from app & replication histories appear on twoDaysAgo
  assert.equal(twoDaysAgo.layers.apps, "failed");
  assert.equal(twoDaysAgo.layers.replication, "failed");
  assert.equal(twoDaysAgo.hasFailure, true);

  assert.equal(defaultSelectedDayKey(timeline), today.key);

  const health = computeHealth(input);
  assert.equal(health.healthy, 3);
  assert.equal(health.issues, 1);
  assert.equal(health.cloudFailed, true);
  assert.equal(health.cloudAuthError, true);

  // Unavailable layers are counted as issues, never healthy
  const degraded = computeHealth({ ...input, loadErrors: { snapshots: "timeout" } });
  assert.equal(degraded.healthy, 2);
  assert.equal(degraded.issues, 2);
});

test("computeHealth does not mark unscheduled empty local snapshots healthy and summary includes Monthly", () => {
  const emptyHealth = computeHealth({
    storage: { pools: [{ name: "tank", kind: "zfs", datasets: [{ name: "tank/docs", snapshotPolicy: { hourly: 0, daily: 0, weekly: 0, monthly: 0 } }] }], disks: [], shares: [] },
    datasetSnapshots: { "tank/docs": [] },
    smartFolders: [],
    appInventory: null,
    appPoints: [],
    cloudStatus: null,
    cloudSnapshots: [],
    replication: null,
  });
  assert.equal(emptyHealth.healthy, 0);

  const summary = formatSnapshotScheduleSummary(
    [{ snapshotPolicy: { hourly: 6, daily: 7, weekly: 4, monthly: 3 } }],
  );
  assert.equal(summary, "Hourly (6) · Daily (7) · Weekly (4) · Monthly (3)");
  assert.equal(
    formatSnapshotScheduleSummary([{ snapshotPolicy: { hourly: 0, daily: 0, weekly: 0, monthly: 2 } }]),
    "Monthly (2)",
  );
});

test("Smart folder management and restore show all versions newest first without changing the inventory", () => {
  const history = [{ name: "old", createdAt: 1 }, { name: "new", createdAt: 3 }, { name: "middle", createdAt: 2 }];
  assert.deepEqual(smartHistory({ folder: { history } }).map(s => s.name), ["new", "middle", "old"]);
  assert.equal(history[0].name, "old");
  assert.deepEqual(smartHistory({ folder: {} }), []);
});

test("nextTabIndex handles arrows, Home, End, and wrap-around for timeline tabs", () => {
  assert.equal(nextTabIndex("ArrowRight", 0, 14), 1);
  assert.equal(nextTabIndex("ArrowLeft", 0, 14), 13);
  assert.equal(nextTabIndex("ArrowRight", 13, 14), 0);
  assert.equal(nextTabIndex("Home", 7, 14), 0);
  assert.equal(nextTabIndex("End", 2, 14), 13);
  assert.equal(nextTabIndex("Tab", 2, 14), null);
});

test("only a folder with a schedule and a recent automatic snapshot counts as backed up", () => {
  const now = 1_800_000_000;
  const off = { hourly: 0, daily: 0, weekly: 0, monthly: 0 };
  const health = (policies, snaps) =>
    computeHealth({
      nowSec: now,
      storage: { pools: [{ name: "tank", kind: "zfs", datasets: Object.entries(policies).map(([name, p]) => ({ name: `tank/${name}`, snapshotPolicy: { ...off, ...p } })) }] },
      datasetSnapshots: Object.fromEntries(Object.entries(snaps).map(([name, [createdAt, automatic]]) => [`tank/${name}`, [{ createdAt, automatic }]])),
      smartFolders: [],
      appInventory: null,
      appPoints: [],
      cloudStatus: null,
      cloudSnapshots: [],
      replication: null,
    });

  const manual = health({ docs: {}, docker: {}, vms: {}, "vms/testpc": {} }, { docs: [now - 60, false] });
  assert.deepEqual(manual.snapshotCoverage, { covered: 0, total: 1, status: "off", lastManual: now - 60 });
  assert.equal(manual.total, 0);
  assert.equal(manual.automatic, false);

  const daily = { daily: 7 };
  const status = (...args) => health(...args).snapshotCoverage.status;
  assert.equal(status({ docs: daily, media: {} }, { docs: [now - 60, true], media: [now - 60, false] }), "partial");
  assert.equal(status({ docs: daily }, { docs: [now - 60, false] }), "scheduled");
  assert.equal(status({ docs: daily }, { docs: [now - 3 * DAY, true] }), "overdue");
  assert.equal(status({ docs: daily }, { docs: [now - DAY, true] }), "healthy");
  assert.equal(health({ docs: daily }, { docs: [now - DAY, true] }).secondCopy, false);
});

test("sharedAppBackups follows the schedule, then the newest backup", () => {
  const inventory = {
    customPools: {}, pools: ["tank"], items: ["app:a", "app:b", "app:c"],
    targets: ["tank/app-backups", "tank/photos"], shared: { "tank/photos": ["photos"] },
    settings: { schedules: { "app:a": { target: "tank/photos" }, "app:c": { target: "tank/app-backups" } }, last: {} },
  };
  const point = (item, at, target) => ({ id: item + at, item, at, scheduled: false, target });
  const old = [point("app:b", 1, "tank/photos"), point("app:c", 1, "tank/photos")];
  assert.deepEqual(sharedAppBackups(inventory, old).map((b) => b.item), ["app:a", "app:b"]);
  assert.deepEqual(sharedAppBackups(inventory, [...old, point("app:b", 2, "tank/app-backups")]).map((b) => b.item), ["app:a"]);
});
