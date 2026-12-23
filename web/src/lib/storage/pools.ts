import type { Disk } from "../api/generated/Disk";
import type { Pool } from "../api/generated/Pool";
import type { StorageDisk } from "../api/generated/StorageDisk";
import type { BurnIn } from "../api/client";
import type { Pool as SmartPool } from "./smart";

export function diskTemperature(disk: Disk, reading?: number | null): number | undefined {
  const valid = (value?: number | null) => disk.health === "unknown" && value === 0 ? undefined : value;
  return valid(reading) ?? valid(disk.temperatureCelsius) ?? undefined;
}

export function diskReadings(disk: Disk): Disk {
  return diskTemperature(disk) !== disk.temperatureCelsius
    ? { ...disk, temperatureCelsius: undefined }
    : disk;
}

export type DiskWithSlot = Disk & { slot?: number | null };

/** Returns the numeric enclosure slot when present (0 is valid), or null when absent/ambiguous. */
export function diskSlot(disk: DiskWithSlot | null | undefined): number | null {
  return typeof disk?.slot === "number" && Number.isFinite(disk.slot) ? disk.slot : null;
}

export function formatDiskSlot(disk: DiskWithSlot | null | undefined): string {
  const slot = diskSlot(disk);
  return slot != null ? `Bay ${slot}` : "";
}

const isDiskEligible = (d: StorageDisk) => d.role.kind === "empty" && !!d.byId && !d.identityShared;
const smartNameOf = (p: SmartPool) =>
  p.inventory?.name ?? p.decision?.review?.confirm ?? p.provision?.confirm ?? p.job?.name ?? p.pool;
const isSmartWritable = (p: SmartPool) =>
  p.recordState === "enrolled" &&
  p.recovery.action === "none" &&
  !p.job &&
  p.inventory?.health === "ok" &&
  p.inventory.areas.length > 0 &&
  p.inventory.areas.every((a) => a.readable === true && a.writable === true);

export type PoolFilter = "all" | "attention";
export type DiskFilter = "all" | "attention" | "free";

export type RebuildInfo = {
  active: boolean;
  percent: number | null;
  kind: "rebuild" | "scrub" | "activity";
  title: string;
  reassurance: string;
  detail: string;
  eta: string | null;
  speed: string | null;
  history?: number[];
  tone: "warning" | "accent";
};

export type CapacitySegment = {
  id: string;
  label: string;
  bytes: number;
  percent: number;
  color: string;
};

const SEGMENT_COLORS = [
  "var(--enz-accent)",
  "var(--enz-success)",
  "#7c3aed",
  "#0891b2",
  "var(--enz-text-subtle)",
];

/** Extracts a 0–100 percentage from a percentage string ("64.2% done") or sector fraction ("640000 / 1000000"). */
export function parseProgressPercent(text?: string | null): number | null {
  if (!text) return null;
  const pct = text.match(/(\d+(?:\.\d+)?)\s*%/);
  if (pct) {
    const value = Number(pct[1]);
    if (!Number.isFinite(value)) return null;
    return Math.max(0, Math.min(100, Math.round(value)));
  }
  const frac = text.match(/(\d+)\s*\/\s*(\d+)/);
  if (frac) {
    const done = Number(frac[1]);
    const total = Number(frac[2]);
    if (Number.isFinite(done) && Number.isFinite(total) && total > 0) {
      return Math.max(0, Math.min(100, Math.round((done / total) * 100)));
    }
  }
  return null;
}

export function formatBytesPerSecond(bps?: number | null): string | null {
  if (bps == null || !Number.isFinite(bps) || bps < 0) return null;
  if (bps === 0) return "0 B/s";
  const units = ["B/s", "KB/s", "MB/s", "GB/s", "TB/s"];
  let value = bps;
  let idx = 0;
  while (value >= 1000 && idx < units.length - 1) {
    value /= 1000;
    idx++;
  }
  return `${value >= 100 || idx === 0 ? Math.round(value) : value.toFixed(1)} ${units[idx]}`;
}

export function formatDurationSeconds(seconds?: number | null): string | null {
  if (seconds == null || !Number.isFinite(seconds) || seconds < 0) return null;
  const total = Math.round(seconds);
  if (total < 60) return "< 1m";
  const days = Math.floor(total / 86400);
  const hours = Math.floor((total % 86400) / 3600);
  const mins = Math.floor((total % 3600) / 60);
  const parts: string[] = [];
  if (days > 0) parts.push(`${days}d`);
  if (hours > 0) parts.push(`${hours}h`);
  if (mins > 0 && days === 0) parts.push(`${mins}m`);
  return parts.join(" ") || "< 1m";
}

/** Extracts an ETA phrase from a ZFS/md progress string if present. */
export function parseEta(text?: string | null): string | null {
  if (!text) return null;
  const toGo = text.match(/(\d+\s*d(?:ays?)?\s*)?(\d+\s*h(?:ours?|r)?\s*)?(\d+\s*m(?:in)?)\s+(?:to go|remaining|left)/i);
  if (toGo) return toGo[0].replace(/\s+(?:to go|remaining|left)$/i, "").trim();
  const hms = text.match(/\b(\d{1,2}:\d{2}:\d{2})\s+(?:to go|remaining|left)/i);
  if (hms) return hms[1];
  return null;
}

/** Extracts a throughput rate (e.g. "148 MB/s" or "148M/s") if present. */
export function parseRate(text?: string | null): string | null {
  if (!text) return null;
  const rate = text.match(/(\d+(?:\.\d+)?)\s*(?:[KMGT]i?B?\/s)/i);
  return rate ? rate[0] : null;
}

export function isPoolLocked(pool: Pool): boolean {
  return Boolean(pool.locked) || pool.health === "locked";
}

/** Not open, though not because it needs a key: its size and folders can't be read. */
export function isPoolClosed(pool: Pool): boolean {
  return !isPoolLocked(pool) && pool.sizeBytes === 0;
}

export function classicRebuildInfo(pool: Pool): RebuildInfo | null {
  const activity = pool.activity?.trim();
  if (activity) {
    const percent = parseProgressPercent(activity);
    const isRebuild = /resilver|rebuild|reconstruct|expand|recover/i.test(activity);
    return {
      active: true,
      percent,
      kind: isRebuild ? "rebuild" : "activity",
      title: isRebuild ? "Rebuilding pool" : "Pool activity in progress",
      reassurance:
        !pool.lockReason && (pool.health === "degraded" || pool.health === "online")
          ? "Your files remain online and readable while redundancy is restored."
          : "Background storage work is running on this pool.",
      detail: activity,
      eta: parseEta(activity),
      speed: parseRate(activity),
      tone: pool.health === "degraded" || isRebuild ? "warning" : "accent",
    };
  }
  const runningCheck = pool.checks.find((c) => c.running);
  if (runningCheck) {
    const percent = parseProgressPercent(runningCheck.detail);
    return {
      active: true,
      percent,
      kind: "scrub",
      title: runningCheck.kind === "sync" ? "Parity update in progress" : "Scrub in progress",
      reassurance: "Your files remain online and readable while data integrity is checked.",
      detail: runningCheck.detail || "Checking pool data in the background.",
      eta: parseEta(runningCheck.detail),
      speed: parseRate(runningCheck.detail),
      tone: "accent",
    };
  }
  return null;
}

export function smartRebuildInfo(pool: SmartPool): RebuildInfo | null {
  const inv = pool.inventory;
  const ps = inv?.paritySetStatus?.find((s) => s.rebuilding);
  if (ps) {
    const raw = ps.rebuildProgress ?? ps.nextAction ?? "Rebuilding parity set";
    const percent = parseProgressPercent(raw);
    const speed = formatBytesPerSecond(ps.rebuildBytesPerSecond) ?? parseRate(raw);
    const eta = formatDurationSeconds(ps.rebuildEtaSeconds) ?? parseEta(raw);
    const history = (ps.rebuildHistory ?? []).map((h) => h.bytesPerSecond);
    return {
      active: true,
      percent,
      kind: "rebuild",
      title: "Rebuilding parity set",
      reassurance: ps.mounted
        ? "Your files remain online and readable while parity is restored."
        : "Parity rebuild is in progress.",
      detail: raw,
      eta,
      speed,
      history: history.length > 1 ? history : undefined,
      tone: ps.state === "ready" ? "accent" : "warning",
    };
  }
  const fm = inv?.fastMirrorStatus?.find((m) => m.rebuilding);
  if (fm) {
    const raw = fm.rebuildProgress ?? fm.warning ?? "Rebuilding Fast mirror";
    const percent = parseProgressPercent(raw);
    const speed = formatBytesPerSecond(fm.rebuildBytesPerSecond) ?? parseRate(raw);
    const eta = formatDurationSeconds(fm.rebuildEtaSeconds) ?? parseEta(raw);
    const history = (fm.rebuildHistory ?? []).map((h) => h.bytesPerSecond);
    return {
      active: true,
      percent,
      kind: "rebuild",
      title: "Rebuilding Fast mirror",
      reassurance: fm.mounted
        ? "Your files remain online and readable while the mirror catches up."
        : "Mirror recovery is in progress.",
      detail: raw,
      eta,
      speed,
      history: history.length > 1 ? history : undefined,
      tone: fm.degraded ? "warning" : "accent",
    };
  }
  if (inv?.activeIntentJob) {
    const raw = inv.activeIntentJob.progress || inv.activeIntentJob.kind;
    const percent = parseProgressPercent(raw);
    return {
      active: true,
      percent,
      kind: "activity",
      title: "Storage task in progress",
      reassurance: "Background Smart Pool work is running.",
      detail: raw,
      eta: parseEta(raw),
      speed: parseRate(raw),
      tone: "accent",
    };
  }
  return null;
}

export function displayedPoolHealth(pool: Pool): string {
  return pool.health === "online" && pool.replaceable.length ? "degraded" : pool.health;
}

export function classicNeedsAttention(pool: Pool): boolean {
  return (
    isPoolLocked(pool) ||
    pool.health !== "online" ||
    pool.replaceable.length > 0 ||
    pool.parity?.mode === "none" ||
    Boolean(pool.activity) ||
    pool.checks.some((c) => c.lastResult === "failed")
  );
}

export function smartNeedsAttention(pool: SmartPool): boolean {
  const inv = pool.inventory;
  return (
    !isSmartWritable(pool) ||
    Boolean(pool.checkFindings?.problem || pool.checkFindings?.mayBeDamaged || pool.checkFindings?.unchecked?.length) ||
    Boolean(pool.findings && (pool.findings.unsaved || pool.findings.damaged + pool.findings.unchecked + pool.findings.unlisted)) ||
    Boolean(inv?.quarantinedReason) ||
    Boolean(inv?.parityQuarantinedReason) ||
    Boolean(inv?.fastMirrorStatus?.some((fm) => fm.degraded || !fm.mounted || fm.rebuilding || fm.unchecked)) ||
    Boolean(inv?.cacheStatus?.some((c) => c.degraded || c.bypassed || c.fenced)) ||
    Boolean(inv?.paritySetStatus?.some((ps) => ps.state !== "ready" || !ps.writable || ps.unresolvedScrub))
  );
}

export function classicCapacitySegments(pool: Pool): CapacitySegment[] {
  const total = Math.max(pool.sizeBytes, 1);
  if (!pool.usedBytes) return [];
  // ZFS used includes every descendant of the dataset.
  const sorted = pool.datasets
    .filter((d) => d.usedBytes > 0 && (pool.kind !== "zfs" || d.name.split("/").length === 2))
    .sort((a, b) => b.usedBytes - a.usedBytes);

  const top = sorted.slice(0, 3);
  const restBytes = pool.usedBytes - top.reduce((sum, d) => sum + d.usedBytes, 0);
  if (restBytes < 0) return [];
  const segments: CapacitySegment[] = top.map((d, idx) => ({
    id: d.name,
    label: d.name.split("/").slice(1).join("/") || d.name,
    bytes: d.usedBytes,
    percent: Math.min(100, (d.usedBytes / total) * 100),
    color: SEGMENT_COLORS[idx % SEGMENT_COLORS.length],
  }));
  if (restBytes > 0) {
    segments.push({
      id: "__other__",
      label: "Other",
      bytes: restBytes,
      percent: Math.min(100, (restBytes / total) * 100),
      color: SEGMENT_COLORS[4],
    });
  }
  return segments;
}

export function filterClassicPools(pools: Pool[], query: string, filter: PoolFilter): Pool[] {
  const q = query.trim().toLowerCase();
  return pools.filter((p) => {
    if (filter === "attention" && !classicNeedsAttention(p)) return false;
    if (!q) return true;
    const hay = [p.name, p.kind, p.layout, p.path, ...p.datasets.map((d) => d.name)].join(" ").toLowerCase();
    return hay.includes(q);
  });
}

export function filterSmartPools(pools: SmartPool[], query: string, filter: PoolFilter): SmartPool[] {
  const q = query.trim().toLowerCase();
  return pools.filter((p) => {
    if (filter === "attention" && !smartNeedsAttention(p)) return false;
    if (!q) return true;
    const hay = [
      smartNameOf(p),
      "smart",
      ...(p.inventory?.folders.map((f) => f.name) ?? []),
      ...(p.inventory?.members.map((m) => `${m.disk.model} ${m.disk.serial}`) ?? []),
    ]
      .join(" ")
      .toLowerCase();
    return hay.includes(q);
  });
}

export function diskNeedsAttention(disk: StorageDisk, burnIn?: BurnIn): boolean {
  return (
    disk.disk.health === "attention" ||
    disk.disk.health === "failing" ||
    burnIn?.result === "failed" ||
    burnIn?.result === "incomplete"
  );
}

export function filterDisks(
  disks: StorageDisk[],
  query: string,
  filter: DiskFilter,
  burnIns: BurnIn[] = [],
): StorageDisk[] {
  const q = query.trim().toLowerCase();
  const byId = new Map(burnIns.map((b) => [b.disk, b]));
  return disks.filter((d) => {
    const burn = byId.get(d.disk.id);
    const testing = Boolean(burn && !burn.finished);
    if (filter === "free" && !(isDiskEligible(d) && !testing)) return false;
    if (filter === "attention" && !diskNeedsAttention(d, burn)) return false;
    if (!q) return true;
    const hay = [
      d.disk.name,
      d.disk.model,
      d.disk.serial,
      d.disk.transport,
      d.role.kind,
      d.role.kind === "pool" ? d.role.pool : "",
      d.role.kind === "inUse" ? d.role.reason : "",
    ]
      .join(" ")
      .toLowerCase();
    return hay.includes(q);
  });
}

export function formatPowerOnHours(hours?: number | null): string {
  if (hours == null || !Number.isFinite(hours)) return "—";
  if (hours < 48) return `${hours} h`;
  if (hours < 24 * 365) return `${Math.round(hours / 24)} d`;
  return `${(hours / 8766).toFixed(1)} yr`;
}

/**
 * Filter candidate empty disks for replacing a Classic pool member using the
 * server-supplied minimum size (`replaceableMinBytes`). If the server did not
 * supply a minimum for that member, return all empty disks and let the server
 * validate.
 */
export function eligibleReplacementDisks(
  pool: Pick<Pool, "replaceableMinBytes"> | null | undefined,
  replaceOld: string,
  empty: StorageDisk[],
): StorageDisk[] {
  const minBytes = replaceOld ? pool?.replaceableMinBytes?.[replaceOld] : undefined;
  if (minBytes == null || minBytes <= 0) return empty;
  return empty.filter((d) => d.disk.sizeBytes >= minBytes);
}
