import test from "node:test";
import assert from "node:assert/strict";
import {
  buildLayoutPolicy,
  buildRecoveryBanners,
  computeLocalPreview,
  formatParityShare,
  suggestedSizeGib,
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
  ...[1, 2, 3].map((id) => ({
    memberGuid: `00000000-0000-4000-8000-00000000000${id}`,
    model: "Disk", serial: `S${id}`, sizeBytes: 8e12, allocatableBytes: 7.5e12,
    media: "hdd", seqReadMbS: 200, seqWriteMbS: 170, freeExtents: 1_788_139,
  })),
  {
    memberGuid: "00000000-0000-4000-8000-000000000004",
    model: "SSD",
    serial: "NV1",
    sizeBytes: 2e12,
    allocatableBytes: 1.9e12,
    media: "ssd",
    seqReadMbS: 3200,
    seqWriteMbS: 2400,
    freeExtents: 452_995,
  },
];

test("disk minima depend on protection and parity", () => {
  for (const [preset, useParity, count, valid] of [
    ["safe", true, 2, false], ["safe", true, 3, true], ["superSafe", false, 2, false],
  ]) {
    const policy = buildLayoutPolicy({
      preset, useParity, scopeMode: "exact", selectedMembers: DISKS.slice(0, count).map(d => d.memberGuid),
      diskRoles: {}, disks: DISKS,
    });
    const preview = computeLocalPreview({ disks: DISKS, policy, budget: BUDGET });
    assert.equal(preview.valid, valid);
    assert.equal(preview.failuresTolerated, valid ? 1 : 0);
    if (!valid && useParity) assert.ok(preview.refusals.some(r => r.code === "insufficient-disks"));
    if (!useParity) assert.match(preview.failureSummary, /Choose 1 more disk to survive 2 disk failures/);
  }
  assert.equal(formatParityShare(1, 3), "1 disk's worth of distributed parity spread across 3 disks");
});

test("a short restart check needs no manual disk check", () => {
  const set = { state: "ready", mounted: true, unresolvedScrub: true, paused: "uncleanStop" };
  const banner = (props) => buildRecoveryBanners({ t: (key) => key, paritySets: [{ ...set, ...props }] })[0];
  const automatic = banner({ shortRecovery: true });
  assert.equal(automatic.tone, "info");
  assert.equal(automatic.actionKind, undefined);
  assert.equal(banner({ shortRecovery: false }).actionKind, "parity-check");
  assert.equal(banner({ shortRecovery: true, heldOpen: true }).tone, "warning");
});

test("a new folder on one disk leaves room for a second one", () => {
  assert.equal(suggestedSizeGib(3632 * 2 ** 30), 1800);
  assert.equal(suggestedSizeGib(37 * 2 ** 30), 18);
  assert.equal(suggestedSizeGib(2 ** 30), 1);
  assert.equal(suggestedSizeGib(60 * 2 ** 40), 16384);
});
