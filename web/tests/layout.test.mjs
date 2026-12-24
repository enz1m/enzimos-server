import test from "node:test";
import assert from "node:assert/strict";
import {
  buildLayoutPolicy,
  buildRecoveryBanners,
  computeLocalPreview,
  jobKindKey,
  formatParityShare,
  policiesEqual,
  presetFromPolicy,
} from "../src/lib/storage/layout.ts";

const BUDGET = {
  defaultJournalMib: 8,
  maxTotalSlices: 20,
  reservedForRecovery: 4,
  sellableSlices: 16,
  slicesInUse: 3,
  slicesPreparing: 0,
  slicesAvailable: 13,
  dedicatedHomesUsed: 1,
  dedicatedHomesMax: 16,
  estimatedRamMib: 32,
  ramBudgetMib: 300,
};

const DISKS = [
  {
    memberGuid: "00000000-0000-4000-8000-000000000001",
    model: "WDC WD80EFZZ",
    serial: "S1",
    sizeBytes: 8e12,
    allocatableBytes: 7.5e12,
    media: "hdd",
    seqReadMbS: 200,
    seqWriteMbS: 170,
    freeExtents: 1_788_139,
  },
  {
    memberGuid: "00000000-0000-4000-8000-000000000002",
    model: "WDC WD80EFZZ",
    serial: "S2",
    sizeBytes: 8e12,
    allocatableBytes: 7.5e12,
    media: "hdd",
    seqReadMbS: 200,
    seqWriteMbS: 170,
    freeExtents: 1_788_139,
  },
  {
    memberGuid: "00000000-0000-4000-8000-000000000003",
    model: "WDC WD80EFZZ",
    serial: "S3",
    sizeBytes: 8e12,
    allocatableBytes: 7.5e12,
    media: "hdd",
    seqReadMbS: 200,
    seqWriteMbS: 170,
    freeExtents: 1_788_139,
  },
  {
    memberGuid: "00000000-0000-4000-8000-000000000004",
    model: "Samsung 990 PRO",
    serial: "NV1",
    sizeBytes: 2e12,
    allocatableBytes: 1.9e12,
    media: "ssd",
    seqReadMbS: 3200,
    seqWriteMbS: 2400,
    freeExtents: 452_995,
  },
];

test("distributed parity refuses fewer than 3 disks and succeeds with 3+ disks", () => {
  const policy2 = buildLayoutPolicy({
    preset: "safe",
    useParity: true,
    scopeMode: "exact",
    selectedMembers: [DISKS[0].memberGuid, DISKS[1].memberGuid],
    diskRoles: {},
    disks: DISKS,
  });
  const p2 = computeLocalPreview({ disks: DISKS, policy: policy2, budget: BUDGET });
  assert.equal(p2.valid, false);
  assert.equal(p2.failuresTolerated, 0);
  assert.ok(p2.refusals.some((r) => r.code === "insufficient-disks"));

  const policy3 = buildLayoutPolicy({
    preset: "safe",
    useParity: true,
    scopeMode: "exact",
    selectedMembers: [DISKS[0].memberGuid, DISKS[1].memberGuid, DISKS[2].memberGuid],
    diskRoles: {},
    disks: DISKS,
  });
  const p3 = computeLocalPreview({ disks: DISKS, policy: policy3, budget: BUDGET });
  assert.equal(p3.valid, true);
  assert.equal(p3.failuresTolerated, 1);
  assert.equal(formatParityShare(1, 3), "1 disk's worth of distributed parity spread across 3 disks");
});

test("Blocker 5 & Design #2: 2 disks on Super safe refuses with 0 failures tolerated and actionable message", () => {
  const policy = buildLayoutPolicy({
    preset: "superSafe",
    useParity: false,
    scopeMode: "exact",
    selectedMembers: [DISKS[0].memberGuid, DISKS[1].memberGuid],
    diskRoles: {},
    disks: DISKS,
  });
  const res = computeLocalPreview({ disks: DISKS, policy, budget: BUDGET });
  assert.equal(res.valid, false);
  assert.equal(res.failuresTolerated, 0);
  assert.match(res.failureSummary, /Choose 1 more disk to survive 2 disk failures/);
});

test("Blocker 5: uneven disk sizes [1 TB, 9 TB] compute truthful mirrored and striped capacity", () => {
  const uneven = [
    { ...DISKS[0], allocatableBytes: 1e12 },
    { ...DISKS[1], allocatableBytes: 9e12 },
  ];
  const safe = buildLayoutPolicy({
    preset: "safe",
    useParity: false,
    scopeMode: "auto",
    selectedMembers: [],
    diskRoles: {},
    disks: uneven,
  });
  const safeRes = computeLocalPreview({ disks: uneven, policy: safe, budget: BUDGET });
  assert.equal(safeRes.usableBytes, 1e12);

  const fast = buildLayoutPolicy({
    preset: "fast",
    useParity: false,
    scopeMode: "auto",
    selectedMembers: [],
    diskRoles: {},
    disks: uneven,
  });
  const fastRes = computeLocalPreview({ disks: uneven, policy: fast, budget: BUDGET });
  assert.equal(fastRes.usableBytes, 2e12);

  // 3-copy water-filling: [1 TB, 9 TB, 9 TB] with n=3 yields 1 TB, not 5 TB.
  const uneven3 = [
    { ...DISKS[0], allocatableBytes: 1e12 },
    { ...DISKS[1], allocatableBytes: 9e12 },
    { ...DISKS[2], allocatableBytes: 9e12 },
  ];
  const superSafe = buildLayoutPolicy({
    preset: "superSafe",
    useParity: false,
    scopeMode: "auto",
    selectedMembers: [],
    diskRoles: {},
    disks: uneven3,
  });
  const ssRes = computeLocalPreview({ disks: uneven3, policy: superSafe, budget: BUDGET });
  assert.equal(ssRes.usableBytes, 1e12);
});

test("Design #1: unchanged folder proposes no change and presetFromPolicy round-trips", () => {
  const curPolicy = {
    recipe: { kind: "copies", n: 2 },
    scope: { mode: "exact", members: [DISKS[0].memberGuid, DISKS[1].memberGuid] },
    media: "any",
    cache: null,
  };
  assert.deepEqual(presetFromPolicy(curPolicy), { preset: "safe", useParity: false });
  assert.equal(policiesEqual(curPolicy, { ...curPolicy }), true);
  const res = computeLocalPreview({
    disks: DISKS,
    policy: curPolicy,
    budget: BUDGET,
    currentFolder: {
      policy: curPolicy,
      participatingMembers: [DISKS[0].memberGuid, DISKS[1].memberGuid],
      sharedWithSiblings: false,
      usedBytes: null,
      smbEditingActive: true,
    },
  });
  assert.equal(res.change, null);
});

test("recovery banners lead with file access, include affected folders, and map internal job kinds", () => {
  assert.equal(jobKindKey("smart-folder-device-change"), "smart-job-folder-device-change");
  const banners = buildRecoveryBanners({
    t: (key) => key,
    quarantinedReason: "forced test fault",
    paritySets: [
      { homeId: "h1", state: "frozen", mounted: true, writable: false, nextAction: null, folders: ["archives"] },
      { homeId: "h2", state: "dirtyDegraded", mounted: false, writable: false, nextAction: null, folders: ["backups"] },
      { homeId: "h3", state: "ready", mounted: true, writable: false, unresolvedScrub: true, paused: "uncleanStop", nextAction: null },
      { homeId: "h4", state: "ready", mounted: false, writable: false, unresolvedScrub: true, paused: "fault", nextAction: null },
      { homeId: "h5", state: "ready", mounted: true, writable: false, unresolvedScrub: true, paused: "uncleanStop", heldOpen: true, nextAction: null, folders: ["photos"] },
    ],
  });
  assert.equal(banners.length, 5);
  const held = banners.find((b) => b.homeId === "h5");
  assert.equal(held.body, "smart-parity-paused-held");
  assert.equal(held.actionKind, undefined);
  assert.ok(banners.some((b) => b.title === "smart-paused-title" && b.detail === "forced test fault"));
  assert.ok(banners.some((b) => b.title === "smart-parity-stopped" && b.affectedFolders?.includes("archives")));
  assert.ok(banners.some((b) => b.title === "smart-parity-offline-title" && b.body === "smart-parity-offline-body"));
  const check = banners.find((b) => b.homeId === "h3");
  assert.equal(check.actionKind, "parity-check");
  assert.match(check.body, /paused-uncleanStop/);
});
