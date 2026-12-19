import test from "node:test";
import assert from "node:assert/strict";
import {
  LAYOUT_PRESETS,
  availableRolesForMedia,
  buildLayoutPolicy,
  buildRecoveryBanners,
  computeLocalPreview,
  formatEta,
  formatMappingCap,
  formatParityShare,
} from "../src/lib/storage/layout.ts";

const budget = {
  defaultJournalMib: 8,
  maxTotalSlices: 20,
  reservedForRecovery: 4,
  sellableSlices: 16,
  slicesInUse: 3,
  slicesPreparing: 0,
  slicesAvailable: 13,
  dedicatedHomesUsed: 1,
  dedicatedHomesMax: 16,
  estimatedRamMib: 52,
  ramBudgetMib: 300,
};

const hdd = (n, calibrated = false, freeExtents = null) => ({
  memberGuid: `00000000-0000-4000-8000-00000000000${n}`,
  model: `WDC WD80EFZZ-${n}`,
  serial: `WCP${n}`,
  sizeBytes: 8e12,
  allocatableBytes: 6e12,
  media: "hdd",
  seqReadMbS: calibrated ? 180 : null,
  seqWriteMbS: calibrated ? 150 : null,
  freeExtents,
});

const ssd = (n, calibrated = false) => ({
  memberGuid: `10000000-0000-4000-8000-00000000000${n}`,
  model: `Samsung NVMe SSD-${n}`,
  serial: `SSD${n}`,
  sizeBytes: 2e12,
  allocatableBytes: 1.8e12,
  media: "ssd",
  seqReadMbS: calibrated ? 1200 : null,
  seqWriteMbS: calibrated ? 900 : null,
  freeExtents: 400000,
});

test("presets are Unsafe/Safe/Super safe/Fast/Super fast/Custom and never include Space saver", () => {
  assert.deepEqual(
    LAYOUT_PRESETS.map((p) => p.label),
    ["Unsafe", "Safe", "Super safe", "Fast", "Super fast", "Custom"],
  );
  assert.ok(LAYOUT_PRESETS.every((p) => !/space\s*saver/i.test(p.label + " " + p.tagline)));
});

test("custom per-disk roles never include a dedicated parity disk", () => {
  assert.deepEqual(availableRolesForMedia("hdd"), ["data", "excluded"]);
  assert.deepEqual(availableRolesForMedia("ssd"), ["data", "cache", "fastMirror", "excluded"]);
  assert.equal(formatParityShare(1, 4), "1 disk's worth of distributed parity across 4 disks");
});

test("distributed parity refuses fewer than 3 disks and succeeds with 3+ disks", () => {
  const twoDisks = [hdd(1), hdd(2)];
  const p2 = buildLayoutPolicy({
    preset: "safe",
    useParity: true,
    scopeMode: "auto",
    selectedMembers: [],
    diskRoles: {},
    disks: twoDisks,
  });
  const res2 = computeLocalPreview({ disks: twoDisks, policy: p2, budget });
  assert.equal(res2.valid, false);
  assert.ok(res2.refusals.some((r) => /at least 3 disks/i.test(r.message)));

  const fourDisks = [hdd(1, true, 1500000), hdd(2, true, 1500000), hdd(3, true, 1500000), hdd(4, true, 1500000)];
  const p4 = buildLayoutPolicy({
    preset: "safe",
    useParity: true,
    scopeMode: "auto",
    selectedMembers: [],
    diskRoles: {},
    disks: fourDisks,
  });
  const res4 = computeLocalPreview({ disks: fourDisks, policy: p4, budget });
  assert.equal(res4.valid, true);
  assert.equal(res4.failuresTolerated, 1);
  assert.equal(res4.capacityApproximate, false);
  assert.equal(res4.speedEstimate.calibrated, true);
  assert.match(res4.failureSummary, /1 disk's worth of distributed parity across 4 disks/);
  assert.match(formatMappingCap(budget), /Up to 16 protected slices on this server/);
});

test("uncalibrated disks report unknown speed and pending allocations mark capacity approximate", () => {
  const disks = [hdd(1, false, null), hdd(2, false, null), hdd(3, false, null)];
  const policy = buildLayoutPolicy({
    preset: "safe",
    useParity: false,
    scopeMode: "auto",
    selectedMembers: [],
    diskRoles: {},
    disks,
  });
  const prev = computeLocalPreview({ disks, policy, budget, hasPendingAllocations: true });
  assert.equal(prev.speedEstimate.calibrated, false);
  assert.equal(prev.speedEstimate.singleStreamReadMbS, null);
  assert.equal(prev.capacityApproximate, true);
  assert.equal(formatEta(null), "Unknown until disks are calibrated");
});

test("change layout preview reports before/after bytes, ETA, online/offline mode, and SMB read-only notice", () => {
  const disks = [hdd(1, true, 1500000), hdd(2, true, 1500000), hdd(3, true, 1500000)];
  const target = buildLayoutPolicy({
    preset: "safe",
    useParity: false,
    scopeMode: "exact",
    selectedMembers: [disks[0].memberGuid, disks[1].memberGuid, disks[2].memberGuid],
    diskRoles: {},
    disks,
  });
  const res = computeLocalPreview({
    disks,
    policy: target,
    budget,
    currentFolder: {
      policy: {
        recipe: { kind: "copies", n: 2 },
        scope: { mode: "exact", members: [disks[0].memberGuid, disks[1].memberGuid] },
        media: "any",
        cache: null,
      },
      participatingMembers: [disks[0].memberGuid, disks[1].memberGuid],
      sharedWithSiblings: false,
      usedBytes: 300_000_000_000,
      smbEditingActive: true,
    },
  });
  assert.ok(res.change);
  assert.equal(res.change.mode, "online");
  assert.equal(res.change.beforePerDiskBytes.length, 2);
  assert.equal(res.allocationPerTb.length, 3);
  assert.equal(res.change.smbEditingBecomesReadonly, true);
  assert.ok((res.change.estimatedSeconds ?? 0) > 0);
});

test("recovery banners produce plain-language messages for frozen, quarantined, dirtyDegraded, and unresolvedScrub", () => {
  const banners = buildRecoveryBanners({
    quarantinedReason: "corrupt parity-create-job",
    parityQuarantinedReason: "host cap exceeded",
    paritySets: [
      { homeId: "h1", state: "frozen", mounted: true, writable: false, nextAction: "inspect-frozen-parity-set" },
      { homeId: "h2", state: "dirtyDegraded", mounted: false, writable: false, nextAction: "rescue-or-owner-rebuild" },
      { homeId: "h3", state: "ready", mounted: true, writable: false, unresolvedScrub: true, nextAction: "complete-parity-scrub" },
    ],
  });
  assert.equal(banners.length, 5);
  assert.match(banners[0].title, /quarantined/i);
  assert.match(banners[2].title, /frozen/i);
  assert.match(banners[3].title, /offline pending recovery/i);
  assert.equal(banners[3].actionKind, "maintenance");
  assert.match(banners[4].title, /integrity check required/i);
  assert.equal(banners[4].actionKind, "scrub");
});

test("custom SSD roles support cache and fastMirror", () => {
  const disks = [hdd(1, true), hdd(2, true), ssd(1, true)];
  const policy = buildLayoutPolicy({
    preset: "custom",
    useParity: false,
    scopeMode: "exact",
    selectedMembers: [],
    diskRoles: {
      [disks[0].memberGuid]: "data",
      [disks[1].memberGuid]: "data",
      [disks[2].memberGuid]: "cache",
    },
    disks,
  });
  assert.deepEqual(policy.cache, { members: [disks[2].memberGuid], mode: "readCache" });
});
