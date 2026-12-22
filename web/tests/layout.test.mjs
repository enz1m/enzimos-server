import test from "node:test";
import assert from "node:assert/strict";
import {
  LAYOUT_PRESETS,
  availableRolesForMedia,
  buildLayoutPolicy,
  buildRecoveryBanners,
  computeLocalPreview,
  formatJobKind,
  parityFolderAllocation,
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

test("presets are Unsafe/Safe/Super safe/Fast/Super fast/Custom and never include Space saver", () => {
  const labels = LAYOUT_PRESETS.map((p) => p.label);
  assert.deepEqual(labels, ["Unsafe", "Safe", "Super safe", "Fast", "Super fast", "Custom"]);
  for (const p of LAYOUT_PRESETS) {
    assert.ok(!p.label.toLowerCase().includes("space saver"));
    assert.ok(!p.tagline.toLowerCase().includes("space saver"));
  }
});

test("custom per-disk roles never include a dedicated parity disk", () => {
  assert.deepEqual(availableRolesForMedia("hdd"), ["data", "excluded"]);
  assert.deepEqual(availableRolesForMedia("ssd"), ["data", "cache", "fastMirror", "excluded"]);
  assert.ok(!availableRolesForMedia("hdd").includes("parity"));
  assert.ok(!availableRolesForMedia("ssd").includes("parity"));
});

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

test("Fast mirror needs mixed media and write-back needs mirrored cache", () => {
  // 1. Super fast on mixed media (3 HDD + 1 SSD) is valid and survives 1 disk failure
  const fastMirror = buildLayoutPolicy({
    preset: "superFast",
    useParity: false,
    scopeMode: "auto",
    selectedMembers: [],
    diskRoles: {},
    disks: DISKS,
  });
  assert.equal(fastMirror.recipe.kind, "fastMirror");
  const fmRes = computeLocalPreview({ disks: DISKS, policy: fastMirror, budget: BUDGET });
  assert.equal(fmRes.valid, true);
  assert.equal(fmRes.failuresTolerated, 1);

  // 2. Super fast on all-SSD pool is unavailable (never silently remapped)
  const allSsd = [
    { ...DISKS[3], memberGuid: "00000000-0000-4000-8000-000000000011" },
    { ...DISKS[3], memberGuid: "00000000-0000-4000-8000-000000000012" },
  ];
  const fmAllSsd = computeLocalPreview({ disks: allSsd, policy: fastMirror, budget: BUDGET });
  assert.equal(fmAllSsd.valid, false);
  assert.equal(fmAllSsd.failuresTolerated, 0);
  assert.ok(fmAllSsd.refusals.some((r) => r.code === "super-fast-requires-mixed-media"));

  // 3. WriteThrough cache on 2-copy btrfs is refused (cache-requires-single-origin)
  const cacheOnCopies = buildLayoutPolicy({
    preset: "custom",
    useParity: false,
    scopeMode: "exact",
    selectedMembers: [],
    diskRoles: {
      [DISKS[0].memberGuid]: "data",
      [DISKS[1].memberGuid]: "data",
      [DISKS[2].memberGuid]: "excluded",
      [DISKS[3].memberGuid]: "cache",
    },
    disks: DISKS,
  });
  assert.deepEqual(cacheOnCopies.cache, { members: [DISKS[3].memberGuid], mode: "writeThrough" });
  const cacheCopiesRes = computeLocalPreview({ disks: DISKS, policy: cacheOnCopies, budget: BUDGET });
  assert.equal(cacheCopiesRes.valid, false);
  assert.ok(cacheCopiesRes.refusals.some((r) => r.code === "cache-requires-single-origin"));

  const cacheOnParity = buildLayoutPolicy({
    preset: "custom",
    useParity: true,
    scopeMode: "exact",
    selectedMembers: [],
    diskRoles: {
      [DISKS[0].memberGuid]: "data",
      [DISKS[1].memberGuid]: "data",
      [DISKS[2].memberGuid]: "data",
      [DISKS[3].memberGuid]: "cache",
    },
    disks: DISKS,
  });
  const cacheParityRes = computeLocalPreview({ disks: DISKS, policy: cacheOnParity, budget: BUDGET });
  assert.equal(cacheParityRes.valid, true);
  assert.deepEqual(cacheOnParity.cache, { members: [DISKS[3].memberGuid], mode: "writeThrough" });

  const wbPolicy = { ...cacheOnParity, cache: { ...cacheOnParity.cache, mode: "writeBack" } };
  const wbRes = computeLocalPreview({ disks: DISKS, policy: wbPolicy, budget: BUDGET });
  assert.equal(wbRes.valid, false);
  assert.ok(wbRes.refusals.some((r) => r.code === "writeback-requires-mirrored-ssd"));
  const second = { ...DISKS[3], memberGuid: "00000000-0000-4000-8000-000000000012", serial: "NV2" };
  const mirrored = { ...wbPolicy, cache: { ...wbPolicy.cache, members: [DISKS[3].memberGuid, second.memberGuid] } };
  assert.equal(computeLocalPreview({ disks: [...DISKS, second], policy: mirrored, budget: BUDGET }).valid, true);
});

test("Design #8: single-disk Unsafe in Auto mode uses 1 disk, not all disks", () => {
  const unsafe = buildLayoutPolicy({
    preset: "unsafe",
    useParity: false,
    scopeMode: "auto",
    selectedMembers: [],
    diskRoles: {},
    disks: DISKS,
  });
  const res = computeLocalPreview({ disks: DISKS, policy: unsafe, budget: BUDGET });
  assert.equal(res.valid, true);
  assert.equal(res.participatingMembers.length, 1);
  assert.equal(res.failuresTolerated, 0);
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

test("uncalibrated disks report unknown speed and pending allocations mark capacity approximate", () => {
  const uncalibrated = DISKS.slice(0, 2).map((d) => ({ ...d, seqReadMbS: null, seqWriteMbS: null, freeExtents: null }));
  const policy = buildLayoutPolicy({
    preset: "safe",
    useParity: false,
    scopeMode: "auto",
    selectedMembers: [],
    diskRoles: {},
    disks: uncalibrated,
  });
  const res = computeLocalPreview({ disks: uncalibrated, policy, budget: BUDGET, hasPendingAllocations: true });
  assert.equal(res.speedEstimate.calibrated, false);
  assert.equal(res.speedEstimate.singleStreamReadMbS, null);
  assert.equal(res.capacityApproximate, true);
});

test("change layout preview reports before/after bytes, ETA, online/offline mode, and continued SMB editing", () => {
  const current = {
    policy: {
      recipe: { kind: "copies", n: 2 },
      scope: { mode: "exact", members: [DISKS[0].memberGuid, DISKS[1].memberGuid] },
      media: "any",
      cache: null,
    },
    participatingMembers: [DISKS[0].memberGuid, DISKS[1].memberGuid],
    sharedWithSiblings: false,
    usedBytes: 500_000_000_000,
    smbEditingActive: true,
  };
  const target = buildLayoutPolicy({
    preset: "safe",
    useParity: false,
    scopeMode: "exact",
    selectedMembers: [DISKS[0].memberGuid, DISKS[1].memberGuid, DISKS[2].memberGuid],
    diskRoles: {},
    disks: DISKS,
  });
  const res = computeLocalPreview({ disks: DISKS, policy: target, budget: BUDGET, currentFolder: current });
  assert.ok(res.change);
  assert.equal(res.change.mode, "online");
  assert.equal(res.change.smbEditingSupported, true);
  assert.equal(res.change.smbEditingBecomesReadonly, false);
  assert.equal(res.change.beforePerDiskBytes.length, 2);
  assert.equal(res.allocationPerTb.length, 3);
  assert.ok(res.change.estimatedSeconds && res.change.estimatedSeconds > 0);

  const noEditors = { ...current, smbEditingActive: false };
  const targetSuperSafe = buildLayoutPolicy({
    preset: "superSafe",
    useParity: false,
    scopeMode: "exact",
    selectedMembers: [DISKS[0].memberGuid, DISKS[1].memberGuid, DISKS[2].memberGuid],
    diskRoles: {},
    disks: DISKS,
  });
  const ssNoEd = computeLocalPreview({ disks: DISKS, policy: targetSuperSafe, budget: BUDGET, currentFolder: noEditors });
  assert.ok(ssNoEd.change);
  assert.equal(ssNoEd.change.smbEditingSupported, true);
  assert.equal(ssNoEd.change.smbEditingBecomesReadonly, false);

  // Final Blocker 3: online disk removal must not promise immediate free space when cleanup can be deferred.
  const current3 = {
    ...current,
    policy: {
      recipe: { kind: "copies", n: 2 },
      scope: { mode: "exact", members: [DISKS[0].memberGuid, DISKS[1].memberGuid, DISKS[2].memberGuid] },
      media: "any",
      cache: null,
    },
    participatingMembers: [DISKS[0].memberGuid, DISKS[1].memberGuid, DISKS[2].memberGuid],
  };
  const shrink2 = buildLayoutPolicy({
    preset: "safe",
    useParity: false,
    scopeMode: "exact",
    selectedMembers: [DISKS[0].memberGuid, DISKS[1].memberGuid],
    diskRoles: {},
    disks: DISKS,
  });
  const shrinkRes = computeLocalPreview({ disks: DISKS, policy: shrink2, budget: BUDGET, currentFolder: current3 });
  assert.ok(shrinkRes.change);
  assert.equal(shrinkRes.change.vgExtentsReleasedImmediately, false);
  assert.match(shrinkRes.change.releaseNote, /after post-move cleanup/);
});

test("recovery banners lead with file access, include affected folders, and map internal job kinds", () => {
  assert.equal(formatJobKind("smart-folder-device-change"), "Moving folder files");
  const banners = buildRecoveryBanners({
    t: (key) => key,
    quarantinedReason: "forced test fault",
    paritySets: [
      { homeId: "h1", state: "frozen", mounted: true, writable: false, nextAction: null, folders: ["archives"] },
      { homeId: "h2", state: "dirtyDegraded", mounted: false, writable: false, nextAction: null, folders: ["backups"] },
      { homeId: "h3", state: "ready", mounted: true, writable: false, unresolvedScrub: true, paused: "uncleanStop", nextAction: null },
    ],
  });
  assert.equal(banners.length, 4);
  assert.ok(banners.some((b) => b.title.includes("Pool paused") && b.detail === "forced test fault"));
  assert.ok(banners.some((b) => b.title.includes("frozen") && b.affectedFolders?.includes("archives")));
  assert.ok(banners.some((b) => b.title.includes("offline pending recovery") && b.body.includes("cannot be opened")));
  const check = banners.find((b) => b.homeId === "h3");
  assert.equal(check.actionKind, "parity-check");
  assert.match(check.body, /paused-uncleanStop/);
});

test("parity defaults to the free depth and can use space beyond an older set", () => {
  const available = 3671 * 2 ** 30;
  assert.deepEqual(parityFolderAllocation(false, true, available, available), { useAvailable: true });
  assert.deepEqual(parityFolderAllocation(true, true, available, null), { useAvailable: true });
  assert.deepEqual(parityFolderAllocation(true, false, available, null), {});
  assert.deepEqual(parityFolderAllocation(true, true, 0, null), {});
  assert.deepEqual(parityFolderAllocation(false, false, available, 2 ** 40), { memberBytes: 2 ** 40 });
  assert.equal(parityFolderAllocation(false, true, 0, null), null);
});
