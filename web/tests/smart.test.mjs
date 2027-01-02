import test from "node:test";
import assert from "node:assert/strict";
import { parityDiskStates, shutdownMayStall, startingGiB, filesOnDisks, affected, closedByRepair, closedFolders, holdMessage, recoveryFolders, folderLayout, sourceRefusal, review, same, status, protect, eligible, ready, interruption, resolved, writable, networkFoldersOpening, reviewedLossAccess } from "../src/lib/storage/smart.ts";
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
test("pool access waits for the live shares to open", () => {
  const account = { name: "jo", uid128: "jo-uid", sharePassword: true };
  const grant = { nameAtGrant: "jo", accountUid: "jo-uid", installationId: revision.installation, edit: true };
  const opening = (folder) => networkFoldersOpening({
    ...pool,
    inventory: { ...pool.inventory, folders: [folder] },
  }, [account]);
  assert.ok(opening({ grants: [grant], publication: [], editors: [] }));
  const withoutRoster = { ...pool, inventory: { ...pool.inventory, folders: [{ grants: [grant], publication: [] }] } };
  assert.ok(networkFoldersOpening(withoutRoster));
  assert.ok(!networkFoldersOpening(withoutRoster, []));
  assert.ok(opening({ grants: [grant], publication: [account.name], editors: [] }));
  assert.ok(!opening({ grants: [grant], publication: [account.name], editors: [account.name] }));
  assert.ok(!opening({ grants: [grant], publication: [], editingHold: "openFailed" }));
  assert.ok(!opening({ grants: [], publication: [] }));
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

test("a working disk of a Parity folder is replaced while it stays in use, unless the server gives a reason", () => {
  const paritySets = [{ fs_uuid: "f", members: [{ member_guid: "c" }] }];
  const replace = (why) => sourceRefusal("replace", { ...pool, inventory: { ...pool.inventory, paritySets, protectedReplace: { c: why } } }, "c", t);
  assert.equal(replace(""), "");
  assert.equal(replace("busy"), "smart-swap-no-busy");
  assert.match(replace("failing"), /^smart-swap-no-failing smart-refusal-parity-replace /);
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

test("paused pools expose only the folder history for the selected revision", () => {
  const folders = [{ id: "one", name: "family", affected: true }];
  const paused = { ...pool, inventory: undefined, decision: { revision, folders } };
  assert.deepEqual(recoveryFolders(paused), folders);
  assert.equal(recoveryFolders({ ...paused, revision: { ...revision, generation: 9 } }), null);
  assert.equal(recoveryFolders(pool), null);
});

test("a folder with a returned disk names the button that takes the disk back", () => {
  const i = { areas: [{ id: "a", readable: false }] };
  const folder = { area: "a", editingHold: "diskChanged" };
  const says = (decision) => holdMessage(folder, i, (key, args) => [key, args?.button].filter(Boolean).join(" "), { recovery: { action: "adjudicate" }, decision: { expected: [], ...decision } });
  assert.equal(says({ usableAgain: "disk" }), "smart-hold-returned smart-use-disk-again");
  assert.equal(says({ apart: true }), "smart-hold-returned smart-bring-together");
  i.areas[0].readable = true;
  assert.equal(says({ usableAgain: null }), "smart-hold-old-disk");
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
  i.paritySetStatus[0].mounted = false;
  const closed = () => holdMessage({ area: "one", editingHold: null }, i, (key) => key);
  assert.equal(closed(), "smart-hold-closed-unknown");
  for (const [missing, text] of [[1, "smart-hold-closed"], [2, "smart-hold-closed-parts"], [null, "smart-hold-closed-unknown"]]) {
    i.paritySetStatus[0].groups = [{ missing }];
    assert.equal(closed(), text);
  }
  assert.deepEqual(closedFolders({ recordState: "enrolled", inventory: { ...i, folders: [{ name: "a", area: "one" }, { name: "b", area: "two" }] } }), ["a"]);
  const repair = { recovery: { action: "repairing" }, rebuild: { folders: ["a"], closedForRepair: true }, inventory: { ...i, folders: [{ name: "a", area: "one" }] } };
  i.paritySetStatus[0].groups = [{ missing: 1 }];
  assert.equal(closedByRepair(repair, ["a"]), true);
  for (const trouble of [{ recovery: { action: "continue-repair" } }, { rebuild: { folders: ["a"], closedForRepair: true, broken: true } }, { rebuild: { folders: ["b"], closedForRepair: true } }, { findings: { damaged: 1 } }]) {
    assert.equal(closedByRepair({ ...repair, ...trouble }, ["a"]), false);
  }
  i.paritySetStatus[0].groups = [{ missing: 2 }];
  assert.equal(closedByRepair(repair, ["a"]), false);
  // A mirror that asks which copy to keep has its own box.
  Object.assign(i.fastMirrorStatus[0], { mounted: false, nextAction: "choose-copy", keepSides: ["ssd"] });
  assert.equal(holdMessage({ area: "m", name: "c", editingHold: "needsRepair" }, i, (key) => key), "smart-closed-title");
  assert.deepEqual(closedFolders({ recordState: "enrolled", inventory: { ...i, folders: [{ name: "c", area: "m" }] } }), []);

  const degraded = { homeId: "1", mounted: true, writable: false, unresolvedScrub: true, paused: "uncleanStop", groups: [{ missing: 1 }] };
  const photos = { name: "Photos", area: "one", editingHold: "reopening" };
  const inventory = {
    ...i,
    areas: [{ id: "plain", readable: true, writable: true }],
    folders: [photos, { name: "Music", area: "plain" }, { name: "Deleted", area: "two", retainedUntil: 100 }],
    paritySetStatus: [degraded],
  };
  assert.deepEqual(reviewedLossAccess(inventory), {
    allWritable: false, readOnly: [], awaitingParityReplacement: ["Photos"],
  });
  photos.editingHold = "unreadable";
  assert.deepEqual(reviewedLossAccess(inventory).awaitingParityReplacement, []);
  photos.editingHold = "reopening";
  degraded.unresolvedScrub = false;
  degraded.paused = null;
  assert.deepEqual(reviewedLossAccess(inventory), {
    allWritable: false, readOnly: ["Photos"], awaitingParityReplacement: [],
  });
  degraded.writable = true;
  photos.editingHold = null;
  assert.equal(reviewedLossAccess(inventory).allWritable, true);
});

test("two missing striped members require pair evidence", () => {
  const inventory = {
    bindings: [{ fs_uuid: "s", preset: "safe", legs: ["a", "b", "c", "d"], striped: { min_reader: 5 } }],
    retired: members.slice(0, 2),
    areas: [{ id: "s", readable: false, salvage: "unknown" }],
  };
  assert.equal(filesOnDisks(inventory, "s"), null);
  inventory.areas = [{ id: "s", readable: true, writable: false, salvage: "known" }];
  assert.equal(filesOnDisks(inventory, "s"), true);
  inventory.areas = [{ id: "s", readable: false, salvage: "unknown" }];
  inventory.missingPairs = { s: ["Disk A, Disk B"] };
  assert.equal(filesOnDisks(inventory, "s"), false);
});

test("the starting size fits the smallest disk after copies and reserves", () => {
  const gib = 2 ** 30;
  assert.equal(startingGiB("safe", [32 * gib, 128 * gib], true), 15);
  assert.equal(startingGiB("fast", [16 * gib], true), 0);
  assert.equal(startingGiB("superSafe", Array(3).fill(32 * gib), false), 31);
});

test("the power warning follows the missing copies even during a repair", () => {
  const inventory = {
    folders: [{ area: "p" }],
    paritySets: [{ fs_uuid: "p", home_id: "h", members: members.map((m) => ({ member_guid: m.records_guid })) }],
    paritySetStatus: [{ homeId: "h", groups: [{ missing: 1, filling: true }] }],
  };
  assert.equal(shutdownMayStall({ inventory }), false);
  const decision = { waiting: { for: "onlyCopy" }, expected: [{ state: "missing" }] };
  assert.equal(shutdownMayStall({ inventory, decision }), true);
  inventory.paritySetStatus[0].groups[0].missing = 2;
  assert.equal(shutdownMayStall({ inventory }), true);
});

test("closed Parity folders show only the disk states proved for this area and revision", () => {
  const group = (...ids) => ({ members: ids.map(member_guid => ({ member_guid })) });
  const inventory = { members, paritySets: [{ fs_uuid: "home", ...group("a", "b"), extra_tiers: [group("c", "a")] }] };
  const expected = members.map((expected, i) => ({ expected, state: ["current", "returned", "missing"][i] }));
  const decision = { revision, expected, verified: ["a"] };
  const p = { inventory, revision, decision, returned: { b: "different" }, behindAreas: { b: ["other"] } };
  const states = () => parityDiskStates(p, "home").map(m => m.status);
  assert.deepEqual(states(), ["current", "unknown", "missing"]);
  p.behindAreas.b.push("home");
  expected[2].state = "corrupt";
  assert.deepEqual(states(), ["current", "behind", "unreadable"]);
  inventory.disksMissing = ["Disk (duplicate)"];
  assert.deepEqual(states(), ["unknown", "behind", "unreadable"]);
  p.revision = { ...revision, generation: 9 };
  assert.deepEqual(states(), ["unknown", "unknown", "unknown"]);
});
