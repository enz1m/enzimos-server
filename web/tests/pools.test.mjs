import test from "node:test";
import assert from "node:assert/strict";
import {
  smartNeedsAttention,
  displayedPoolHealth,
  diskReadings,
  diskTemperature,
  classicCapacitySegments,
  eligibleReplacementDisks,
} from "../src/lib/storage/pools.ts";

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
    classicCapacitySegments(pool, "Other").map((s) => [s.label, s.bytes, s.percent]),
    [["media", 400, 40], ["Other", 200, 20]],
  );
  assert.equal(classicCapacitySegments({ ...pool, datasets: [] }, "Other")[0].bytes, 600);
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

test("a Smart Pool with damage a check could not repair is not healthy", () => {
  const pool = {
    recordState: "enrolled",
    recovery: { action: "none" },
    inventory: { health: "ok", areas: [{ readable: true, writable: true }] },
  };
  assert.equal(smartNeedsAttention(pool), false);
  assert.equal(smartNeedsAttention({ ...pool, checkFindings: { problem: "photos: damaged", areas: ["a"], repaired: [] } }), true);
  assert.equal(smartNeedsAttention({ ...pool, findings: { damaged: 1, unchecked: 0, unlisted: 0, unsaved: false } }), true);
});
