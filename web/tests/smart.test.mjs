import test from "node:test";
import assert from "node:assert/strict";
import { review, same, status, protect, eligible, ready, resolved, writable } from "../src/lib/storage/smart.ts";
const members = ["a", "b", "c"].map((id) => ({
  records_guid: id,
  disk: { id, byId: "/dev/disk/by-id/" + id, serial: "duplicate", sizeBytes: 2 ** 40, model: "Disk" },
}));
const disks = members.map(({ disk }) => ({ disk, byId: disk.byId, role: { kind: "empty" } }));
const revision = { pool: "photos", generation: 8, digest: "hash", txid: "tx", installation: "test" };
const recovery = {
  pool: "photos",
  job: null,
  revision,
  lifecycle: "enrolled",
  action: "none",
  reason: "",
  prerequisite: "",
  effect: "",
};
const pool = {
  pool: "photos",
  recordState: "enrolled",
  revision,
  recovery,
  inventory: {
    name: "photos",
    members,
    retired: [],
    health: "ok",
    folders: [],
    areas: [{ id: "s", preset: "safe", readable: true, writable: true }],
    bindings: [{ fs_uuid: "s", preset: "safe", legs: ["a", "b"] }],
  },
};
const data = { version: 2, supported: true, protected: ["c"], pools: [pool] };
const operation = (operation, plan) => ({ operation, plan, id: "a".repeat(32), planSha256: "b".repeat(64), state: "planned" });
test("require v2, exact recovery binding and a healthy whole pool", () => {
  assert.throws(() => status({ ...data, version: 1 }));
  assert.throws(() => status({ ...data, pools: [{ ...pool, job: { id: "other" } }] }));
  assert.ok(writable(status(data).pools[0]));
  for (const health of ["degraded", "partlyLost", "frozen", "offline"])
    assert.ok(!writable({ ...pool, inventory: { ...pool.inventory, health } }));
  assert.ok(
    !writable({
      ...pool,
      inventory: { ...pool.inventory, areas: [...pool.inventory.areas, { readable: false, writable: false }] },
    }),
  );
});
test("exclude returning and ambiguous disks but keep unrelated identities", () => {
  assert.deepEqual(protect(disks, { ...data, pools: [] }).map(eligible), [true, true, false]);
  assert.ok(protect(disks, null).every((d) => !eligible(d)));
  assert.ok(!eligible({ ...disks[0], identityShared: true }));
});
test("distinct IDs despite duplicate serials, spare included, no missing erase entry", () => {
  const request = { name: "archive", preset: "safe", bytes: 2 ** 30, disks: ["a", "b", "c"] };
  const contents = Object.fromEntries(disks.map((d) => [d.byId, { signatures: [], partitions: [] }]));
  const op = operation("smart-pool-create", {
    request,
    members,
    contents,
    area: { preset: "safe", legs: ["a", "b"] },
    erases: "all",
    legs: ["a", "b"].map((member) => ({ member, extents: 4096 })),
  });
  const check = () => review(op, { operation: op.operation, params: request }, undefined, disks);
  assert.deepEqual(
    check().erase.map((x) => x.spare),
    [false, false, true],
  );
  assert.equal(check().total, 32 * 2 ** 30);
  delete contents[disks[2].byId];
  assert.throws(check);
});
test("charge each Extend once, require every leg", () => {
  const params = { pool: "photos", area: "s", bytes: 2 ** 30 };
  const extend = ["a", "b"].map((member) => ({ member, area: "s", from: 2 ** 34, to: 2 ** 35 }));
  const steps = extend.map((Extend) => ({ Extend })).concat(extend.map((Resize) => ({ Resize })));
  const op = operation("smart-pool-grow", { revision, params, steps });
  const check = () => review(op, { operation: op.operation, params }, pool, disks);
  assert.equal(check().total, 2 ** 35);
  steps.shift();
  assert.throws(check);
});
test("a stale connected member is excluded, offline and exact review required", () => {
  const d = {
    expected: members.map((expected) => ({ expected, state: expected.records_guid === "c" ? "stale" : "current" })),
    verified: ["a", "b"],
    offlineReady: true,
    revision,
    review: { pool: "photos", requiresOffline: true, keep: ["a", "b"], kind: "smart-pool-adjudicate", confirm: "photos" },
  };
  assert.ok(ready({ ...pool, decision: d }));
  assert.ok(!ready({ ...pool, decision: { ...d, offlineReady: false } }));
  assert.ok(!ready({ ...pool, decision: { ...d, verified: ["a", "b", "c"] } }));
});
test("an uncertain operation needs matching durable evidence", () => {
  const op = { ...operation("smart-pool-grow", {}), state: "uncertain" };
  assert.ok(!resolved(op, data));
  const pending = { ...pool, job: { id: "x", planSha256: op.planSha256 }, recovery: { ...recovery, action: "resume", job: "x" } };
  assert.ok(resolved(op, { ...data, pools: [pending] }));
  assert.ok(!resolved({ ...op, state: "running" }, { ...data, pools: [pending] }));
});
test("compare immutable principals, including when a login name is reused", () => {
  assert.ok(same({ a: 5, b: [1, 2] }, { b: [1, 2], a: 5 }));
  const params = { users: ["alex"] };
  const op = operation("smart-folder-share", { params: { ...params, principals: { old: "alex" } }, revision });
  const check = (uid128) =>
    review(op, { operation: op.operation, params }, pool, disks, [{ uid128, name: "alex", sharePassword: true }]);
  check("old");
  assert.throws(() => check("new"));
});
