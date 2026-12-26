import test from "node:test";
import assert from "node:assert/strict";
import {
  smartNeedsAttention,
  classicNeedsAttention,
  displayedPoolHealth,
  diskReadings,
  diskTemperature,
  classicCapacitySegments,
  eligibleReplacementDisks,
} from "../src/lib/storage/pools.ts";
import { driveName, driveTag } from "../src/lib/storage/drives.ts";
import { disksAway, standingOf } from "../src/lib/storage/standing.ts";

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

test("drives are named by maker and model, and equal ones by serial number", () => {
  const t = (key, args) => (args ? `${key} ${Object.values(args)}` : key);
  const disk = (id, model, serial, more) => ({ id, model, serial, sizeBytes: 8e12, rotational: true, transport: "sata", ...more });
  const named = (model, more) => driveName(disk("x", model, "", more), t);
  assert.equal(named("WDC WD80EFZZ-68BTXN0"), "WD80EFZZ");
  assert.equal(named("ST8000VN004-2M2101"), "Seagate ST8000VN004");
  assert.equal(named("Samsung SSD 980 PRO 1TB"), "Samsung 980 PRO");
  assert.equal(named("", { rotational: false, transport: "nvme" }), "drive-unnamed-m2 8 TB");
  const all = [disk("a", "ST8000VN004", "ZA2Q7R8S"), disk("b", "ST8000VN004", "ZB9Q7R8S"), disk("c", "WDC WD80EFZZ", "CA1T5K")];
  assert.deepEqual(all.map((d) => driveTag(d, all, t)), ["…2Q7R8S", "…9Q7R8S", ""]);
  assert.equal(driveTag({ ...all[0], slot: 0 }, all, t), "disk-bay 0");
  const cloned = [disk("d", "Case", "0123", { name: "sdd" }), disk("e", "Case", "0123", { name: "sde" })];
  assert.deepEqual(cloned.map((d) => driveTag(d, cloned, t)), ["sdd", "sde"]);
});

test("only a connected, answering disk with a good reading is fine", () => {
  const disk = { id: "wwn-1", health: "good", rotational: true, temperatureCelsius: 38 };
  assert.equal(standingOf(disk), "good");
  assert.equal(standingOf(null), "missing");
  assert.equal(standingOf(disk, true), "silent");
  assert.equal(standingOf({ ...disk, health: "unknown" }), "unknown");
  assert.equal(standingOf({ ...disk, temperatureCelsius: 61 }), "hot");
  const pools = [{ name: "tank", disks: ["wwn-1", "wwn-2"] }];
  assert.deepEqual(disksAway([disk], [], pools, []), [{ id: "wwn-2", pool: "tank" }]);
  const member = (id) => ({ records_guid: id, disk: { id, byId: `/dev/${id}`, model: "", serial: id, sizeBytes: 1 } });
  const inventory = { name: "media", members: [member("wwn-1"), member("wwn-3")], retired: [{ ...member("old"), disk: member("wwn-3").disk }], bindings: [{ legs: ["old"] }] };
  assert.deepEqual(disksAway([disk], [], [], [{ pool: "a", inventory }]).map((d) => [d.id, d.pool]), [["wwn-3", "media"]]);
});

test("an online array needs attention while parity waits for deleted files", () => {
  const pool = { health: "online", replaceable: [], checks: [], parity: { mode: "snapraid" } };
  assert.equal(classicNeedsAttention(pool), false);
  assert.equal(classicNeedsAttention({ ...pool, goneFiles: { data: 12 } }), true);
});
