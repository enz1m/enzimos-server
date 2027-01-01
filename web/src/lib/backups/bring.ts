import type { Source } from "../settings/cloudRestore";
import type { CloudJob } from "./model";
import type { LocalPlace } from "./overview";

export type Use = { kind: string; name?: string; write?: boolean | null };
export type Person = { uid: string; number?: number | null; name: string; edit: boolean; here?: boolean };
/** Somebody who had a folder in the backup. */
export type Had = { name: string; edit: boolean };
export type Smart = { kind?: string; people?: Person[] };
export type Found = {
  id: string;
  name: string | null;
  path: string | null;
  place: string | null;
  bytes: number | null;
  time?: string;
  snapshot?: string;
  unreadable?: boolean;
  removed?: boolean;
  uses?: Use[];
  people?: Had[];
  agreed?: string;
  smart?: Smart;
};
export type Contents = {
  server: string;
  snapshot: string;
  time: string;
  items: Found[];
  copies: { snapshot: string; time: string; host: string }[];
};
export type Part = {
  id: string;
  name: string | null;
  place: string;
  bytes: number | null;
  time: string;
  state: "waits" | "back" | "kept" | "failed";
  error?: string;
  /** Bytes its pool needs more. */
  missing?: number;
  smart?: Smart;
  people?: Had[];
  result?: { opens?: { pool: string; folder: string }; shared?: boolean; absent?: string[]; kind?: string; bytes?: number; badCount?: number; bad?: string[]; without?: boolean; shortDisk?: boolean; approve?: boolean; removed?: boolean; uses?: Use[] } | true;
};
export type Bring = { since: number; ended: number | null; ending?: boolean; items: Part[]; rest?: Rest | null };
export type Rest = { stayed: { id: string; name: string; path: string | null; time?: string | null }[]; unsaved: string[]; pools: string[]; skipped: boolean };

// Only unshared destinations have a folder ID. A share name may now point elsewhere.
export const needsShare = (item: Part, sources: Source[]) =>
  item.state === "back" &&
  (typeof item.result === "object" && item.result.shared !== undefined
    ? item.result.shared === false && !sources.some((s) => s.id.startsWith("smart:") && s.path === `/srv/pools/${item.place}`)
    : /^(share|smart):/.test(item.id) && sources.some((s) => s.id === `folder:${item.place}`));
/** What sharing a folder again starts with. */
export type Again = { folder: string; name: string; people: Had[] };
export const again = (item: Part): Again | undefined =>
  typeof item.result === "object" && item.result.shared !== undefined
    ? undefined
    : { folder: item.place, name: item.id.startsWith("share:") ? item.id.slice(6) : "", people: item.people ?? [] };

export const poolOf = (place: string) => place.split("/")[0];
export const isFolder = (id: string) => /^(share|folder|smart):/.test(id);
/** Whether a pool can take this at all. */
export const smartName = (place: string, date?: string) => {
  const name = place.split("/").slice(1).join("/");
  const final = date ? name.slice(0, 21).replace(/-+$/, "") + "-" + date.slice(0, 10) : name;
  return /^[a-z][a-z0-9_-]{0,31}$/.test(final);
};
export const takes = (p: LocalPlace, id: string) => !p.disk && (!isFolder(id) || !p.apps);
/** What protects a folder on a Smart Pool. Any other kind becomes Safe there. */
export const kindOn = (p: LocalPlace, i: { smart?: Smart }) => {
  const kind = i.smart?.kind === "doubleParity" ? "parity" : i.smart?.kind;
  return kind && p.smart?.[kind] !== undefined ? kind : "safe";
};
export const kindText = (kind: string) => (kind === "doubleParity" ? "smart-parity-double" : kind === "parity" ? "bring-kind-parity" : `folder-level-${{ single: "unsafe", fastMirror: "superFast" }[kind] ?? kind}`);
export const isApp = (id: string) => /^(app|custom):/.test(id);
export const nameOf = (i: { id: string; name: string | null }) => i.name ?? i.id.split(/[:/]/).pop()!;
export function useText(u: Use, items: Found[] = []) {
  const folder = u.kind === "folder" && u.name?.startsWith("smart:") ? items.find((i) => i.id === u.name) : undefined;
  return [`bring-use-${u.kind}`, { name: folder?.place ?? u.name ?? "", write: u.write == null ? "unknown" : u.write ? "yes" : "no" }] as const;
}
const FULL = ["everything", "root", "network", "programs", "device", "server"];
export const isFull = (i: Found) => i.id.startsWith("custom:") && !!i.uses?.some((u) => FULL.includes(u.kind));
export const isWide = (i: Found) => !!i.uses?.some((u) => u.write || !["folder", "image", "port", "command", "variables"].includes(u.kind));
export const able = (i: Found) => !!(i.snapshot && i.path && i.place && !i.unreadable) && /^(share|folder|smart|app|custom|vm):/.test(i.id);
const same = (i: Found, s: Source) => s.path === i.path || (s.id === i.id && !(i.path && i.id.startsWith("share:")));
export const isHere = (i: Found, sources: Source[]) => sources.some((s) => same(i, s));
/** Whether the app was removed and only its data is still here. */
export const onlyData = (i: Found, sources: Source[]) => isApp(i.id) && isHere(i, sources) && sources.every((s) => s.removed || !same(i, s));

/** Where it goes, if that is a pool that is here. */
export const goesTo = (i: Found, places: LocalPlace[], moves: Record<string, string>) => {
  const old = poolOf(i.place!);
  const name = moves[old] ?? old;
  return places.find((p) => !p.disk && p.name === name && takes(p, i.id)) ?? places.find((p) => !p.disk && p.name === name);
};

export function wanted(items: Found[], sources: Source[], moves: Record<string, string>, beside: boolean, places: LocalPlace[] = []) {
  return items.flatMap((i) => {
    const here = isHere(i, sources);
    const pool = moves[poolOf(i.place!)];
    const to = goesTo(i, places, moves);
    if ((isFolder(i.id) && to?.smart && !smartName(i.place!, here && beside ? i.time : undefined)) || pool === "" || (to && !takes(to, i.id)) || (here && (!beside || isApp(i.id)))) return [];
    const place = pool && [pool, ...i.place!.split("/").slice(1)].join("/");
    const people = isFolder(i.id) && to?.smart ? i.smart?.people : undefined;
    return [{ id: i.id, ...(people?.length && people.every((p) => p.here) ? { people } : {}), ...(place ? { place } : {}), ...(here ? { beside } : {}), ...(i.agreed ? { agreed: i.agreed } : {}) }];
  });
}

/** Seconds until everything is back, or null while nobody can tell. */
export function timeLeft(bring: Bring, now: string | null | undefined, job: CloudJob | undefined, nowSec: number): number | null {
  const open = bring.items.filter((i) => i.state === "back" || i.state === "waits");
  if (open.some((i) => i.bytes === null)) return null;
  const share = (i: Part) => (i.state === "back" ? 1 : i.id === now && job?.total ? Math.min(1, job.bytes / job.total) : 0);
  const total = open.reduce((n, i) => n + i.bytes!, 0);
  const done = open.reduce((n, i) => n + i.bytes! * share(i), 0);
  const spent = nowSec - bring.since;
  return spent < 60 || done <= 0 ? null : ((total - done) * spent) / done;
}
