import type { PresetCapacity } from "../api/generated/PresetCapacity";
import type { SmartPreset } from "../api/generated/SmartPreset";
import { filesOnDisks, folderLayout, minimum, parityOutlook, paritySpare, type Pool, type Revision } from "./smart.ts";

const EXTENT = 4 * 2 ** 20;
/** What an enlargement keeps back on each disk. */
const GROW_MARGIN = 2 ** 29;

/** What the server answers about the space of a pool. */
export type SpaceForecast = {
  revision: Revision;
  presets: { capacity: PresetCapacity; estimates?: Record<string, number | null>; witness?: { member: string; extents: number }[] }[];
  /** Bytes each disk can still give to folders. */
  available?: Record<string, number>;
};
export type PartKind = "files" | "copies" | "rest" | "stuck" | "reserve" | "free";
export type Space = {
  /** Space for new files. */
  room: number;
  /** The part of it that needs no change to the pool, or null when unknown. Undefined when all of it is ready. */
  ready?: number | null;
  parts: { kind: PartKind; bytes: number; disks?: string[] }[];
};
export type ProtectionType = {
  key: SmartPreset | "unsafe" | "parity" | "parityDouble" | "mirror";
  areas: string[];
  folders: string[];
  members: string[];
  missing: string[];
  /** The pool already goes on without the missing disks, so connecting them again is not enough. */
  givenUp: boolean;
  copies: number;
  /** How many more disks can fail without losing files. Null when it was not checked. */
  spare: number | null;
  readable: boolean;
  growing: boolean;
  saves: boolean;
  /** Folders that can't be opened now. */
  closed: string[];
  /** Whether the connected disks hold all the files of the closed folders. Null when the server can't tell. */
  complete: boolean | null;
  outlook: string | null;
  space: Space | null;
  /** The most that one enlargement can add for files. */
  adds: number | null;
};
type Inventory = NonNullable<Pool["inventory"]>;

const ORDER: ProtectionType["key"][] = ["safe", "superSafe", "parity", "parityDouble", "mirror", "fast", "unsafe"];

function least(values: (number | null)[]): number | null {
  const known = values.filter((v): v is number => v != null);
  if (known.includes(0)) return 0;
  return known.length === values.length ? Math.min(...known) : null;
}
function sum(values: (number | null | undefined)[]): number | null {
  return values.reduce<number | null>((total, v) => (total == null || v == null ? null : total + v), 0);
}

function describe(i: Inventory, id: string) {
  const mirror = i.fastMirrors?.find((m) => m.fsUuid === id);
  if (mirror) {
    const status = i.fastMirrorStatus?.find((m) => m.fsUuid === id);
    return {
      key: "mirror" as const,
      members: [...(mirror.ssdSide ?? []), ...(mirror.hddSide ?? [])],
      spare: status?.failuresTolerated ?? null,
      writable: status?.writable === true,
      outlook: null,
    };
  }
  const set = i.paritySets?.find((p) => p.fs_uuid === id);
  if (set) {
    const outlook = parityOutlook(i, set);
    return {
      key: set.policy?.recipe?.p === 2 ? ("parityDouble" as const) : ("parity" as const),
      members: [...new Set([set, ...(set.extra_tiers ?? [])].flatMap((g) => g.members.map((m) => m.member_guid)))],
      spare: outlook ? Math.max(0, paritySpare(i, set)) : null,
      writable: i.paritySetStatus?.find((s) => s.homeId === set.home_id)?.writable === true,
      outlook,
    };
  }
  const area = i.areas.find((a) => a.id === id);
  const binding = i.bindings.find((b) => b.fs_uuid === id);
  if (!area || !binding) return null;
  const unprotected = area.preset === "fast";
  return {
    key: unprotected && binding.legs.length === 1 ? ("unsafe" as const) : area.preset,
    members: binding.legs,
    spare: unprotected ? 0 : i.scrubVerified && area.salvage === "known" ? area.redundancy : null,
    writable: area.writable,
    outlook: null,
  };
}

/** Free space inside one area. The server reports 0 for a striped area whose space it can't work out. */
function freeIn(i: Inventory, id: string, forecast: SpaceForecast | null | undefined) {
  const estimate = forecast?.presets.map((p) => p.estimates?.[id]).find((v) => v != null);
  if (estimate != null) return estimate;
  const free = i.spaceByArea?.[id]?.freeBytes ?? null;
  return free === 0 && i.bindings.find((b) => b.fs_uuid === id)?.striped ? null : free;
}

function sharedSpace(i: Inventory, preset: SmartPreset, areas: string[], forecast: SpaceForecast): Space | null {
  const entry = forecast.presets.find((p) => p.capacity.preset === preset);
  if (!entry) return null;
  const { allocatableBytes, reservedBytes } = entry.capacity;
  const copies = minimum[preset];
  const total = i.members.reduce((n, m) => n + m.disk.sizeBytes, 0);
  const ready = sum(areas.map((id) => freeIn(i, id, forecast)));
  const room = allocatableBytes + (ready ?? 0);
  const left = Object.entries(entry.witness && forecast.available ? forecast.available : {})
    .map(([member, bytes]) => ({ member, bytes: bytes - (entry.witness?.find((w) => w.member === member)?.extents ?? 0) * EXTENT }))
    .filter((d) => d.bytes > 0);
  const over = left.reduce((n, d) => n + d.bytes, 0);
  // Space is given out in large steps, so a small remainder on some disks is normal.
  const stuck = copies > 1 && over >= total / 20 ? over : 0;
  const parts: Space["parts"] = [
    { kind: "files", bytes: room },
    { kind: "copies", bytes: room * (copies - 1) },
    { kind: "rest", bytes: Math.max(0, total - room * copies - reservedBytes - stuck) },
    { kind: "stuck", bytes: stuck, disks: left.sort((a, b) => b.bytes - a.bytes).map((d) => d.member) },
    { kind: "reserve", bytes: reservedBytes },
  ];
  return { room, ready, parts: parts.filter((p) => p.bytes > 0) };
}

function ownSpace(i: Inventory, areas: string[], forecast: SpaceForecast | null | undefined): Space | null {
  const total = sum(areas.map((id) => i.spaceByArea?.[id]?.totalBytes));
  const free = sum(areas.map((id) => freeIn(i, id, forecast)));
  if (!total || free == null) return null;
  const parts: Space["parts"] = [
    { kind: "free", bytes: free },
    { kind: "rest", bytes: Math.max(0, total - free) },
  ];
  return { room: free, parts: parts.filter((p) => p.bytes > 0) };
}

/** The kinds of protection that folders of this pool use, with what is known about each. */
export function protectionTypes(i: Inventory, gone: string[], forecast: SpaceForecast | null | undefined): ProtectionType[] {
  const folders = i.folders.filter((f) => !f.retainedUntil);
  const found = new Map<ProtectionType["key"], { id: string; about: NonNullable<ReturnType<typeof describe>> }[]>();
  for (const id of new Set(folders.map((f) => f.area))) {
    const about = describe(i, id);
    if (about) found.set(about.key, [...(found.get(about.key) ?? []), { id, about }]);
  }
  return ORDER.flatMap((key) => {
    const group = found.get(key);
    if (!group) return [];
    const areas = group.map((g) => g.id);
    const own = folders.filter((f) => areas.includes(f.area));
    const members = [...new Set(group.flatMap((g) => g.about.members))];
    const missing = members.filter((m) => gone.includes(m));
    const layouts = areas.map((id) => folderLayout(i, id));
    const preset = key === "safe" || key === "superSafe" || key === "fast" ? key : null;
    const copies = preset ? minimum[preset] : 1;
    const readable = layouts.every((l) => l.readable);
    const shut = areas.filter((_, n) => !layouts[n].readable);
    const complete = new Set(shut.map((id) => filesOnDisks(i, id)));
    const saves = readable && group.every((g) => g.about.writable) && own.every((f) => !f.editingHold && f.canEdit !== false);
    // Without a check nothing says how many copies are good, but the lost disks bound it.
    const spare = least(group.map((g) => {
      if (g.about.spare != null) return g.about.spare;
      return preset && copies - 1 - g.about.members.filter((m) => gone.includes(m)).length <= 0 ? 0 : null;
    }));
    const legs = areas.length === 1 && (preset || key === "unsafe") ? members.map((m) => forecast?.available?.[m]) : [];
    const cached = i.cacheAttachments?.some((c) => areas.some((id) => c.homeId === id.replaceAll("-", "") || c.originUuid === id));
    return [{
      key,
      areas,
      folders: own.map((f) => f.name),
      members,
      missing,
      givenUp: missing.length > 0 && missing.every((m) => i.retired?.some((r) => r.records_guid === m)),
      copies,
      spare,
      readable,
      growing: layouts.some((l) => l.growing),
      saves,
      closed: own.filter((f) => shut.includes(f.area)).map((f) => f.name),
      complete: complete.size === 1 ? [...complete][0] : null,
      outlook: group.map((g) => g.about.outlook).find((o) => o) ?? null,
      space: missing.length || !readable ? null : preset ? (forecast ? sharedSpace(i, preset, areas, forecast) : null) : ownSpace(i, areas, forecast),
      adds: legs.length && !cached && legs.every((v) => v != null) ? (Math.max(0, Math.min(...(legs as number[])) - GROW_MARGIN) * legs.length) / copies : null,
    }];
  });
}
