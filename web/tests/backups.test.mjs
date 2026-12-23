import test from "node:test";
import assert from "node:assert/strict";
import {
  buildTimeline,
  computeHealth,
  formatSnapshotScheduleSummary,
  isCloudAuthError,
  isReplicationJobFailing,
  snapshotKeep,
} from "../src/lib/backups/model.ts";

const DAY = 86400;

test("isCloudAuthError identifies expired keys and 401/403 responses", () => {
  assert.equal(isCloudAuthError("Key expired (401): application key rejected"), true);
  assert.equal(isCloudAuthError("HTTP 403 Forbidden: InvalidAccessKeyId"), true);
  assert.equal(isCloudAuthError("Permission denied (publickey)"), true);
  assert.equal(isCloudAuthError("connection timed out"), false);
  assert.equal(isCloudAuthError(""), false);
});

test("a folder without a schedule gets suggested numbers, a scheduled one keeps its own", () => {
  assert.deepEqual(snapshotKeep({ hourly: 0, daily: 0, weekly: 0, monthly: 0 }), { hourly: "24", daily: "7", weekly: "4", monthly: "6" });
  assert.deepEqual(snapshotKeep({ hourly: 0, daily: 3, weekly: 0, monthly: 0 }), { hourly: "0", daily: "3", weekly: "0", monthly: "0" });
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

test("each off-site destination has its own state, and settings alone are no second copy", () => {
  const health = (...destinations) =>
    computeHealth({
      nowSec: 1_800_000_000,
      storage: { pools: [] },
      datasetSnapshots: {},
      smartFolders: [],
      appInventory: null,
      appPoints: [],
      cloudStatus: { ...destinations[0], destinations },
      cloudSnapshots: [],
      replication: null,
    });
  const dest = (id, endpoint, sources, extra) => ({ id, plan: { kind: "s3", endpoint, policy: { sources, keep: 7, limit: 0, hour: 3 } }, ...extra });
  const good = dest("default", "https://s3.example.com/a", ["config"], { last: 1 });
  const bad = dest("dest-1", "/srv/enzimos-mounts/usb/server", ["share:photos"], { job: { done: true, error: "No disk" } });

  assert.equal(health(good).secondCopy, false);
  assert.equal(health({ ...bad, plan: { ...bad.plan, endpoint: "/srv/pools/tank/server" } }).secondCopy, false);
  const both = health(good, bad);
  assert.equal(both.secondCopy, true);
  assert.deepEqual(both.clouds.map((c) => c.failed), [false, true]);
  assert.deepEqual([both.healthy, both.issues], [1, 1]);

  const now = 1_800_000_000;
  const run = (result) => ({ startedAt: now, endedAt: now, result });
  const destinations = [{ ...good, history: [run("success")] }, { ...bad, history: [run("failed")] }];
  const days = buildTimeline({
    nowSec: now,
    storage: { pools: [] },
    datasetSnapshots: {},
    smartFolders: [],
    appInventory: null,
    appPoints: [],
    appNames: {},
    cloudStatus: { ...destinations[0], destinations },
    cloudSnapshots: [],
    cloudSources: [],
    replication: null,
    peers: [],
  });
  const today = days.at(-1);
  assert.deepEqual(today.entries.map((e) => [e.cloudDestination, e.status]), [["dest-1", "failed"], ["default", "ok"]]);
  assert.equal(today.totalPoints, 1);
});

test("the disk of a VM is listed under the VM's name", () => {
  const nowSec = 1_800_000_000;
  const snap = [{ name: "auto", createdAt: nowSec, automatic: true }];
  const days = buildTimeline({
    nowSec,
    storage: { pools: [] },
    datasetSnapshots: { "tank/vms/win11/disk0": snap, "tank/photos/2024": snap },
    smartFolders: [],
    appInventory: null,
    appPoints: [],
    appNames: {},
    cloudStatus: null,
    cloudSnapshots: [],
    cloudSources: [],
    replication: null,
    peers: [],
  });
  assert.deepEqual(days.at(-1).entries.map((e) => e.title), ["win11 · disk0", "2024"]);
});
