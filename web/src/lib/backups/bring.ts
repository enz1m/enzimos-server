// Bringing back whole folders, apps and virtual machines from a backup.
import type { Source } from "../settings/cloudRestore";
import type { CloudJob } from "./model";

/** Something an app or a virtual machine may use. */
export type Use = { kind: string; name?: string; write?: boolean | null };
/** What a backup holds. */
export type Found = {
  id: string;
  name: string | null;
  path: string | null;
  /** Where it was, as `pool/name`. */
  place: string | null;
  bytes: number | null;
  time?: string;
  snapshot?: string;
  /** Its own list can't be read, so nobody knows where it was. */
  unreadable?: boolean;
  /** What the app may use, and what to send back once somebody allowed it. */
  uses?: Use[];
  agreed?: string;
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
  result?: { bytes?: number; badCount?: number; bad?: string[]; without?: boolean; approve?: boolean; uses?: Use[] } | true;
};
export type Bring = { since: number; ended: number | null; ending?: boolean; items: Part[]; rest?: Rest | null };
/** What the backup names and the list leaves out. */
export type Rest = { stayed: { id: string; name: string; path: string | null; time?: string | null }[]; unsaved: string[]; pools: string[]; skipped: boolean };

// Only unshared destinations have a folder ID. A share name may now point elsewhere.
export const needsShare = (item: Part, sources: Source[]) =>
  item.state === "back" && item.id.startsWith("share:") && sources.some((s) => s.id === `folder:${item.place}`);

export const poolOf = (place: string) => place.split("/")[0];
export const isApp = (id: string) => /^(app|custom):/.test(id);
export const nameOf = (i: { id: string; name: string | null }) => i.name ?? i.id.split(/[:/]/).pop()!;
/** The text for it, and what goes in there. */
export const useText = (u: Use) => [`bring-use-${u.kind}`, { name: u.name ?? "", write: u.write == null ? "unknown" : u.write ? "yes" : "no" }] as const;
const FULL = ["everything", "root", "network", "programs", "device", "server"];
/** An own app like that stays off until somebody gives it full access again. */
export const isFull = (i: Found) => i.id.startsWith("custom:") && !!i.uses?.some((u) => FULL.includes(u.kind));
/** Whether an app may do more than what most apps do. */
export const isWide = (i: Found) => !!i.uses?.some((u) => u.write || !["folder", "image", "port", "command", "variables"].includes(u.kind));
/** Whether the server can bring it back by itself. */
export const able = (i: Found) => !!(i.snapshot && i.path && i.place && !i.unreadable) && /^(share|folder|smart|app|custom|vm):/.test(i.id);
export const isHere = (i: Found, sources: Source[]) => sources.some((s) => s.path === i.path || (s.id === i.id && !(i.path && i.id.startsWith("share:"))));

/** The request: `moves` says where the things of a missing pool go, "" for not now. */
export function wanted(items: Found[], sources: Source[], moves: Record<string, string>, beside: boolean) {
  return items.flatMap((i) => {
    const here = isHere(i, sources);
    const pool = moves[poolOf(i.place!)];
    if (pool === "" || (here && (!beside || isApp(i.id)))) return [];
    const place = pool && [pool, ...i.place!.split("/").slice(1)].join("/");
    return [{ id: i.id, ...(place ? { place } : {}), ...(here ? { beside } : {}), ...(i.agreed ? { agreed: i.agreed } : {}) }];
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
