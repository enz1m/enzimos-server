import { firstRunSteps } from "../src/lib/overview/telemetry.ts";
import test from "node:test";
import assert from "node:assert/strict";
import {
  createInMemoryNotificationsClient,
  groupByCategory,
  routeToPage,
  sortNotifications,
} from "../src/lib/notifications/types.ts";
import {
  smartUsage,
  watchSmartPools,
  backupResult,
  poolBreakdown,
  prioritySensor,
  buildAreaPath,
  extractChartSeries,
  formatPoolLayout,
  shortDiskName,
} from "../src/lib/overview/telemetry.ts";

test("sortNotifications places pinned critical items first, then newest first", () => {
  const items = [
    {
      id: "a",
      category: "system",
      severity: "info",
      pinned: false,
      title: "Old info",
      body: "",
      created_at: "2026-12-20T08:00:00Z",
      updated_at: "2026-12-20T08:00:00Z",
      active: true,
      read: true,
      dismissed: false,
    },
    {
      id: "b",
      category: "disks",
      severity: "critical",
      pinned: true,
      title: "Bad sectors",
      body: "",
      created_at: "2026-12-20T07:00:00Z",
      updated_at: "2026-12-20T07:00:00Z",
      active: true,
      read: false,
      dismissed: false,
    },
    {
      id: "c",
      category: "backups",
      severity: "info",
      pinned: false,
      title: "Newer info",
      body: "",
      created_at: "2026-12-20T09:00:00Z",
      updated_at: "2026-12-20T09:00:00Z",
      active: true,
      read: false,
      dismissed: false,
    },
  ];
  const sorted = sortNotifications(items);
  assert.deepEqual(
    sorted.map((n) => n.id),
    ["b", "c", "a"],
  );
});

test("groupByCategory sorts categories with pinned critical items first", () => {
  const groups = groupByCategory([
    {
      id: "1",
      category: "updates",
      severity: "info",
      pinned: false,
      title: "Update",
      body: "",
      created_at: "2026-12-20T10:00:00Z",
      updated_at: "2026-12-20T10:00:00Z",
      active: true,
      read: true,
      dismissed: false,
    },
    {
      id: "2",
      category: "disks",
      severity: "critical",
      pinned: true,
      title: "Disk failing",
      body: "",
      created_at: "2026-12-20T09:00:00Z",
      updated_at: "2026-12-20T09:00:00Z",
      active: true,
      read: false,
      dismissed: false,
    },
  ]);
  assert.deepEqual(
    groups.map((g) => g.category),
    ["disks", "updates"],
  );
  assert.equal(groups[0].hasPinned, true);
  assert.equal(groups[0].unreadCount, 1);
});

test("in-memory notifications client supports summary, markRead, markAllRead, and dismiss", async () => {
  const client = createInMemoryNotificationsClient([
    {
      id: "disk-sdc",
      category: "disks",
      severity: "critical",
      pinned: true,
      title: "Disk sdc bad sectors",
      body: "12 bad sectors",
      created_at: "2026-12-20T10:00:00Z",
      updated_at: "2026-12-20T10:00:00Z",
      active: true,
      read: false,
      dismissed: false,
    },
    {
      id: "app-kuma",
      category: "apps",
      severity: "critical",
      pinned: true,
      title: "Uptime Kuma not responding",
      body: "Health check failed",
      created_at: "2026-12-20T09:30:00Z",
      updated_at: "2026-12-20T09:30:00Z",
      active: true,
      read: false,
      dismissed: false,
    },
    {
      id: "backup-ok",
      category: "backups",
      severity: "info",
      pinned: false,
      title: "Backup finished",
      body: "14.2 GB uploaded",
      created_at: "2026-12-20T09:00:00Z",
      updated_at: "2026-12-20T09:00:00Z",
      active: true,
      read: true,
      dismissed: false,
    },
  ]);
  const s0 = await client.summary();
  assert.ok(s0.unread > 0);
  assert.equal(s0.pinned, 2);

  const list = await client.list({ state: "active", limit: 20 });
  assert.equal(list.items[0].pinned, true);

  const firstId = list.items[0].id;
  await client.dismiss(firstId);
  const s1 = await client.summary();
  assert.equal(s1.pinned, 1);
  const activeAfter = await client.list({ state: "active" });
  assert.ok(!activeAfter.items.some((n) => n.id === firstId));
  const allAfter = await client.list({ state: "all" });
  assert.ok(allAfter.items.some((n) => n.id === firstId && n.dismissed));

  await client.markAllRead();
  const s2 = await client.summary();
  assert.equal(s2.unread, 0);
});

test("routeToPage maps backend notification routes to dashboard pages", () => {
  assert.equal(routeToPage("/storage/pools/tank"), "pools");
  assert.equal(routeToPage("/storage/disks"), "disks");
  assert.equal(routeToPage("/disks"), "disks");
  assert.equal(routeToPage("/apps"), "apps");
  assert.equal(routeToPage("/vms/home-assistant"), "vm:home-assistant");
  assert.equal(routeToPage("/snapshots"), "snapshots");
  assert.equal(routeToPage("/settings"), "settings");
});

test("telemetry helpers extract series and format disk bays cleanly", () => {
  const samples = [
    { at: 1000, "Receive B/s": 10_000_000, "CPU %": 10, "RAM B": 8e9, "sda read B/s": 4e6, "sda write B/s": 2e6 },
    { at: 2000, "Receive B/s": 40_000_000, "CPU %": 25, "RAM B": 12e9, "sda read B/s": 9e6, "sda write B/s": 3e6 },
  ];
  const tp = extractChartSeries("throughput", samples, [], [], 32e9);
  assert.deepEqual(tp.primary, [10_000_000, 40_000_000]);
  assert.deepEqual(tp.secondary, [10, 25]);
  assert.match(tp.peakLabel, /40 MB\/s/);

  const disk = extractChartSeries("disk", samples, [], [], 32e9);
  assert.deepEqual(disk.primary, [4e6, 9e6]);
  assert.deepEqual(disk.secondary, [2e6, 3e6]);

  const path = buildAreaPath([10, 20, 15], 300, 100, 20);
  assert.ok(path.line.startsWith("M0,"));
  assert.ok(path.area.endsWith("Z"));

  assert.equal(shortDiskName("nvme0n1"), "nvme0");
  assert.equal(shortDiskName("sda"), "sda");
  assert.equal(formatPoolLayout("zfs", "mirror"), "ZFS Mirror");
  assert.equal(formatPoolLayout("smart", "mirror"), "Smart Pool");
});

test("backup activity distinguishes the last success from subsequent jobs", () => {
  assert.deepEqual(backupResult({ last: 42 }), { ok: true, at: 42 });
  const job = { action: "backup", done: true, error: "failed" };
  assert.deepEqual(backupResult({ last: 42, job }), { ok: false, at: null });
  assert.deepEqual(backupResult({ job }), { ok: false, at: null });
  assert.deepEqual(backupResult({ last: 42, job: { ...job, action: "restore" } }), { ok: true, at: 42 });
  assert.equal(backupResult({ last: null, job: { ...job, done: false } }), null);
});

test("pool segments account for all used space including unnamed overhead", () => {
  const datasets = Array.from({ length: 5 }, (_, i) => ({ name: `pool/d${i}`, usedBytes: 18 }));
  const pool = { datasets, usedBytes: 90, sizeBytes: 100 };
  const parts = poolBreakdown(pool, "Other");
  assert.deepEqual(parts.at(-1), { label: "Other", bytes: 18, pct: 18 });
  assert.equal(parts.reduce((sum, p) => sum + p.pct, 0), 90);
  assert.deepEqual(poolBreakdown({ ...pool, datasets: [] }, "Other"), [{ label: "Other", bytes: 90, pct: 90 }]);
});

test("a stopped fan outranks a faster healthy fan", () => {
  const sensors = [
    { kind: "fan", level: "ok", value: 1200 },
    { kind: "fan", level: "warning", value: 0 },
    { kind: "cpu", level: "critical", value: 90 },
  ];
  assert.equal(prioritySensor(sensors, "fan").value, 0);
  assert.equal(prioritySensor(sensors, "power"), undefined);
});

test("Smart Pool usage distinguishes missing readings from empty pools", () => {
  assert.equal(smartUsage([{}, { inventory: { usedBytes: null } }]), null);
  assert.equal(smartUsage([{ inventory: { usedBytes: 0 } }]), 0);
  assert.equal(smartUsage([{ inventory: { usedBytes: 7 } }, {}, { inventory: { usedBytes: 9 } }]), 16);
});

test("busy Smart Pool snapshots are retried until inventory returns", async (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const busy = { activity: { id: "job" }, pools: [] };
  const full = { pools: ["home"] };
  const results = [busy, busy, full];
  const seen = [];
  const stop = watchSmartPools(async () => results.shift(), data => seen.push(data));
  for (let i = 0; i < 4; i++) {
    await Promise.resolve();
    await Promise.resolve();
    t.mock.timers.tick(2000);
  }
  stop();
  assert.deepEqual(seen, [busy, busy, full]);
});

test("firstRunSteps waits for loaded data, hides completed steps, and hides on load failure", () => {
  const emptyStorage = { pools: [], shares: [] };
  assert.deepEqual(
    firstRunSteps({ storage: null, smartPools: [], accounts: [{}], cloudStatus: {}, failed: false, dismissed: false }),
    [],
  );
  assert.deepEqual(
    firstRunSteps({ storage: emptyStorage, smartPools: [], accounts: [{}], cloudStatus: {}, failed: true, dismissed: false }),
    [],
  );
  assert.deepEqual(
    firstRunSteps({ storage: emptyStorage, smartPools: [], accounts: [{}], cloudStatus: {}, failed: false, dismissed: false }).map((s) => s.id),
    ["pool", "folder", "share", "person", "backups"],
  );
  const coreStorage = {
    pools: [{ datasets: [{ snapshotPolicy: { hourly: 0, daily: 0, weekly: 0, monthly: 0 } }] }],
    shares: [{}],
  };
  assert.deepEqual(
    firstRunSteps({ storage: coreStorage, smartPools: [], accounts: [{}], cloudStatus: {}, failed: false, dismissed: false }).map((s) => s.id),
    ["person", "backups"],
  );
  assert.deepEqual(
    firstRunSteps({ storage: coreStorage, smartPools: [], accounts: [{}], cloudStatus: {}, failed: false, dismissed: true }),
    [],
  );
  assert.deepEqual(
    firstRunSteps({ storage: coreStorage, smartPools: [], accounts: [{}, {}], cloudStatus: { plan: { provider: "s3" } }, failed: false, dismissed: false }),
    [],
  );
});
