// Fixed dashboard fixtures, selected only by demo.html. Never send an
// operation or a recovery kit from a demo to a privileged provider.
import { storage } from "./demo-storage";
import type { Member, Pool, Status } from "./lib/storage/smart";
import type { StorageDisk } from "./lib/api/generated/StorageDisk";
import { computeLocalPreview, type DiskInfo, type LayoutPolicySpec } from "./lib/storage/layout";
const pool = "a".repeat(32);
const revision = { pool, installation: "b".repeat(32), digest: "74ea".repeat(16), generation: 12, txid: "1".repeat(32) };
const area = "ec51c347-4878-4417-8150-266a91819fe7";
const fast = "87a9f82b-dbcf-4e8d-aafb-ffd707347d0c";
const slot = (n: number) => "00000000-0000-4000-8000-" + String(n).padStart(12, "0");
const params = new URLSearchParams(location.search);
/** The state of the disks: "fine", "failing" or "many". */
const state = params.get("disks");
function member(n: number): Member {
  const serial = ["", "WCP18T72", "WCP18T83", "WCP18T94", "WCP18T95", "S64GNX0T1001"][n] ?? "WCP18U" + (10 + n);
  const isSsd = n === 5;
  const larger = n === 4 && new URLSearchParams(location.search).get("smart")?.startsWith("mb2");
  return {
    records_guid: slot(n),
    disk: {
      id: (isSsd ? "nvme-eui." : "wwn-50014ee2") + serial,
      model: isSsd ? "Samsung SSD 990 PRO 2TB" : larger ? "TOSHIBA MG07ACA12TE" : "WDC WD80EFZZ-68BTXN0",
      sizeBytes: isSsd ? 2e12 : larger ? 12e12 : 8e12,
      serial,
      byId: "/dev/disk/by-id/" + (isSsd ? "nvme-eui." : "wwn-50014ee2") + serial,
    },
  };
}
const all = [member(1), member(2), member(3)];
const mb2All = [member(1), member(2), member(3), member(4), member(5), ...(state === "many" ? Array.from({ length: 15 }, (_, n) => member(n + 6)) : [])];
const sample = (d: StorageDisk, n: number) => ({
  records_guid: slot(n),
  disk: { id: d.disk.id, model: d.disk.model, serial: d.disk.serial, sizeBytes: d.disk.sizeBytes, byId: d.byId },
});
let foundLocked = true;

export function fixtureStorage() {
  const mode = new URLSearchParams(location.search).get("smart");
  const isMb2 = mode === "mb2" || mode === "mb2-recovery" || mode === "mb2-rebuild" || mode === "mb2-first-pass";
  const physical = mode?.startsWith("new-disk-") ? [member(5), member(2), member(3)] : mode === "missing-disk" ? [member(1), member(2), member(3)] : mode === "disk-back" ? [member(5), member(1), member(2), member(3)] : mode === "missing-disks" ? [member(1), member(3)] : mode === "use-again" ? [member(2), member(3)] : isMb2 ? mb2All : mode === "mixed" ? all.slice(0, 2) : mode === "repair" ? [all[0], member(4)] : all;
  const worn = isMb2 && state !== "fine" ? 2 : -1;
  const disks = physical.map(({ disk: d }, n): StorageDisk => {
    const isSsd = d.id.startsWith("nvme-");
    return {
      byId: d.byId,
      identityShared: false,
      silent: false,
      role: { kind: "inUse", reason: "Smart Pool · photos" },
      disk: {
        ...d,
        rotational: !isSsd,
        transport: isSsd ? "nvme" : "sata",
        name: isSsd ? "nvme1n1" : "sdk" + n,
        health: n !== worn ? "good" : state === "failing" ? "failing" : "attention",
        healthNotes: n !== worn ? [] : state === "failing" ? ["SMART reports the disk is failing", "48 unreadable sectors"] : ["12 bad sectors replaced"],
        temperatureCelsius: isSsd ? 41 : n === worn ? 44 : 35 + (n % 5),
        powerOnHours: isSsd ? 4120 : 12400,
        asleep: false,
        ...(isSsd ? {} : { slot: n + 1 }),
      } as StorageDisk["disk"],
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
/** A Fast mirror whose SSD is gone, and with `two` also a hard disk. Somebody has to decide about it. */
function missingDisk(two = false): Pool {
  const members = [member(5), member(1), member(2), member(3)];
  const left = members.filter((_, n) => n !== 0 && !(two && n === 2)).map((m) => m.records_guid);
  const mirror = { homeId: "b7e7c1686d7fe2f57c6f60585edefbf0", fsUuid: fast, mdUuid: "55555555:66666666:77777777:88888888" };
  const reason = {
    pool, revision, lifecycle: "enrolled", action: "adjudicate", job: null,
    reason: "A disk of this pool is missing.",
    prerequisite: "Reconnect it if you can. If its files are still the same, it is used again by itself.",
    effect: "Or continue without it. It is then never used again as it is.",
  };
  const kept = { retainedFrom: null, retainedUntil: null, grants: [], publication: [], snapshots: 4 };
  return {
    pool, revision, recordState: "enrolled", recovery: reason,
    decision: {
      revision, offlineReady: true, affected: two ? ["movies", "originals"] : ["movies"], verified: left, retired: [],
      expected: members.map((m) => ({ expected: m, state: left.includes(m.records_guid) ? "current" : "missing" })),
      review: { kind: "smart-pool-adjudicate", keep: left, pool, requiresOffline: false, confirm: "media" },
    },
    inventory: {
      name: "media", health: "degraded", usedBytes: 3_100_000_000_000, members, retired: [], scrubVerified: true,
      disksMissing: members.filter((m) => !left.includes(m.records_guid)).map((m) => `${m.disk.model} (${m.disk.serial})`), exposed: two ? ["movies", "originals"] : ["movies"],
      fastMirrors: [{ ...mirror, ssdSide: [slot(5)], hddSide: [slot(1)] }],
      fastMirrorHealth: "degraded",
      fastMirrorStatus: [{
        ...mirror, mounted: true, writable: false, degraded: true, failuresTolerated: 0, missingSide: "ssd", nextAction: "replace-side",
        warning: "Fast mirror is degraded (0 failures tolerated): it runs without its SSD side. You can open and copy the files, but not save new ones. Losing the remaining side will lose this folder. Replace the SSD side.",
      }],
      areas: [{ id: area, preset: "safe", readable: true, writable: false, redundancy: 1, salvage: "known" }],
      bindings: [{ fs_uuid: area, preset: "safe", legs: [slot(2), slot(3)] }],
      folders: [
        { ...kept, id: "4".repeat(32), area: fast, name: "movies" },
        { ...kept, id: "3".repeat(32), area, name: "originals" },
      ],
    },
  } as unknown as Pool;
}
function newDisk(step: "prepare" | "copy" | "last" | "lost"): Pool {
  const pool = missingDisk();
  const i = pool.inventory!;
  const [ssd, gone, ...rest] = i.members;
  const lost = step === "lost";
  pool.decision = undefined;
  i.members = [ssd, ...rest];
  i.retired = [gone];
  i.disksMissing = [`${gone.disk.model} (${gone.disk.serial})`];
  i.areas.push({ ...i.areas[0], id: fast, preset: "fast", readable: false, writable: false });
  i.areas[0].writable = true;
  i.bindings.push({ fs_uuid: fast, preset: "fast", legs: [ssd.records_guid, gone.records_guid] });
  const copying = step === "prepare" || step === "copy";
  const mirror = i.fastMirrorStatus![0];
  const area = "77777777-4878-4417-8150-266a91819fe7";
  i.folders[0].area = area;
  Object.assign(i.fastMirrors![0], { fsUuid: area, hddSide: [copying ? gone.records_guid : slot(2)] });
  Object.assign(mirror, {
    fsUuid: area, writable: !copying, degraded: copying, failuresTolerated: copying ? 0 : 1, missingSide: null, warning: null, nextAction: copying ? "rebuilding" : null,
    newDisk: copying, preparing: step === "prepare" ? 34 : undefined, rebuilding: step === "copy", rebuildProgress: step === "copy" ? "128 / 200" : null,
    rebuildBytesPerSecond: step === "copy" ? 1.9e8 : null, rebuildEtaSeconds: step === "copy" ? 16200 : null,
  });
  i.exposed = copying ? ["movies"] : [];
  i.degradedHomes = copying ? [fast, area] : [fast];
  if (lost) i.folders.push({ ...i.folders[0], id: "5".repeat(32), area: fast, name: "scratch" });
  const action = copying ? "repairing" : "discard-fast";
  pool.repair = copying ? { action } : { action, area: fast, empty: !lost };
  pool.recovery = {
    ...pool.recovery, action,
    reason: copying ? "The lost disk is being replaced." : "An empty part of this pool was on the missing disk.",
    prerequisite: copying ? "Everything else in this pool can be repaired after that." : "Remove it to go on with the repair.",
    effect: copying ? "Saving is possible again when all files are on the new disk." : "No folder and no file is affected.",
  };
  return pool;
}
function returnedDisk(): Pool {
  const pool = missingDisk();
  const i = pool.inventory!;
  const [kept, back] = [member(2), member(3)];
  pool.decision = undefined;
  i.members = [kept];
  i.retired = [back];
  i.disksMissing = [`${back.disk.model} (${back.disk.serial})`];
  i.fastMirrors = i.fastMirrorStatus = [];
  i.fastMirrorHealth = undefined;
  i.folders = i.folders.filter((f) => f.area === area);
  Object.assign(i.areas[0], { writable: true, redundancy: 0 });
  i.degradedHomes = [area];
  i.exposed = ["originals"];
  pool.oldDisk = back.disk.id;
  pool.useAgain = back.disk;
  pool.repair = { action: "add", returned: back.disk.id, candidates: [back.disk.id], member: back.records_guid, targets: [] };
  pool.recovery = {
    ...pool.recovery, action: "add",
    reason: "A disk of this pool is connected again, but the pool already went on without it. Its files may be out of date.",
    prerequisite: "In Add disk, choose the returned disk only if you no longer need its contents. Otherwise keep it and choose another empty disk.",
    effect: "Adding the disk erases it. Follow the repair steps to rebuild copies from the other disks.",
  };
  return pool;
}
function fixture(mode: string): Pool {
  if (mode === "use-again") return returnedDisk();
  if (mode.startsWith("new-disk-")) return newDisk(mode.slice(9) as "prepare" | "copy" | "last" | "lost");
  if (mode === "disk-back") {
    const pool = missingDisk();
    pool.decision!.expected[0].state = "returned";
    pool.recovery.reason = "A disk of this pool is back, but its files may be older than those on the other disks, so it is not used.";
    pool.recovery.prerequisite = "Continue without it.";
    pool.recovery.effect = "After that you can erase it and add it back. Nothing is erased before that.";
    pool.inventory!.degradedHomes = [pool.inventory!.folders[0].area];
    return pool;
  }
  if (mode === "missing-disk" || mode === "missing-disks") return missingDisk(mode === "missing-disks");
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
            ? "The pool is waiting for you to review its disks."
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
              ? "Check which disks to keep."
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
              ? "A disk left out won’t rejoin when you plug it back in."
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
  const isMb2 = mode === "mb2" || mode === "mb2-recovery" || mode === "mb2-rebuild" || mode === "mb2-first-pass";
  const isMb2Recovery = mode === "mb2-recovery";
  const isMb2Rebuild = mode === "mb2-rebuild";
  const isMb2FirstPass = mode === "mb2-first-pass";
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
      usedBytes: isMb2 ? 14_200_000_000_000 : 8_600_000_000_000,
      members: isMb2 ? mb2All : repair ? [all[0], member(4)] : mixed ? all.slice(0, 2) : all,
      retired: repair ? all.slice(1) : mixed ? all.slice(2) : [],
      scrubVerified: !repair && !isMb2Recovery,
      paritySets: isMb2
        ? [
            {
              home_id: "a6f6b0575c6fd1e46b5e5f474dcdeaef",
              fs_uuid: "99999999-4878-4417-8150-266a91819fe7",
              md_uuid: "11111111:22222222:33333333:44444444",
              member_bytes: 64 * 1024 * 1024 * 1024,
              state: isMb2Recovery ? "frozen" : "ready",
              members: [slot(1), slot(2), slot(3)].map((g) => ({ member_guid: g })),
            },
          ]
        : undefined,
      parityHealth: isMb2Recovery ? "frozen" : isMb2 ? "ready" : undefined,
      paritySetStatus: isMb2
        ? [
            {
              homeId: "a6f6b0575c6fd1e46b5e5f474dcdeaef",
              state: isMb2Recovery ? "frozen" : isMb2Rebuild ? "dirtyDegraded" : "ready",
              mounted: true,
              writable: !isMb2Recovery,
              unresolvedScrub: isMb2Recovery,
              groups: [{ missing: isMb2Rebuild ? 1 : 0, filling: isMb2Rebuild }],
              rebuilding: isMb2Rebuild,
              rebuildProgress: isMb2Rebuild ? "640000 / 1000000" : null,
              rebuildBytesPerSecond: isMb2Rebuild ? 148_000_000 : null,
              rebuildEtaSeconds: isMb2Rebuild ? 4680 : null,
              rebuildHistory: isMb2Rebuild
                ? [112, 118, 124, 121, 132, 139, 136, 145, 142, 151, 146, 148].map((mb, idx) => ({
                    timestamp: 1795000000 + idx * 10,
                    bytesPerSecond: mb * 1_000_000,
                  }))
                : [],
              nextAction: isMb2Recovery ? "Capture evidence and run guided maintenance." : null,
              folders: ["archives"],
            },
          ]
        : undefined,
      fastMirrorHealth: isMb2Recovery ? "degraded" : isMb2 ? "ready" : undefined,
      fastMirrorStatus: isMb2
        ? [
            {
              homeId: "b7e7c1686d7fe2f57c6f60585edefbf0",
              fsUuid: "88888888-4878-4417-8150-266a91819fe7",
              mdUuid: "55555555:66666666:77777777:88888888",
              mounted: true,
              writable: true,
              degraded: isMb2Recovery,
              firstPass: isMb2FirstPass ? 3 : undefined,
              failuresTolerated: isMb2Recovery ? 0 : 1,
              missingSide: isMb2Recovery ? "ssd" : null,
              warning: isMb2Recovery
                ? "Fast mirror is running degraded with 0 failures tolerated (missing ssd side). Replace the missing side to restore protection."
                : null,
              nextAction: isMb2Recovery ? "replace-side" : null,
            },
          ]
        : undefined,
      cacheHealth: isMb2Recovery ? "degraded" : isMb2 ? "ok" : undefined,
      cacheStatus: isMb2
        ? [
            {
              homeId: "a6f6b0575c6fd1e46b5e5f474dcdeaef",
              mode: "writeBack" as const,
              ownership: "attached",
              mounted: true,
              writable: true,
              degraded: isMb2Recovery,
              bypassed: false,
              fenced: false,
              nrDirty: isMb2Recovery ? 128 : 0,
              warning: isMb2Recovery
                ? "Mirrored SSD cache is running degraded (1 of 2 SSDs present). Drain and detach or replace the missing cache SSD."
                : null,
              nextAction: isMb2Recovery ? "drain-or-replace" : null,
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
        ...(isMb2
          ? [
              {
                ...folder,
                id: "9".repeat(32),
                area: "99999999-4878-4417-8150-266a91819fe7",
                name: "archives",
                snapshots: 2,
              },
            ]
          : []),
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
        pools: [{
          ...p,
          space: {
            sizeBytes: p.inventory?.members.reduce((sum, m) => sum + m.disk.sizeBytes, 0) || null,
            usedBytes: p.inventory?.usedBytes ?? null,
          },
        }],
        ...(isMb2 ? { hostBudget: mb2HostBudget } : {}),
      }
    : { supported: false, pools: [] };
  if (mode === "outage") return Response.json({}, { status: 503 });
  if (path === "/api/v1/storage/smart-pools") return Response.json(status);
  if (path === `/api/v1/storage/smart-pools/${pool}/unlock`) {
    foundLocked = false;
    return Response.json({ pool, generation: 1 });
  }
  if (path === "/api/v1/storage/smart-pools/found") {
    const show = (m: Member, state?: string) => ({ model: m.disk.model, serial: m.disk.serial, sizeBytes: m.disk.sizeBytes, state });
    return Response.json({
      pools: [
        {
          pool,
          name: "family",
          revision,
          encrypted: true,
          locked: foundLocked,
          problem: null,
          disks: [show(member(1), "ready"), show(member(2), "ready"), show(member(5), "ready")],
          left: [show(member(3))],
          states: [],
          folders: ["documents", "photos"],
        },
        {
          pool: "c".repeat(32),
          name: "media",
          revision,
          encrypted: false,
          locked: false,
          problem: mode === "missing" ? "missing" : "conflict",
          disks: [show(member(3), "ready"), show(member(4), mode === "missing" ? "missing" : "ready")],
          left: [],
          states:
            mode === "missing"
              ? []
              : [
                  { newest: 1797668000, disks: [show(member(3))] },
                  { newest: 1795000000, disks: [show(member(4))] },
                ],
          folders: ["films"],
        },
      ],
    });
  }
  if (path === "/api/v1/storage/smart-pools/layout-preview") {
    const body = JSON.parse(String(init?.body ?? "{}"));
    const policy = body.policy as LayoutPolicySpec;
    const isChange = body.op?.op === "changeFolder";
    const sourceMembers = mode === "mb2" || mode === "mb2-recovery" ? mb2All : all;
    const demoDisks: DiskInfo[] = sourceMembers.map((m) => ({
      memberGuid: m.records_guid,
      model: m.disk.model,
      serial: m.disk.serial,
      sizeBytes: m.disk.sizeBytes,
      allocatableBytes: m.disk.id.startsWith("nvme-") ? 1.8e12 : 7.2e12,
      media: m.disk.id.startsWith("nvme-") ? "ssd" : "hdd",
      seqReadMbS: m.disk.id.startsWith("nvme-") ? 1800 : 215,
      seqWriteMbS: m.disk.id.startsWith("nvme-") ? 1200 : 185,
      freeExtents: m.disk.id.startsWith("nvme-") ? 429_153 : 1_716_613,
    }));
    const res = computeLocalPreview({
      disks: demoDisks,
      policy,
      budget: mb2HostBudget,
      hasPendingAllocations: false,
      currentFolder: isChange
        ? {
            policy: {
              recipe: { kind: "copies", n: 2 },
              scope: { mode: "exact", members: [slot(1), slot(2)] },
              media: "any",
              cache: null,
            },
            participatingMembers: [slot(1), slot(2)],
            sharedWithSiblings: false,
            usedBytes: 480_000_000_000,
            smbEditingActive: true,
          }
        : null,
    });
    const room = res.allocationPerTb.map((a) => a.allocatableBytes);
    if (["parity", "fastMirror"].includes(policy.recipe.kind) && room.length) res.automaticMemberBytes = Math.min(...room);
    return Response.json(res);
  }
  if (path.startsWith("/api/v1/operations/") && mode) {
    return Response.json({
      id: "7".repeat(32),
      operation: "smart-parity-set-maintenance",
      state: "completed",
      planSha256: "8".repeat(64),
      progress: "Complete",
      result: {
        pool,
        homeId: "a6f6b0575c6fd1e46b5e5f474dcdeaef",
        revisionDigest: revision.digest,
        generation: revision.generation,
        state: "frozen",
        complete: true,
        capturedAt: 1797668000,
        mdDetailAvailable: true,
        mdDetail: "md127 : active raid5 dm-1[0] dm-2[1] dm-3[2] (frozen read-only)",
        members: [slot(1), slot(2), slot(3)].map((g) => ({
          memberGuid: g,
          dmStatusAvailable: true,
          dmStatus: "0 134217728 integrity 0 0",
          mdExamineAvailable: true,
          mdExamine: "Array State : AAA",
        })),
      },
    });
  }
  if (path === "/api/v1/storage/smart-pools/space") {
    const space = (preset: string, allocatableBytes: number, reservedBytes: number, witness: Record<number, number>) => ({
      capacity: { preset, aggregateFreeBytes: 3.6e12, rawBytes: 24e12, allocatableBytes, reservedBytes },
      witness: Object.entries(witness).map(([n, bytes]) => ({ member: slot(Number(n)), extents: Math.floor(bytes / 2 ** 22) })),
      estimates: { [area]: preset === "safe" ? 41e9 : null },
      writableEstimateKnown: preset === "safe",
    });
    return Response.json({
      revision,
      presets: [
        space("safe", 1.6e12, 240e9, { 1: 1e12, 2: 1e12, 3: 1.2e12 }),
        space("superSafe", 1e12, 360e9, { 1: 1e12, 2: 1e12, 3: 1e12 }),
        space("fast", 3.6e12, 0, { 1: 1e12, 2: 1e12, 3: 1.6e12 }),
      ],
      available: { [slot(1)]: 1e12, [slot(2)]: 1e12, [slot(3)]: 1.6e12 },
    });
  }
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
    if (operation === "smart-pool-import") return Response.json({ ...planned, plan: { params, layout: { name: "family" } } });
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
    if (operation === "smart-unsafe-folder-create")
      return Response.json({
        ...planned,
        state: "succeeded",
        result: {
          pool,
          folder: "e".repeat(32),
          name: params.name ?? "scratch",
          area: "88888888-4878-4417-8150-266a91819fe7",
          member: params.member ?? slot(1),
          preset: "unsafe",
          generation: revision.generation + 1,
        },
      });
    if (operation === "smart-parity-folder-create")
      return Response.json({
        ...planned,
        state: "succeeded",
        result: {
          pool,
          folder: "f".repeat(32),
          name: params.name ?? "backups",
          homeId: "a6f6b0575c6fd1e46b5e5f474dcdeaef",
          area: "99999999-4878-4417-8150-266a91819fe7",
          members: params.members ?? [slot(1), slot(2), slot(3)],
          createdNewSet: Boolean(params.memberBytes),
          generation: revision.generation + 1,
        },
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
