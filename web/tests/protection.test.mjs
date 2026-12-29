import test from "node:test";
import assert from "node:assert/strict";
import { protectionTypes } from "../src/lib/storage/protection.ts";

const TB = 1e12;
const folder = (name, area) => ({ id: name, name, area, grants: [], publication: [] });
const inventory = (over = {}) => ({
  name: "home", health: "ok", retired: [], scrubVerified: true,
  members: ["a", "b", "c"].map((id) => ({ records_guid: id, disk: { id, byId: id, serial: id, sizeBytes: 4 * TB, model: "Disk" } })),
  areas: [
    { id: "s", preset: "safe", readable: true, writable: true, redundancy: 1, salvage: "known" },
    { id: "f", preset: "fast", readable: true, writable: true, redundancy: 0, salvage: "known" },
  ],
  bindings: [
    { fs_uuid: "s", preset: "safe", legs: ["a", "b"] },
    { fs_uuid: "f", preset: "fast", legs: ["b", "c"], striped: true },
  ],
  folders: [folder("Photos", "s"), folder("Scratch", "f")],
  spaceByArea: { s: { totalBytes: TB, freeBytes: 0.25 * TB }, f: { totalBytes: TB, freeBytes: 0 } },
  ...over,
});
const capacity = (preset, allocatableBytes) => ({ capacity: { preset, allocatableBytes, reservedBytes: 0 }, witness: [], estimates: {} });
const forecast = { presets: [capacity("safe", 2 * TB), capacity("fast", 6 * TB)], available: { a: TB, b: 2 * TB, c: 3 * TB } };

test("the protection page never states more than the server knows", () => {
  const [safe, fast] = protectionTypes(inventory(), [], forecast);
  assert.deepEqual([safe.key, safe.spare, safe.space.room, safe.space.ready, safe.adds], ["safe", 1, 2.25 * TB, 0.25 * TB, TB - 2 ** 29]);
  // A striped area reports 0 free bytes when its space can't be worked out.
  assert.deepEqual([fast.key, fast.spare, fast.space.room, fast.space.ready], ["fast", 0, 6 * TB, null]);
  assert.equal(protectionTypes(inventory({ scrubVerified: false }), [], forecast)[0].spare, null);
  assert.equal(protectionTypes(inventory(), [], null)[0].space, null);

  const [left, lost] = protectionTypes(inventory({ health: "degraded", scrubVerified: false }), ["b"], forecast);
  assert.deepEqual([left.missing, left.spare, left.space], [["b"], 0, null]);
  assert.deepEqual([lost.missing, lost.spare, lost.space], [["b"], 0, null]);
});
