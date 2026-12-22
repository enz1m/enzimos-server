import test from "node:test";
import assert from "node:assert/strict";
import {
  displayedPoolHealth,
  diskSlot,
  diskReadings,
  diskTemperature,
  formatDiskSlot,
  formatBytesPerSecond,
  formatDurationSeconds,
  parseProgressPercent,
  parseEta,
  parseRate,
  classicRebuildInfo,
  smartRebuildInfo,
  classicNeedsAttention,
  classicCapacitySegments,
  filterClassicPools,
  filterDisks,
  formatPowerOnHours,
  eligibleReplacementDisks,
} from "../src/lib/storage/pools.ts";

test("parseProgressPercent, parseEta, and parseRate extract rebuild details", () => {
  const zfs = "resilver in progress, 64.2% done, 1h 18m to go at 148 MB/s";
  assert.equal(parseProgressPercent(zfs), 64);
  assert.equal(parseEta(zfs), "1h 18m");
  assert.equal(parseRate(zfs), "148 MB/s");

  assert.equal(parseProgressPercent("640000 / 1000000"), 64);
  assert.equal(parseProgressPercent("320000 / 500000 sectors"), 64);
  assert.equal(parseProgressPercent("no percent"), null);
  assert.equal(parseProgressPercent("120%"), 100);
  assert.equal(parseEta("finishing soon"), null);
  assert.equal(parseRate("idle"), null);
});

test("diskSlot and formatDiskSlot treat 0 as valid and null/undefined as absent", () => {
  assert.equal(diskSlot({ slot: 0 }), 0);
  assert.equal(formatDiskSlot({ slot: 0 }), "Bay 0");
  assert.equal(formatDiskSlot({ slot: 3 }), "Bay 3");
  assert.equal(diskSlot({ slot: null }), null);
  assert.equal(formatDiskSlot({ slot: null }), "");
  assert.equal(formatDiskSlot({}), "");
});

test("formatBytesPerSecond and formatDurationSeconds handle zero and null cleanly", () => {
  assert.equal(formatBytesPerSecond(0), "0 B/s");
  assert.equal(formatBytesPerSecond(148_000_000), "148 MB/s");
  assert.equal(formatBytesPerSecond(12_500_000), "12.5 MB/s");
  assert.equal(formatBytesPerSecond(null), null);

  assert.equal(formatDurationSeconds(4680), "1h 18m");
  assert.equal(formatDurationSeconds(45), "< 1m");
  assert.equal(formatDurationSeconds(null), null);
});

test("classicRebuildInfo reports rebuild activity and running checks", () => {
  const base = {
    name: "tank",
    kind: "zfs",
    layout: "mirror",
    health: "degraded",
    sizeBytes: 12e12,
    usedBytes: 4e12,
    path: "/srv/pools/tank",
    disks: [],
    datasets: [],
    parity: null,
    checks: [],
    replaceable: [],
    vdevs: [],
  };

  const rebuild = classicRebuildInfo({
    ...base,
    activity: "resilver in progress, 64% done, 1h 18m to go at 148 MB/s",
  });
  assert.ok(rebuild);
  assert.equal(rebuild.active, true);
  assert.equal(rebuild.kind, "rebuild");
  assert.equal(rebuild.percent, 64);
  assert.equal(rebuild.eta, "1h 18m");
  assert.equal(rebuild.speed, "148 MB/s");
  assert.equal(rebuild.tone, "warning");

  const scrub = classicRebuildInfo({
    ...base,
    health: "online",
    checks: [
      {
        kind: "scrub",
        schedule: "monthly",
        running: true,
        lastStarted: null,
        lastFinished: null,
        lastResult: null,
        detail: "32% scanned",
        nextDue: null,
      },
    ],
  });
  assert.ok(scrub);
  assert.equal(scrub.kind, "scrub");
  assert.equal(scrub.percent, 32);
  assert.equal(scrub.tone, "accent");

  assert.equal(classicRebuildInfo({ ...base, health: "online" }), null);
});

test("smartRebuildInfo detects rebuilding FastMirror and active intent jobs", () => {
  const pool = {
    pool: "p1",
    recordState: "enrolled",
    revision: null,
    recovery: {
      action: "none",
      pool: "p1",
      job: null,
      revision: null,
      lifecycle: "enrolled",
      reason: "",
      prerequisite: "",
      effect: "",
    },
    inventory: {
      name: "home",
      health: "ok",
      members: [],
      retired: [],
      bindings: [],
      areas: [],
      folders: [],
      scrubVerified: true,
      fastMirrorStatus: [
        {
          homeId: "h1",
          fsUuid: "f1",
          mdUuid: "m1",
          mounted: true,
          writable: true,
          degraded: true,
          rebuilding: true,
          rebuildProgress: "58% complete, 42m remaining at 190 MB/s",
          failuresTolerated: 0,
        },
      ],
    },
  };

  const info = smartRebuildInfo(pool);
  assert.ok(info);
  assert.equal(info.kind, "rebuild");
  assert.equal(info.percent, 58);
  assert.equal(info.tone, "warning");

  pool.inventory.fastMirrorStatus[0].rebuildProgress = "500 / 1000";
  assert.equal(smartRebuildInfo(pool).percent, 50);

  const parityPool = {
    ...pool,
    inventory: {
      ...pool.inventory,
      fastMirrorStatus: [],
      paritySetStatus: [
        {
          homeId: "p1",
          state: "dirtyDegraded",
          mounted: true,
          writable: true,
          rebuilding: true,
          rebuildProgress: "640000 / 1000000",
          rebuildBytesPerSecond: 148_000_000,
          rebuildEtaSeconds: 4680,
          rebuildHistory: [
            { timestamp: 1, bytesPerSecond: 120_000_000 },
            { timestamp: 2, bytesPerSecond: 148_000_000 },
          ],
          nextAction: null,
        },
      ],
    },
  };
  const pInfo = smartRebuildInfo(parityPool);
  assert.ok(pInfo);
  assert.equal(pInfo.percent, 64);
  assert.equal(pInfo.speed, "148 MB/s");
  assert.equal(pInfo.eta, "1h 18m");
  assert.deepEqual(pInfo.history, [120_000_000, 148_000_000]);
});

test("classicCapacitySegments sorts top datasets and groups remainder", () => {
  const pool = {
    name: "tank",
    kind: "zfs",
    layout: "mirror",
    health: "online",
    sizeBytes: 1000,
    usedBytes: 600,
    path: "/srv/pools/tank",
    disks: [],
    parity: null,
    checks: [],
    replaceable: [],
    vdevs: [],
    datasets: [
      { name: "tank/a", path: "/srv/pools/tank/a", usedBytes: 50, snapshotPolicy: { hourly: 0, daily: 0, weekly: 0, monthly: 0 } },
      { name: "tank/b", path: "/srv/pools/tank/b", usedBytes: 300, snapshotPolicy: { hourly: 0, daily: 0, weekly: 0, monthly: 0 } },
      { name: "tank/c", path: "/srv/pools/tank/c", usedBytes: 150, snapshotPolicy: { hourly: 0, daily: 0, weekly: 0, monthly: 0 } },
      { name: "tank/d", path: "/srv/pools/tank/d", usedBytes: 80, snapshotPolicy: { hourly: 0, daily: 0, weekly: 0, monthly: 0 } },
      { name: "tank/e", path: "/srv/pools/tank/e", usedBytes: 20, snapshotPolicy: { hourly: 0, daily: 0, weekly: 0, monthly: 0 } },
    ],
  };

  const segs = classicCapacitySegments(pool);
  assert.equal(segs.length, 4);
  assert.deepEqual(
    segs.map((s) => [s.label, s.bytes]),
    [
      ["b", 300],
      ["c", 150],
      ["d", 80],
      ["Other", 70],
    ],
  );
});

test("ZFS capacity includes root usage and counts nested datasets once", () => {
  const pool = {
    kind: "zfs",
    sizeBytes: 1000,
    usedBytes: 600,
    datasets: [
      { name: "tank/media", usedBytes: 400 },
      { name: "tank/media/photos", usedBytes: 300 },
    ],
  };
  assert.deepEqual(
    classicCapacitySegments(pool).map((s) => [s.label, s.bytes, s.percent]),
    [["media", 400, 40], ["Other", 200, 20]],
  );
  assert.equal(classicCapacitySegments({ ...pool, datasets: [] })[0].bytes, 600);
});

test("filterClassicPools and filterDisks respect search and attention/free pills", () => {
  const pools = [
    {
      name: "tank",
      kind: "zfs",
      layout: "mirror",
      health: "online",
      sizeBytes: 1000,
      usedBytes: 200,
      path: "/srv/pools/tank",
      disks: [],
      datasets: [],
      parity: null,
      checks: [],
      replaceable: [],
      vdevs: [],
    },
    {
      name: "archive",
      kind: "zfs",
      layout: "raidz1",
      health: "degraded",
      sizeBytes: 1000,
      usedBytes: 500,
      path: "/srv/pools/archive",
      disks: [],
      datasets: [],
      parity: null,
      checks: [],
      replaceable: ["d1"],
      vdevs: [],
    },
  ];
  assert.equal(classicNeedsAttention(pools[0]), false);
  assert.equal(classicNeedsAttention(pools[1]), true);
  assert.deepEqual(
    filterClassicPools(pools, "", "attention").map((p) => p.name),
    ["archive"],
  );
  assert.deepEqual(
    filterClassicPools(pools, "tank", "all").map((p) => p.name),
    ["tank"],
  );

  const disks = [
    {
      disk: { name: "sda", id: "1", model: "IronWolf", serial: "S1", sizeBytes: 8e12, rotational: true, transport: "sata", health: "good", healthNotes: [], asleep: false },
      role: { kind: "empty" },
      byId: "/dev/disk/by-id/1",
      identityShared: false,
    },
    {
      disk: { name: "sdb", id: "2", model: "WD Red", serial: "S2", sizeBytes: 4e12, rotational: true, transport: "sata", health: "attention", healthNotes: ["12 bad sectors"], asleep: false },
      role: { kind: "pool", pool: "archive" },
      byId: "/dev/disk/by-id/2",
      identityShared: false,
    },
  ];
  assert.deepEqual(
    filterDisks(disks, "", "free").map((d) => d.disk.name),
    ["sda"],
  );
  assert.deepEqual(
    filterDisks(disks, "", "attention").map((d) => d.disk.name),
    ["sdb"],
  );
  assert.deepEqual(
    filterDisks(disks, "ironwolf", "all").map((d) => d.disk.name),
    ["sda"],
  );
});

test("formatPowerOnHours formats hours, days, and years", () => {
  assert.equal(formatPowerOnHours(null), "—");
  assert.equal(formatPowerOnHours(12), "12 h");
  assert.equal(formatPowerOnHours(240), "10 d");
  assert.equal(formatPowerOnHours(17532), "2.0 yr");
});

test("missing members take precedence over a stale online reading", () => {
  const pool = { health: "online", replaceable: ["missing"] };
  assert.equal(displayedPoolHealth(pool), "degraded");
  assert.equal(displayedPoolHealth({ ...pool, health: "faulted" }), "faulted");
  assert.equal(displayedPoolHealth({ ...pool, replaceable: [] }), "online");
});

test("zero without SMART is unavailable but measured temperatures survive", () => {
  assert.equal(diskReadings({ health: "unknown", temperatureCelsius: 0 }).temperatureCelsius, undefined);
  assert.equal(diskReadings({ health: "good", temperatureCelsius: 0 }).temperatureCelsius, 0);
  assert.equal(diskReadings({ health: "unknown", temperatureCelsius: 32 }).temperatureCelsius, 32);
});

test("SMART detail readings respect unavailable temperatures and inventory fallback", () => {
  assert.equal(diskTemperature({ health: "unknown" }, 0), undefined);
  assert.equal(diskTemperature({ health: "unknown", temperatureCelsius: 21 }, 0), 21);
  assert.equal(diskTemperature({ health: "good", temperatureCelsius: 21 }, 0), 0);
});

test("eligibleReplacementDisks filters by server-supplied minimum size across array and mixed pools", () => {
  const empty = [
    { disk: { id: "d-small", sizeBytes: 1_000_000_000_000 } },
    { disk: { id: "d-almost-2t", sizeBytes: 1_999_999_999_999 } },
    { disk: { id: "d-2t", sizeBytes: 2_000_000_000_000 } },
    { disk: { id: "d-almost-4t", sizeBytes: 3_999_999_999_999 } },
    { disk: { id: "d-4t", sizeBytes: 4_000_000_000_000 } },
  ];
  const mixedArray = {
    replaceableMinBytes: {
      "parity-missing": 4_000_000_000_000,
      "data-missing": 2_000_000_000_000,
    },
  };

  assert.deepEqual(
    eligibleReplacementDisks(mixedArray, "parity-missing", empty).map((d) => d.disk.id),
    ["d-4t"],
  );
  assert.deepEqual(
    eligibleReplacementDisks(mixedArray, "data-missing", empty).map((d) => d.disk.id),
    ["d-2t", "d-almost-4t", "d-4t"],
  );
  assert.deepEqual(
    eligibleReplacementDisks({ replaceableMinBytes: {} }, "unknown-member", empty).map((d) => d.disk.id),
    empty.map((d) => d.disk.id),
  );
  assert.deepEqual(
    eligibleReplacementDisks({}, "unknown-member", empty).map((d) => d.disk.id),
    empty.map((d) => d.disk.id),
  );
});
