import test from "node:test";
import assert from "node:assert/strict";
import { affected, distinctId, closedFolders, holdMessage, missingDisks, parityOutlook, recoveryFolders, protectedSlices, folderLayout, sourceRefusal, review, same, status, protect, eligible, ready, interruption, resolved, writable } from "../src/lib/storage/smart.ts";
const t = (key) => key;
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
  assert.equal(status({ ...data, pools: [{ ...pool, job: { id: "other" } }] }).pools[0].recovery.action, "inspect");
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
test("a pool that only has a Parity folder left can still be changed", () => {
  const inventory = { ...pool.inventory, areas: [], bindings: [], folders: [{ id: "f", name: "docs", area: "p" }], paritySets: [{ fs_uuid: "p" }] };
  const seen = (inventory) => status({ ...data, pools: [{ ...pool, inventory }] }).pools[0];
  assert.ok(writable(seen(inventory)));
  assert.equal(seen({ ...inventory, paritySets: [] }).recordState, "unknown");
});
test("exclude returning and ambiguous disks but keep unrelated identities", () => {
  assert.deepEqual(protect(disks, { ...data, pools: [] }, t).map(eligible), [true, true, false]);
  assert.ok(protect(disks, null, t).every((d) => !eligible(d)));
  assert.ok(!eligible({ ...disks[0], identityShared: true }));
});
test("hide an ID that only repeats the serial", () => {
  assert.equal(distinctId({ id: "serial-ABC", serial: "ABC" }), "");
  assert.equal(distinctId({ id: "ABC", serial: "ABC" }), "");
  assert.equal(distinctId({ id: "wwn-0x5000", serial: "ABC" }), "wwn-0x5000");
  assert.equal(distinctId({ id: "serial-ABC", serial: "" }), "serial-ABC");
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
import { allMembersCurrent } from "../src/lib/storage/smart.ts";
test("a stale connected member is excluded, offline and exact review required", () => {
  const d = {
    expected: members.map((expected) => ({ expected, state: expected.records_guid === "c" ? "stale" : "current" })),
    verified: ["a", "b"],
    offlineReady: true,
    revision,
    review: { pool: "photos", requiresOffline: true, keep: ["a", "b"], kind: "smart-pool-adjudicate", confirm: "photos" },
  };
  assert.ok(ready({ ...pool, decision: d }));
  assert.ok(!allMembersCurrent({ ...pool, decision: d }));
  const current = { ...d, expected: d.expected.slice(0, 2) };
  assert.ok(allMembersCurrent({ ...pool, decision: current }));
  assert.ok(!allMembersCurrent({ ...pool, decision: { ...current, offlineReady: false } }));
  assert.ok(!allMembersCurrent({ ...pool, decision: { ...current, review: { ...d.review, keep: ["a"] } } }));
  assert.ok(!ready({ ...pool, decision: { ...d, offlineReady: false } }));
  assert.ok(!ready({ ...pool, decision: { ...d, verified: ["a", "b", "c"] } }));
});
test("an interrupted change ends the wait and says what is left of it", () => {
  const op = { ...operation("smart-pool-grow", { params: { pool: "photos" } }), state: "uncertain" };
  const left = (action) => ({ ...data, pools: [{ ...pool, recovery: { ...recovery, action } }] });
  assert.ok(resolved(op, data));
  assert.ok(!resolved(op, { ...data, busy: true }));
  assert.ok(!resolved(op, { ...data, activity: { progress: "" } }));
  assert.ok(!resolved({ ...op, state: "running" }, data));
  assert.equal(interruption(op, data), "check");
  assert.equal(interruption(op, { ...data, pools: [] }), "check");
  assert.equal(interruption(op, left("resume")), "finish");
  assert.equal(interruption(op, left("inspect")), "unknown");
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
test("destroy resume binds both phases to the original members, folders and ordered erase steps", () => {
  const kind = "smart-pool-job-control";
  const params = { pool: "photos", action: "resume", job: "j", confirm: "photos" };
  const job = { id: "j", kind: "smart-pool-destroy", name: "photos", members, folders: [["i", "originals"]], planSha256: "hash" };
  for (const recordState of ["destroyed"]) {
    const p = { ...pool, recordState, job, recovery: { ...recovery, action: "resume", job: "j", lifecycle: recordState } };
    const op = operation(kind, {
      params,
      revision,
      job: {
        pool: "photos",
        id: "j",
        operation: job.kind,
        plan_digest: "hash",
        layout: { members, name: "photos", folders: [{ id: "i", name: "originals" }] },
        steps: members.map((m) => ({ Erase: { member: m.records_guid } })),
      },
    });
    const check = (x) => review(x, { operation: kind, params: x.plan.params }, p, []);
    assert.equal(check(op).erase.length, 3);
    for (const change of [
      (v) => delete v.params.confirm,
      (v) => v.job.layout.members.pop(),
      (v) => (v.job.layout.members[0].disk.serial = "wrong"),
      (v) => v.job.layout.folders.pop(),
      (v) => v.job.steps.reverse(),
      (v) => v.job.steps.pop(),
      (v) => (v.job.plan_digest = "wrong"),
    ]) {
      const copy = structuredClone(op);
      change(copy.plan);
      assert.throws(() => check(copy));
    }
  }
});
test("historical physical IDs may recur, GUIDs cannot, and a bad pool does not hide a second pool", () => {
  const old = { ...members[2], records_guid: "prior" };
  const recovering = {
    ...pool,
    inventory: { ...pool.inventory, retired: [old], bindings: [{ ...pool.inventory.bindings[0], legs: ["a", "prior"] }] },
    repair: { action: "rejoin", targets: ["c"], single: false, member: "prior" },
    recovery: { ...recovery, action: "rejoin", reason: "missing", prerequisite: "spare", effect: "repair" },
  };
  const other = {
    ...pool,
    pool: "other",
    revision: { ...revision, pool: "other" },
    recovery: { ...recovery, pool: "other", revision: { ...revision, pool: "other" } },
  };
  for (const [member, expected] of [
    [old, "rejoin"],
    [members[2], "inspect"],
    [{ ...old, disk: members[1].disk }, "inspect"],
  ]) {
    const s = status({ ...data, pools: [{ ...recovering, inventory: { ...recovering.inventory, retired: [member] } }, other] });
    assert.equal(s.pools[0].recovery.action, expected);
    assert.ok(writable(s.pools[1]));
    assert.ok(!eligible(protect(disks, s, t)[2]));
  }
});
test("a planned read is not an expiry result", () => {
  const op = operation("smart-pool-create", {});
  assert.ok(!resolved(op, data));
  assert.ok(resolved({ ...op, state: "cancelled", error: "plan-expired" }, data));
});

test("a spare cannot replace itself, and the last member and minimum copies cannot be removed", () => {
  assert.equal(sourceRefusal("replace", pool, "c", t), "smart-refusal-spare");
  assert.equal(sourceRefusal("remove", pool, "c", t), "");
  assert.equal(sourceRefusal("remove", pool, "a", t), "smart-refusal-needed");
  const paritySets = [{ fs_uuid: "f", members: [], extra_tiers: [{ members: [{ member_guid: "c" }] }] }];
  assert.equal(sourceRefusal("remove", { ...pool, inventory: { ...pool.inventory, paritySets } }, "c", t), "smart-refusal-parity");
  const two = [{ fs_uuid: "f", home_id: "h", members: [{ member_guid: "c" }], policy: { recipe: { p: 2 } } }];
  const missing = (missing) => [{ homeId: "h", groups: [{ missing }] }];
  const mirror = (failuresTolerated) => ({ fastMirrors: [{ homeId: "m", hddSide: ["c"] }], fastMirrorStatus: [{ homeId: "m", failuresTolerated }] });
  const replace = (inventory) => sourceRefusal("replace", { ...pool, inventory: { ...pool.inventory, ...inventory } }, "c", t);
  assert.equal(replace({ paritySets }), "smart-refusal-parity-replace smart-refusal-parity-one-spare");
  assert.equal(replace({ paritySets: two }), "smart-refusal-parity-replace");
  assert.equal(replace({ paritySets, bindings: [{ fs_uuid: "f", preset: "fast", legs: ["c"] }] }), "smart-refusal-parity");
  assert.equal(replace({ paritySets: two, ...mirror(0) }), "smart-refusal-parity");
  assert.equal(replace({ paritySets: two, paritySetStatus: missing(2) }), "smart-refusal-parity");
  for (const risk of [mirror(1), { paritySetStatus: missing(1) }, { bindings: [{ fs_uuid: "f", preset: "safe", legs: ["b", "c"] }] }])
    assert.equal(replace({ paritySets: two, ...risk }), "smart-refusal-parity-replace smart-refusal-parity-one-spare");
  assert.match(sourceRefusal("remove", { ...pool, inventory: { ...pool.inventory, members: [members[0]] } }, "a", t), /last-disk/);
});

test("FastMirror history belongs to its recorded filesystem", () => {
  const inventory = { ...pool.inventory, fastMirrors: [{ fsUuid: "fm" }],
    folders: [{ id: "folder", area: "fm", name: "work", history: [{name:"saved",createdAt:100}] }] };
  const read = () => status({ ...data, pools: [{ ...pool, inventory }] }).pools[0].inventory;
  assert.equal(read().folders[0].history[0].name,"saved");
  inventory.folders[0].area = "foreign";
  assert.ok(!read());
});

test("FastMirror folders use their mount status even outside the area list", () => {
  const inventory = { areas: [], fastMirrors: [{ fsUuid: "projects" }] };
  const label = "ui-smart-pool-fast-mirror";
  assert.deepEqual(folderLayout(inventory, "projects"), { label, readable: false });
  for (const mounted of [true, false]) {
    inventory.fastMirrorStatus = [{ fsUuid: "other", mounted: !mounted }, { fsUuid: "projects", mounted }];
    assert.deepEqual(folderLayout(inventory, "projects"), { label, readable: mounted });
  }
});

test("mixed disk preview uses the common depth and mirrors the larger pair", () => {
  const tb = 1e12, member = 3725 * 2 ** 30;
  const plan = protectedSlices([8, 4, 8, 4].map(n => n * tb));
  assert.deepEqual(plan.tiers, [{width: 4, depth: 4 * tb}, {width: 2, depth: 4 * tb}]);
  assert.equal(plan.paired, 12 * tb);
  assert.equal(plan.parity, 3 * member + 4 * tb);
  assert.equal(plan.unusedByParity, 4 * (4 * tb - member));
  assert.equal(plan.unmatched, 0);
});

test("adding 12 TB to four 4 TB disks separates rounding from the unmatched tail", () => {
  const tb = 1e12, member = 3725 * 2 ** 30;
  const plan = protectedSlices([4, 4, 4, 4, 12].map(n => n * tb));
  assert.equal(plan.paired, 10 * tb);
  assert.equal(plan.parity, 4 * member);
  assert.equal(plan.unusedByParity, 5 * (4 * tb - member));
  assert.equal(plan.unmatched, 8 * tb);
});

test("folder creation binds the reviewed area and name to the pool revision", () => {
  const params = { pool: pool.pool, area: "s", name: "family" };
  const op = operation("smart-folder-create", { revision, params });
  const check = () => review(op, { operation: op.operation, params }, pool, disks);
  assert.doesNotThrow(check);
  op.plan.params = { ...params, area: "other" };
  assert.throws(check);
  op.plan.params = params;
  op.plan.revision = { ...revision, generation: 9 };
  assert.throws(check);
});

test("a disk change names only folders stored on that disk", () => {
  const folders = ["s", "other", "parity"].map((area) => ({ id: area, name: area, area }));
  const paritySets = [{ fs_uuid: "parity", members: [{ member_guid: "a" }, { member_guid: "c" }] }];
  const p = { ...pool, inventory: { ...pool.inventory, folders, paritySets } };
  const names = (member) => affected(p, { member }).map((f) => f.name);
  assert.deepEqual(names("a"), ["s", "parity"]);
  assert.deepEqual(names("c"), ["parity"]);
  assert.deepEqual(names("unused"), []);
});

test("paused pools expose only the folder history for the selected revision", () => {
  const folders = [{ id: "one", name: "family", affected: true }];
  const paused = { ...pool, inventory: undefined, decision: { revision, folders } };
  assert.deepEqual(recoveryFolders(paused), folders);
  assert.equal(recoveryFolders({ ...paused, revision: { ...revision, generation: 9 } }), null);
  assert.equal(recoveryFolders(pool), null);
});

test("Parity texts follow failed and refilled disks", () => {
  const group = (...ids) => ({ members: ids.map((member_guid) => ({ member_guid })) });
  const set = (p, ...extra_tiers) => ({ home_id: "h", ...group("a", "b", "c", "d"), policy: { recipe: { p } }, extra_tiers });
  const at = (retired, groups, more) => ({
    retired: retired.map((records_guid) => ({ records_guid })),
    paritySetStatus: [{ homeId: "h", state: "ready", mounted: true, groups: groups.map((g) => (typeof g === "string" ? { missing: 1, filling: true } : { missing: g, filling: false })), ...more }],
  });
  const cases = [
    [set(1), at([], [0]), "one"],
    [set(1), at(["old"], [0]), "one"],
    [set(2), at([], [0]), "two"],
    [set(1, group("c", "d")), at([], [0, 0]), "groups"],
    [set(1, group("e", "f")), at(["e"], [0, 1]), "missing"],
    [set(1, group("e", "f")), at(["e", "f"], [0, null]), "lost"],
    [set(2), at(["a"], [1]), "missing"],
    [set(2), at(["a", "b"], [2]), "missing"],
    [set(1), at([], ["filling"]), "filling"],
    [set(2), at([], ["filling"]), "filling"],
    [set(1), at(["a"], ["filling"]), "filling"],
    [set(2), { ...at([], [0]), cacheAttachments: [{ homeId: "h" }], cacheStatus: [{ homeId: "h", mode: "writeBack" }] }, null],
    // Dropped by the server, and not recorded as lost yet.
    [set(1), at([], [1]), "missing"],
    // One recorded as lost while another is filled.
    [set(2), at(["a"], [2]), "missing"],
    // Nothing is promised while the server can't tell.
    [set(1), at([], [null]), null],
    [set(1), at([], [0], { state: "frozen" }), null],
    [set(1), { retired: [] }, null],
    [set(2), at(["a"], [null]), "missing"],
  ];
  for (const [parity, inventory, text] of cases) assert.equal(parityOutlook(inventory, parity), text && "smart-outlook-" + text);
});
test("only folders that can save without a disk promise it", () => {
  const i = {
    areas: [{ id: "plain", readable: true }],
    fastMirrors: [{ fsUuid: "m", homeId: "m" }],
    fastMirrorStatus: [{ fsUuid: "m", mounted: true }],
    paritySets: [{ fs_uuid: "one", home_id: "1", members: [], policy: { recipe: { p: 1 } } }, { fs_uuid: "two", home_id: "2", members: [], policy: { recipe: { p: 2 } } }],
    paritySetStatus: [{ homeId: "1", mounted: true }, { homeId: "2", mounted: true }],
  };
  const says = (area) => holdMessage({ area, editingHold: "diskMissing" }, i, t).includes("smart-hold-missing");
  assert.deepEqual(["m", "one", "two", "plain"].map(says), [false, true, false, true]);
  // A closed folder always says why, whatever else is known.
  i.paritySetStatus[0].mounted = false;
  const closed = () => holdMessage({ area: "one", editingHold: null }, i, (key) => key);
  assert.equal(closed(), "smart-hold-closed-unknown");
  for (const [missing, text] of [[1, "smart-hold-closed"], [2, "smart-hold-closed-parts"], [null, "smart-hold-closed-unknown"]]) {
    i.paritySetStatus[0].groups = [{ missing }];
    assert.equal(closed(), text);
  }
  assert.deepEqual(closedFolders({ recordState: "enrolled", inventory: { ...i, folders: [{ name: "a", area: "one" }, { name: "b", area: "two" }] } }), ["a"]);
  // A mirror that asks which copy to keep has its own box.
  Object.assign(i.fastMirrorStatus[0], { mounted: false, nextAction: "choose-copy", keepSides: ["ssd"] });
  assert.equal(holdMessage({ area: "m", name: "c", editingHold: "needsRepair" }, i, (key) => key), "smart-closed-title");
  assert.deepEqual(closedFolders({ recordState: "enrolled", inventory: { ...i, folders: [{ name: "c", area: "m" }] } }), []);
});
test("a problem box names every missing disk once", () => {
  const inventory = { ...pool.inventory, members: members.slice(0, 2), retired: [members[2]], disksMissing: ["Disk (duplicate)", "Gone (1)", "Back (2)"] };
  const back = { records_guid: "d", disk: { ...members[0].disk, model: "Back", serial: "2" } };
  const expected = [["a", "missing"], ["d", "returned"], ["c", "missing"]].map(([id, state]) => ({ expected: [...members, back].find((m) => m.records_guid === id), state }));
  assert.deepEqual(missingDisks({ ...pool, inventory, decision: { expected } }), { disks: [members[0].disk, members[2].disk], back: [back.disk], rest: ["Gone (1)"] });
  assert.deepEqual(missingDisks({ ...pool, inventory: { ...inventory, members: [], disksMissing: ["Disk (duplicate)"] } }), { disks: [members[2].disk], back: [], rest: [] });
  assert.deepEqual(missingDisks({ ...pool, job: {}, inventory }), { disks: [], back: [], rest: [] });
});
