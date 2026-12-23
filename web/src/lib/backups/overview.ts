// What the Backups page says: where the backups are, what they hold, and the
// one thing that matters most right now.
import type { SnapshotWithSize } from "../api/client";
import type { StorageOverview } from "../api/generated/StorageOverview";
import type { Source } from "../settings/cloudRestore";
import {
  cloudDestinations,
  hasSchedule,
  isCloudAuthError,
  leftOut,
  pickedSources,
  snapshotFolders,
  sourceName,
  withPicked,
  type AppBackupInventory,
  type AppBackupPoint,
  type CloudPolicy,
  type CloudStatus,
  type SmartFolderSnapshots,
} from "./model.ts";

const HOUR = 3600;
const DAY = 24 * HOUR;
/** A nightly backup may start late or take long. */
const NIGHT = 36 * HOUR;
/** The scheduler makes a snapshot of each kind per hour, day, week and month. */
const SNAPSHOT_GRACE = [["hourly", 2 * HOUR], ["daily", 2 * DAY], ["weekly", 9 * DAY], ["monthly", 33 * DAY]] as const;

/** A disk or pool a backup can go to, while it is connected. */
export type LocalPlace = { path: string; name: string; disk: boolean; total: number; free: number };
export type Place = {
  dest: CloudStatus;
  /** Set for a disk or pool of this server. */
  local: { disk: boolean; name: string } | null;
  /** The disk or pool, if it is there. */
  space: LocalPlace | null;
  gone: boolean;
  running: boolean;
  /** Runs now, or as soon as nothing else does. */
  trying: boolean;
  /** What went wrong the last time, if anything did. */
  error: string;
  authError: boolean;
  last: number | null;
};
export type ItemState = "ok" | "old" | "missed" | "waiting" | "locked" | "out";
export type Item = {
  id: string;
  name: string;
  group: "folders" | "apps" | "vms" | "server";
  bytes: number | null;
  state: ItemState;
  at: number | null;
  /** Without the whole disks a virtual machine has. */
  partly: boolean;
};
export type Verdict =
  | { kind: "old"; days: number; place: Place | null }
  | { kind: "failed" | "unsound" | "damaged" | "untried"; place: Place }
  | { kind: "missed" | "waiting"; names: string[] }
  | { kind: "same" | "manual" }
  | { kind: "ok"; all: boolean };

const covers = (policy: CloudPolicy, id: string, sources: Source[]) =>
  policy.all ? !leftOut(policy, sources.find((s) => s.id === id) ?? { id, path: "" }) : policy.sources.includes(id);

export function places(status: CloudStatus | null, connected: LocalPlace[] | null): Place[] {
  return cloudDestinations(status).map((dest) => {
    const [, area, name] = dest.plan!.endpoint.match(/^\/srv\/(enzimos-mounts|pools)\/([^/]+)/) ?? [];
    const space = connected?.find((p) => dest.plan!.endpoint.startsWith(`${p.path}/`)) ?? null;
    const { job, history } = dest;
    // Looking into a backup or restoring from it says nothing about the backup.
    const own = !!job?.done && ["backup", "check", "update-credentials"].includes(job.action ?? "");
    const failed = own && job!.error !== "Cancelled" ? job!.error : undefined;
    const error = failed || (history?.[0]?.result === "failed" ? (history[0].error ?? "") : "");
    return {
      dest,
      local: area ? { disk: area === "enzimos-mounts", name } : null,
      space,
      gone: !!area && connected !== null && !space,
      running: !!job && !job.done,
      trying: !!dest.trying || (!!job && !job.done && job.action === "try"),
      error,
      authError: isCloudAuthError(error),
      last: dest.last ?? null,
    };
  });
}

/** When a place last got something, or null. */
function savedAt(dest: CloudStatus, id: string): number | null {
  if (dest.saved && Object.keys(dest.saved).length) return dest.saved[id] ?? null;
  // Backups from before the server noted it for each source.
  const run = dest.history?.find((h) => h.result === "success" || (h.result === "partial" && !h.missed?.some((m) => m.id === id)));
  return run?.endedAt ?? (dest.history?.length ? null : (dest.last ?? null));
}

const group = (id: string): Item["group"] =>
  id === "config" ? "server" : id.startsWith("vm:") ? "vms" : /^(app|custom):/.test(id) ? "apps" : "folders";

/** Everything on the server, saved or not. What can't be read now is still listed. */
export function items(all: Place[], sources: Source[], nowSec: number): Item[] {
  const plans = all.map((p) => p.dest);
  const names = new Map(sources.map((s) => [s.id, sourceName(s)]));
  const lastRun = (d: CloudStatus) => d.history?.find((h) => h.result !== "cancelled" && h.result !== "failed");
  const missedBy = (d: CloudStatus) => {
    const run = lastRun(d);
    return run?.result === "partial" ? (run.missed ?? []) : [];
  };
  const lockedBy = (d: CloudStatus) => lastRun(d)?.locked ?? [];
  for (const { id, name } of plans.flatMap((d) => [...missedBy(d), ...lockedBy(d)])) if (!names.has(id)) names.set(id, name);
  for (const id of plans.flatMap((d) => (d.plan!.policy.all ? [] : d.plan!.policy.sources)))
    if (!names.has(id)) names.set(id, id.split(/[:/]/).pop()!);
  names.set("config", "");
  return [...names].map(([id, name]) => {
    const saving = plans.filter((d) => covers(d.plan!.policy, id, sources));
    const at = Math.max(0, ...saving.map((d) => savedAt(d, id) ?? 0)) || null;
    const late = at !== null && nowSec - at > NIGHT;
    const state: ItemState = !saving.length
      ? "out"
      : saving.some((d) => lockedBy(d).some((m) => m.id === id))
        ? "locked"
        : saving.some((d) => missedBy(d).some((m) => m.id === id)) && (at === null || late || saving.length === 1)
        ? "missed"
        : at === null
          ? "waiting"
          : late
            ? "old"
            : "ok";
    return { id, name, group: group(id), bytes: sources.find((s) => s.id === id)?.bytes ?? null, state, at, partly: saving.some((d) => d.partly?.includes(id)) };
  });
}

/** The worst thing first. Only a fresh backup of everything chosen, away from these disks, is fine. */
export function verdict(all: Place[], list: Item[], nowSec: number): Verdict {
  const chosen = list.filter((i) => i.state !== "out");
  const nightly = all.some((p) => p.dest.plan!.policy.hour !== null);
  const newest = Math.max(0, ...chosen.map((i) => i.at ?? 0));
  const trouble = all.find((p) => p.gone) ?? all.find((p) => p.error) ?? null;
  if (nightly && newest && nowSec - newest > NIGHT) return { kind: "old", days: Math.max(1, Math.floor((nowSec - newest) / DAY)), place: trouble };
  if (trouble) return { kind: "failed", place: trouble };
  const unsound = all.find((p) => p.dest.unsound);
  if (unsound) return { kind: "unsound", place: unsound };
  const damaged = all.find((p) => p.dest.tried?.badCount);
  if (damaged) return { kind: "damaged", place: damaged };
  const untried = all.find((p) => p.dest.tried?.error);
  if (untried) return { kind: "untried", place: untried };
  const named = (states: ItemState[]) => chosen.filter((i) => states.includes(i.state)).map((i) => i.name);
  const missed = named(nightly ? ["missed", "old"] : ["missed"]);
  if (missed.length) return { kind: "missed", names: missed };
  const waiting = named(["waiting"]);
  if (waiting.length) return { kind: "waiting", names: waiting };
  if (all.every((p) => p.local && !p.local.disk)) return { kind: "same" };
  if (!nightly) return { kind: "manual" };
  // What was left out and can't be seen now is not in the list.
  const unseen = all.some((p) => p.dest.plan!.policy.except?.some((id) => !list.some((i) => i.id === id)));
  return { kind: "ok", all: chosen.length === list.length && !unseen && !chosen.some((i) => i.partly || i.state === "locked") };
}

/** A plan with some things added and others left out. */
export function changed(policy: CloudPolicy, add: string[], drop: string[], sources: Source[]): CloudPolicy {
  const picked = pickedSources(policy, sources).filter((id) => !drop.includes(id) && !add.includes(id));
  return withPicked(policy, [...picked, ...add], sources);
}

/** New things join by themselves, or not. What is saved now stays the same. */
export function joining(policy: CloudPolicy, all: boolean, sources: Source[]): CloudPolicy {
  if (!!policy.all === all) return policy;
  const picked = pickedSources(policy, sources);
  return all ? withPicked({ ...policy, all }, picked, sources) : { ...policy, all, except: [], sources: picked, keep: policy.keep || 14 };
}

export type SnapshotState = {
  state: "none" | "off" | "partial" | "on" | "overdue";
  covered: number;
  total: number;
  often: (typeof SNAPSHOT_GRACE)[number][0] | null;
};

/** Earlier versions on the same disks. */
export function snapshotState(storage: StorageOverview | null, snapshots: Record<string, SnapshotWithSize[]>, smart: SmartFolderSnapshots[], nowSec: number): SnapshotState {
  const folders = [
    ...snapshotFolders(storage).map((d) => ({ policy: d.snapshotPolicy, taken: (snapshots[d.name] ?? []).filter((s) => s.automatic) })),
    ...smart.map(({ folder }) => ({ policy: folder.snapshotPolicy, taken: (folder.history ?? []).filter((s) => s.automatic?.length) })),
  ];
  const planned = folders.filter((f) => hasSchedule(f.policy));
  const often = SNAPSHOT_GRACE.find(([kind]) => planned.some((f) => f.policy?.[kind]))?.[0] ?? null;
  const overdue = planned.some((f) => {
    const grace = SNAPSHOT_GRACE.find(([kind]) => f.policy?.[kind])![1];
    const last = Math.max(0, ...f.taken.map((s) => s.createdAt));
    return last > 0 && last < nowSec - grace;
  });
  const covered = planned.length;
  const total = folders.length;
  return { state: !total ? "none" : !covered ? "off" : overdue ? "overdue" : covered < total ? "partial" : "on", covered, total, often };
}

/** Apps whose own backups failed or are too old. */
export function appTrouble(inventory: AppBackupInventory | null, points: AppBackupPoint[], nowSec: number) {
  const planned = Object.keys(inventory?.settings.schedules ?? {});
  const last = (item: string) => {
    const l = inventory?.settings.last[item];
    return Math.max(
      0,
      ...points.filter((p) => p.item === item).map((p) => p.at),
      ...(l?.history ?? []).filter((h) => h.action === "backup" && h.result === "success").map((h) => h.at),
      !l?.history && l?.status === "complete" ? l.at : 0,
    );
  };
  const failed = Object.entries(inventory?.settings.last ?? {})
    // A removed app can't be backed up again, so its last failure no longer counts.
    .filter(([item, l]) => {
      if (!planned.includes(item) && !inventory?.items.includes(item)) return false;
      const run = l.history?.find((h) => h.action === "backup");
      return run ? run.result === "failed" : !!l.status && l.status !== "complete";
    })
    .map(([item]) => item);
  return { planned, failed, overdue: planned.filter((item) => last(item) > 0 && last(item) < nowSec - 2 * DAY) };
}
