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
  const serial = ["", "WCP18T72", "WCP18T83", "WCP18T94", "WCP18T95"][n];
  return {
    records_guid: slot(n),
    disk: {
      id: "wwn-50014ee2" + serial,
      model: "WDC WD80EFZZ",
      sizeBytes: 8e12,
      serial,
      byId: "/dev/disk/by-id/wwn-50014ee2" + serial,
    },
  };
}
const all = [member(1), member(2), member(3)];
const sample = (d: StorageDisk, n: number) => ({
  records_guid: slot(n),
  disk: { id: d.disk.id, model: d.disk.model, serial: d.disk.serial, sizeBytes: d.disk.sizeBytes, byId: d.byId },
});
export function fixtureStorage() {
  const mode = new URLSearchParams(location.search).get("smart");
  const physical = mode === "mixed" ? all.slice(0, 2) : mode === "repair" ? [all[0], member(4)] : all;
  const disks = physical.map(({ disk: d }, n): StorageDisk => ({
    byId: d.byId,
    identityShared: false,
    role: { kind: "inUse", reason: "Smart pool · photos" },
    disk: { ...d, rotational: true, transport: "sata", name: "sdk" + n, health: "good", healthNotes: [], asleep: false },
  }));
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
      members: repair ? [all[0], member(4)] : mixed ? all.slice(0, 2) : all,
      retired: repair ? all.slice(1) : mixed ? all.slice(2) : [],
      scrubVerified: !repair,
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
export function smartDemo(path: string, init?: RequestInit) {
  const mode = new URLSearchParams(location.search).get("smart");
  const p = fixture(mode ?? "");
  const status: Status = mode
    ? { supported: true, version: 2, protected: all.map((m) => m.disk.id), pools: [p] }
    : { supported: false, pools: [] };
  if (mode === "outage") return Response.json({}, { status: 503 });
  if (path === "/api/v1/storage/smart-pools") return Response.json(status);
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
  }
  return Response.json({ code: "request-invalid", message: "Demo only. No changes were made." }, { status: 400 });
}
