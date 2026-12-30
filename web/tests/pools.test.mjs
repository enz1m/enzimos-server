import test from "node:test";
import assert from "node:assert/strict";
import { eligibleReplacementDisks } from "../src/lib/storage/pools.ts";
import { driveLabel } from "../src/lib/storage/drives.ts";
import { disksAway, standingOf } from "../src/lib/storage/standing.ts";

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

test("disks of one model are told apart by a serial number people can recognise", () => {
  const disk = (serial, name) => ({ id: `serial-${serial}`, name, model: "QEMU HARDDISK", serial, sizeBytes: 3.2e9 });
  const label = (d, all) => driveLabel(d, all, (key) => key);
  const all = [disk("UPLOADDISK", "sda"), disk("S64DNX0R714512", "sdb"), disk("SAME", "sdc"), { ...disk("SAME", "sdd"), id: "other" }];
  assert.deepEqual(all.map((d) => label(d, all)), ["UPLOADDISK", "S64DNX0R714512", "sdc", "sdd"].map((tag) => `QEMU HARDDISK ${tag}`));
  assert.equal(label(all[0], [all[0]]), "QEMU HARDDISK");
});
