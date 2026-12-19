// Fixed dashboard fixtures, selected only by demo.html. Never send an
// operation or a recovery kit from a demo to a privileged provider.
import { storage } from "./demo-storage";
import type { Member, Pool, Status } from "./lib/storage/smart";
import type { StorageDisk } from "./lib/api/generated/StorageDisk";
const pool = "a".repeat(32);
const revision = { pool, installation: "b".repeat(32), digest: "74ea".repeat(16), generation: 12, txid: "1".repeat(32) };
const area = "ec51c347-4878-4417-8150-266a91819fe7";
const fast = "87a9f82b-dbcf-4e8d-aafb-ffd707347d0c";
const slot = (n: number) => "00000000-0000-4000-8000-00000000000" + n;
function member(n: number): Member {
  const serial = ["", "WCP18T72", "WCP18T83", "WCP18T94", "WCP18T95", "S64GNX0T1001"][n];
  const isSsd = n === 5;
  return {
    records_guid: slot(n),
    disk: {
      id: (isSsd ? "nvme-eui." : "wwn-50014ee2") + serial,
      model: isSsd ? "Samsung SSD 990 PRO 2TB" : "WDC WD80EFZZ",
      sizeBytes: isSsd ? 2e12 : 8e12,
      serial,
      byId: "/dev/disk/by-id/" + (isSsd ? "nvme-eui." : "wwn-50014ee2") + serial,
    },
  };
}
const all = [member(1), member(2), member(3)];
const mb2All = [member(1), member(2), member(3), member(4), member(5)];
const sample = (d: StorageDisk, n: number) => ({
  records_guid: slot(n),
  disk: { id: d.disk.id, model: d.disk.model, serial: d.disk.serial, sizeBytes: d.disk.sizeBytes, byId: d.byId },
});
export function fixtureStorage() {
  const mode = new URLSearchParams(location.search).get("smart");
  const isMb2 = mode === "mb2" || mode === "mb2-recovery";
  const physical = isMb2 ? mb2All : mode === "mixed" ? all.slice(0, 2) : mode === "repair" ? [all[0], member(4)] : all;
  const disks = physical.map(({ disk: d }, n): StorageDisk => {
    const isSsd = d.id.startsWith("nvme-");
    return {
      byId: d.byId,
      identityShared: false,
      role: { kind: "inUse", reason: "Smart pool · photos" },
      disk: {
        ...d,
        rotational: !isSsd,
        transport: isSsd ? "nvme" : "sata",
        name: isSsd ? "nvme1n1" : "sdk" + n,
        health: "good",
        healthNotes: [],
        asleep: false,
      },
    };
  });
  return {
    ...storage,
    disks: [
      ...storage.disks.map((d) =>
        mode === "duplicate" && d.role.kind === "empty"
          ? { ...d, disk: { ...d.disk, serial: "NAS-6300-AX3741102809324-00001247" } }
          : d,
      ),
      ...disks,
    ],
  };
}
function fixture(mode: string): Pool {
  const mixed = mode === "mixed",
    repair = mode === "repair",
    decision = ["excluded", "unknown"].includes(mode),
    resume = mode === "resume" || mode === "intent";
  const verified = mode === "unknown" ? [] : [slot(1), slot(2)];
  const rec = decision
    ? verified.length
      ? "adjudicate"
      : "inspect"
    : resume
      ? "resume"
      : mixed
        ? "discard-fast"
        : repair
          ? "replace"
          : "none";
  const state = decision ? "needsDecision" : mode === "intent" ? "fenced" : resume ? "destroyed" : "enrolled";
  const job = resume
    ? {
        members: all,
        folders: [["1", "originals"] as [string, string]],
        planSha256: "5".repeat(64),
        name: "photos",
        id: "4".repeat(32),
        kind: "smart-pool-destroy",
      }
    : undefined;
  const base = {
    pool,
    revision,
    recordState: state,
    job,
    recovery: {
      pool,
      revision,
      lifecycle: state,
      action: rec,
      reason:
        mode === "intent"
          ? "Destruction stopped before erasure."
          : decision
            ? "Disk identities need review."
            : resume
              ? "Erasure is incomplete."
              : mixed
                ? "Fast folders are unavailable."
                : repair
                  ? "Two disks are missing."
                  : "",
      prerequisite:
        mode === "intent"
          ? "Confirm the pool and every disk."
          : resume
            ? "Reconnect the original disks."
            : decision
              ? "Review connected and excluded disks."
              : mixed
                ? "Check read-only rescue before discarding."
                : repair
                  ? "One copy remains."
                  : "",
      effect:
        mode === "intent"
          ? "Begin irreversible erasure of all listed disks and folders."
          : resume
            ? "Remaining partitions must be erased. This cannot be undone."
            : decision
              ? "Excluded disks become stale."
              : mixed
                ? "Discard all Fast files."
                : "Rebuild one disk and check protection.",
      job: job?.id ?? null,
    },
  };
  if (resume) return base;
  if (decision)
    return {
      ...base,
      decision: {
        revision,
        offlineReady: true,
        affected: ["originals"],
        verified,
        retired: [],
        expected: all.map((m) => ({ expected: m, state: verified.includes(m.records_guid) ? "current" : "stale" })),
        review: verified.length
          ? { kind: "smart-pool-adjudicate", keep: verified, pool, requiresOffline: true, confirm: "photos" }
          : null,
      },
    };
  const preset = repair ? "superSafe" : "safe";
  const isMb2 = mode === "mb2" || mode === "mb2-recovery";
  const isMb2Recovery = mode === "mb2-recovery";
  const folder = { area, retainedFrom: null, retainedUntil: null, grants: [], publication: [], snapshots: 4 };
  return {
    ...base,
    repair: mixed
      ? { action: rec, area: fast }
      : repair
        ? { action: rec, member: slot(2), targets: [slot(4)], single: true }
        : undefined,
    schedule: { days: 30, lastCompleted: 1792281600, failedAt: 1794873600, next: 1797552000 },
    inventory: {
      name: "photos",
      health: mixed ? "partlyLost" : repair ? "degraded" : "ok",
      members: isMb2 ? mb2All : repair ? [all[0], member(4)] : mixed ? all.slice(0, 2) : all,
      retired: repair ? all.slice(1) : mixed ? all.slice(2) : [],
      scrubVerified: !repair && !isMb2Recovery,
      parityHealth: isMb2Recovery ? "frozen" : isMb2 ? "ready" : undefined,
      paritySetStatus: isMb2
        ? [
            {
              homeId: "a6f6b0575c6fd1e46b5e5f474dcdeaef",
              state: isMb2Recovery ? "frozen" : "ready",
              mounted: true,
              writable: !isMb2Recovery,
              unresolvedScrub: isMb2Recovery,
              nextAction: isMb2Recovery ? "Capture evidence and run guided maintenance." : null,
            },
          ]
        : undefined,
      activeIntentJob: isMb2Recovery
        ? {
            kind: "smart-folder-device-change",
            progress: "Rebalancing folder copies across selected disks (62% complete).",
          }
        : undefined,
      areas: [
        { id: area, preset, readable: true, writable: !mixed && !repair, redundancy: repair ? 0 : 1, salvage: "known" },
        ...(!repair
          ? [{ id: fast, preset: "fast" as const, readable: !mixed, writable: !mixed, redundancy: 0, salvage: "known" as const }]
          : []),
      ],
      bindings: [
        { fs_uuid: area, preset, legs: repair ? all.map((m) => m.records_guid) : [slot(1), slot(2)] },
        ...(!repair ? [{ fs_uuid: fast, preset: "fast" as const, legs: [slot(3)] }] : []),
      ],
      folders: [
        ...(mode === "retained"
          ? [
              { ...folder, id: "5".repeat(32), name: "family", retainedUntil: 1800000000, retainedFrom: "3".repeat(32) },
              { ...folder, id: "6".repeat(32), name: "holidays", retainedUntil: 1800000000 },
            ]
          : []),
        { ...folder, id: "3".repeat(32), name: "originals" },
        ...(!repair ? [{ ...folder, id: "4".repeat(32), area: fast, name: "previews", snapshots: 0 }] : []),
      ],
    },
  };
}
const mb2HostBudget = {
  defaultJournalMib: 8,
  maxTotalSlices: 20,
  reservedForRecovery: 4,
  sellableSlices: 16,
  slicesInUse: 3,
  slicesPreparing: 0,
  slicesAvailable: 13,
  dedicatedHomesUsed: 1,
  dedicatedHomesMax: 8,
  estimatedRamMib: 384,
  ramBudgetMib: 2048,
};
export function smartDemo(path: string, init?: RequestInit) {
  const mode = new URLSearchParams(location.search).get("smart");
  const p = fixture(mode ?? "");
  const isMb2 = mode === "mb2" || mode === "mb2-recovery";
  const status: Status = mode
    ? {
        supported: true,
        version: 2,
        protected: (isMb2 ? mb2All : all).map((m) => m.disk.id),
        pools: [p],
        ...(isMb2 ? { hostBudget: mb2HostBudget } : {}),
      }
    : { supported: false, pools: [] };
  if (mode === "outage") return Response.json({}, { status: 503 });
  if (path === "/api/v1/storage/smart-pools") return Response.json(status);
  if (path === "/api/v1/storage/smart-pools/layout-preview") {
    const body = JSON.parse(String(init?.body ?? "{}"));
    const policy = body.policy ?? {};
    const recipe = policy.recipe ?? {};
    const members: string[] =
      Array.isArray(policy.scope?.members) && policy.scope.members.length
        ? policy.scope.members
        : [slot(1), slot(2), slot(3)];
    const kind = recipe.kind ?? "copies";
    const copies = kind === "copies" ? Number(recipe.n ?? 2) : kind === "fastMirror" ? 2 : 1;
    const isParity = kind === "parity";
    const k = Math.max(1, members.length);
    const tb = 1_000_000_000_000;
    const perDisk = isParity ? Math.round(tb / Math.max(1, k - 1)) : Math.round((tb * copies) / k);
    const beforeMembers: string[] = [slot(1), slot(2)];
    const beforePerDisk = Math.round((tb * 2) / beforeMembers.length);
    const memberInfo = (guid: string) => mb2All.find((m) => m.records_guid === guid) ?? member(1);
    const alloc = (guids: string[], bytes: number) =>
      guids.map((guid) => {
        const m = memberInfo(guid);
        return {
          memberGuid: guid,
          model: m.disk.model,
          modeledBytesPerTb: bytes,
          incrementalLvBytes: bytes,
          allocatableBytes: m.disk.sizeBytes,
          fitsOneTb: bytes <= m.disk.sizeBytes,
        };
      });
    const refusals =
      isParity && k < 3 ? [{ code: "insufficient-disks", message: "Parity needs at least 3 disks." }] : [];
    const isChange = body.op?.op === "changeFolder";
    return Response.json({
      valid: refusals.length === 0,
      freshnessAt: 1797668000,
      generation: revision.generation,
      refusals,
      warnings: isParity
        ? ["Distributed parity uses 1 disk's worth of space across all selected disks (never a dedicated parity disk)."]
        : [],
      participatingMembers: members,
      allocationPerTb: alloc(members, perDisk),
      usableBytes: isParity ? (k - 1) * 7.2e12 : Math.round((k * 7.2e12) / copies),
      capacityApproximate: false,
      freeExtentWitness: members.map((guid) => {
        const m = memberInfo(guid);
        return {
          memberGuid: guid,
          model: m.disk.model,
          freeExtents: 1_716_613,
          extentBytes: 4 * 1024 * 1024,
          freeBytes: 7.2e12,
          verified: true,
        };
      }),
      failuresTolerated: isParity ? 1 : Math.max(0, copies - 1),
      failureSummary: isParity
        ? "Survives 1 disk failure across this parity group (1 disk's worth of distributed parity)."
        : copies >= 3
          ? "Survives any 2 disk failures."
          : copies === 2
            ? "Survives any 1 disk failure."
            : "No redundancy — any disk failure loses data.",
      speedEstimate: {
        calibrated: true,
        label: "Estimated from cached 16 MiB disk calibration",
        singleStreamReadMbS: isParity ? 340 : 215,
        concurrentReadMbS: isParity ? 510 : 390,
        sustainedWriteMbS: isParity ? 185 : 210,
      },
      hostBudget: mb2HostBudget,
      change: isChange
        ? {
            mode: isParity ? "offline" : "online",
            bytesToMove: 480_000_000_000,
            estimatedSeconds: isParity ? 2400 : 1280,
            protectionDuringChange: isParity
              ? "Offline conversion: original folder stays intact for 14 days."
              : "Protected throughout: copies rebalance online while folder stays mounted.",
            smbEditingBecomesReadonly: isParity || !(copies === 2 && k === 2),
            retainedDays: isParity ? 14 : 0,
            vgExtentsReleasedImmediately: !isParity,
            releaseNote: isParity
              ? "Old area extents are freed after the 14-day retention window."
              : "Removed disk extents are released back to the pool immediately.",
            beforePerDiskBytes: alloc(beforeMembers, beforePerDisk),
          }
        : null,
    });
  }
  if (path === "/api/v1/storage/smart-pools/space")
    return Response.json({
      revision,
      presets: [
        {
          capacity: { preset: "safe", aggregateFreeBytes: 485e9, rawBytes: 8e12, allocatableBytes: 3e12, reservedBytes: 240e9 },
          writableEstimateKnown: true,
        },
      ],
    });
  if (path === "/api/v1/operations" && mode) {
    const { operation, params } = JSON.parse(String(init?.body));
    const planned = { id: "7".repeat(32), operation, state: "planned", planSha256: "8".repeat(64), progress: "", result: null };
    if (
      operation === "smart-pool-create" &&
      params.bytes === 100 * 2 ** 30 &&
      params.preset === "safe" &&
      params.disks.length === 2
    ) {
      const members: Member[] = params.disks.map((v: string, n: number) =>
        sample(
          fixtureStorage().disks.find((d) => d.disk.id === v)!,
          n + 1,
        ),
      );
      const contents = Object.fromEntries(members.map((m) => [m.disk.byId, { signatures: [], partitions: [] }]));
      if (mode === "incomplete") delete contents[members[1].disk.byId];
      return Response.json({
        ...planned,
        plan: {
          erases: "Everything on the selected disks will be erased.",
          request: params,
          members,
          contents,
          area: { preset: "safe", legs: members.map((m) => m.records_guid) },
          legs: members.map((m) => ({ member: m.records_guid, extents: 28672 })),
        },
      });
    }
    if (operation === "smart-pool-grow" && params.area === area && params.bytes === 100 * 2 ** 30)
      return Response.json({
        ...planned,
        plan: {
          params,
          revision,
          steps: all
            .slice(0, 2)
            .map((m) => ({ Extend: { area, member: m.records_guid, from: 128 * 2 ** 30, to: 240 * 2 ** 30 } })),
        },
      });
    if (operation === "smart-pool-adjudicate")
      return Response.json({
        ...planned,
        plan: { params, revision, layout: { members: all.slice(0, 2), retired: all.slice(2) } },
      });
    if (operation === "smart-pool-job-control")
      return Response.json({
        ...planned,
        plan: {
          params,
          revision,
          job: {
            ...p.job,
            pool,
            operation: p.job?.kind,
            plan_digest: p.job?.planSha256,
            steps: all.map((m) => ({ Erase: { member: m.records_guid } })),
            layout: { name: "photos", folders: [{ id: "1", name: "originals" }], members: all },
          },
        },
      });
    if (operation === "smart-pool-calibrate-disks")
      return Response.json({
        ...planned,
        state: "succeeded",
        result: { calibrated: mb2All.length, note: "Cached 16 MiB sequential read calibration complete." },
      });
    if (operation === "smart-parity-set-maintenance")
      return Response.json({
        ...planned,
        plan: {
          params,
          revision,
          evidence: {
            homeId: params.homeId ?? "a6f6b0575c6fd1e46b5e5f474dcdeaef",
            state: "frozen",
            members: [slot(1), slot(2), slot(3)],
            unresolvedScrub: true,
            mdDetail: "md127 : active raid5 dm-1[0] dm-2[1] dm-3[2] (frozen read-only)",
            capturedAt: 1797668000,
          },
        },
      });
  }
  return Response.json({ code: "request-invalid", message: "Demo only. No changes were made." }, { status: 400 });
}
