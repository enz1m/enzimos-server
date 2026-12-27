import type { Disk } from "../api/generated/Disk";
import type { Pool } from "../api/generated/Pool";
import type { StorageDisk } from "../api/generated/StorageDisk";
import { holdsFiles, nameOf, type Pool as SmartPool } from "./smart.ts";

/** How a disk is, from worst to best. Only "good" may ever be called fine. */
const ORDER = ["missing", "silent", "failing", "hot", "attention", "unknown", "good"] as const;
export type Standing = (typeof ORDER)[number];

export type DiskEntry = {
  key: string;
  diskId?: string;
  standing: Standing;
  name: string;
  tag?: string;
  sizeBytes?: number;
  look: { rotational: boolean; transport: string };
  notes?: string[];
  temperatureCelsius?: number;
  powerOnHours?: number;
  asleep?: boolean;
  role?: string;
  pool?: string;
};

export const troubled = (e: DiskEntry) => e.standing !== "good" && e.standing !== "unknown";
export const lost = (e: DiskEntry) => ["missing", "silent", "failing"].includes(e.standing);

/** Too hot for any disk of its kind, whatever limits are set for warnings. */
const HOT = { hdd: 55, ssd: 70 };
export function standingOf(disk: Disk | null | undefined, silent = false): Standing {
  if (!disk) return "missing";
  if (silent) return "silent";
  if (disk.health === "failing") return "failing";
  if ((disk.temperatureCelsius ?? 0) >= (disk.rotational ? HOT.hdd : HOT.ssd)) return "hot";
  return disk.health === "good" || disk.health === "attention" ? disk.health : "unknown";
}

export const worstFirst = (entries: DiskEntry[]) =>
  [...entries].sort((a, b) => ORDER.indexOf(a.standing) - ORDER.indexOf(b.standing));

type Away = { id: string; pool: string; model?: string; serial?: string; sizeBytes?: number };
export function disksAway(connected: Disk[], known: StorageDisk[], pools: Pool[], smart: SmartPool[]): Away[] {
  const here = new Set(connected.flatMap((d) => [d.id, ...known.filter((k) => k.disk.id === d.id).map((k) => k.byId)]));
  return [
    ...pools.flatMap((p) => p.disks.filter((id) => !here.has(id)).map((id) => ({ id, pool: p.name }))),
    ...smart.flatMap((p) => {
      const i = p.inventory;
      const members = i
        ? [...i.members, ...i.retired.filter((m) => holdsFiles(i, m.records_guid))]
        : (p.decision?.expected ?? []).filter((e) => e.state === "missing").map((e) => e.expected);
      return members
        .filter((m, at) => !here.has(m.disk.id) && !here.has(m.disk.byId) && members.findIndex((o) => o.disk.id === m.disk.id) === at)
        .map((m) => ({ ...m.disk, pool: nameOf(p) }));
    }),
  ];
}
