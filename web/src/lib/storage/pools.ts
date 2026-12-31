import type { Disk } from "../api/generated/Disk";
import type { Pool } from "../api/generated/Pool";
import type { StorageDisk } from "../api/generated/StorageDisk";
import type { BurnIn } from "../api/client";
import type { FastMirrorStatus, Pool as SmartPool } from "./smart";
import { driveName } from "./drives.ts";

type Text = (key: string, args?: Record<string, string | number>) => string;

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

export function diskSlot(disk: DiskWithSlot | null | undefined): number | null {
  return typeof disk?.slot === "number" && Number.isFinite(disk.slot) ? disk.slot : null;
}

export function formatDiskSlot(disk: DiskWithSlot | null | undefined, t: Text): string {
  const slot = diskSlot(disk);
  return slot != null ? t("disk-bay", { slot }) : "";
}

const isDiskEligible = (d: StorageDisk) => d.role.kind === "empty" && !!d.byId && !d.identityShared;
const smartNameOf = (p: SmartPool) =>
  p.inventory?.name ?? p.decision?.review?.confirm ?? p.provision?.confirm ?? p.job?.name ?? p.pool;
const isSmartWritable = (p: SmartPool) =>
  p.recordState === "enrolled" &&
  p.recovery.action === "none" &&
  !p.job &&
  p.inventory?.health === "ok" &&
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

export function formatDurationSeconds(seconds: number | null | undefined, t: Text): string | null {
  if (seconds == null || !Number.isFinite(seconds) || seconds < 0) return null;
  const total = Math.round(seconds);
  if (total < 60) return t("duration-short-minute");
  const days = Math.floor(total / 86400);
  const hours = Math.floor((total % 86400) / 3600);
  const mins = Math.floor((total % 3600) / 60);
  const parts: string[] = [];
  if (days > 0) parts.push(t("duration-short-days", { count: days }));
  if (hours > 0) parts.push(t("duration-short-hours", { count: hours }));
  if (mins > 0 && days === 0) parts.push(t("duration-short-minutes", { count: mins }));
  return parts.join(" ") || t("duration-short-minute");
}

export function parseEta(text?: string | null): string | null {
  if (!text) return null;
  const toGo = text.match(/(\d+\s*d(?:ays?)?\s*)?(\d+\s*h(?:ours?|r)?\s*)?(\d+\s*m(?:in)?)\s+(?:to go|remaining|left)/i);
  if (toGo) return toGo[0].replace(/\s+(?:to go|remaining|left)$/i, "").trim();
  const hms = text.match(/\b(\d{1,2}:\d{2}:\d{2})\s+(?:to go|remaining|left)/i);
  if (hms) return hms[1];
  return null;
}

export function parseRate(text?: string | null): string | null {
  if (!text) return null;
  const rate = text.match(/(\d+(?:\.\d+)?)\s*(?:[KMGT]i?B?\/s)/i);
  return rate ? rate[0] : null;
}

export function isPoolLocked(pool: Pool): boolean {
  return Boolean(pool.locked) || pool.health === "locked";
}

/** Whether a dataset's mount point is a real path that isn't in a pool's folder. */
export const belongsElsewhere = (path = "") => path.startsWith("/") && !path.startsWith("/srv/pools/");

/** Not open, though not because it needs a key: its size and folders can't be read. */
export function isPoolClosed(pool: Pool): boolean {
  return !isPoolLocked(pool) && pool.sizeBytes === 0;
}

export function classicRebuildInfo(pool: Pool, t: Text): RebuildInfo | null {
  if (pool.health === "suspended") return null;
  const activity = pool.activity?.trim();
  if (activity) {
    const percent = parseProgressPercent(activity);
    const isRebuild = /resilver|rebuild|reconstruct|expand|recover/i.test(activity);
    return {
      active: true,
      percent,
      kind: isRebuild ? "rebuild" : "activity",
      title: t(isRebuild ? "pool-rebuild-title" : "pool-activity-title"),
      reassurance:
        !pool.lockReason && (pool.health === "degraded" || pool.health === "online")
          ? t("pool-rebuild-body")
          : t("pool-activity-body"),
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
      title: t(runningCheck.kind === "sync" ? "pool-parity-update-title" : "pool-scrub-title"),
      reassurance: t("pool-scrub-body"),
      detail: runningCheck.detail || t("pool-scrub-detail"),
      eta: parseEta(runningCheck.detail),
      speed: parseRate(runningCheck.detail),
      tone: "accent",
    };
  }
  return null;
}

export function newDiskTitle(fm: FastMirrorStatus, t: Text): string {
  const percent = fm.preparing ?? parseProgressPercent(fm.rebuildProgress ?? "");
  const title = t(fm.preparing != null ? "smart-new-disk-prepare" : "smart-new-disk-copy");
  return percent == null ? title : `${title} · ${percent}%`;
}

export function smartRebuildInfo(pool: SmartPool, t: Text): RebuildInfo | null {
  if (pool.reshape?.beside && !pool.reshape.problem) {
    return {
      active: true,
      percent: pool.reshape.percent ?? null,
      kind: "activity",
      title: t("smart-swap-title"),
      reassurance: t("smart-swap-stays"),
      detail: t(`smart-swap-${pool.reshape.stage}`),
      eta: null,
      speed: null,
      tone: "accent",
    };
  }
  const inv = pool.inventory;
  const ps = inv?.paritySetStatus?.find((s) => s.rebuilding);
  if (ps) {
    const raw = ps.rebuildProgress ?? ps.nextAction ?? t("smart-rebuild-parity-title");
    const percent = parseProgressPercent(raw);
    const speed = formatBytesPerSecond(ps.rebuildBytesPerSecond) ?? parseRate(raw);
    const eta = formatDurationSeconds(ps.rebuildEtaSeconds, t) ?? parseEta(raw);
    const history = (ps.rebuildHistory ?? []).map((h) => h.bytesPerSecond);
    return {
      active: true,
      percent,
      kind: "rebuild",
      title: t("smart-rebuild-parity-title"),
      reassurance: ps.mounted
        ? t("smart-rebuild-parity-body")
        : t("smart-rebuild-parity-closed"),
      detail: raw,
      eta,
      speed,
      history: history.length > 1 ? history : undefined,
      tone: ps.state === "ready" ? "accent" : "warning",
    };
  }
  const preparing = inv?.fastMirrorStatus?.find((m) => m.preparing != null);
  if (preparing) {
    return {
      active: true,
      percent: preparing.preparing ?? null,
      kind: "activity",
      title: t("smart-new-disk-prepare"),
      reassurance: t("smart-new-disk-body"),
      detail: "",
      eta: null,
      speed: null,
      tone: "warning",
    };
  }
  const fm = inv?.fastMirrorStatus?.find((m) => m.rebuilding);
  if (fm) {
    const raw = fm.rebuildProgress ?? fm.warning ?? t("smart-rebuild-mirror-title");
    const percent = parseProgressPercent(raw);
    const speed = formatBytesPerSecond(fm.rebuildBytesPerSecond) ?? parseRate(raw);
    const eta = formatDurationSeconds(fm.rebuildEtaSeconds, t) ?? parseEta(raw);
    const history = (fm.rebuildHistory ?? []).map((h) => h.bytesPerSecond);
    return {
      active: true,
      percent,
      kind: "rebuild",
      title: t(fm.newDisk ? "smart-new-disk-copy" : "smart-rebuild-mirror-title"),
      reassurance: t(fm.newDisk ? "smart-new-disk-body" : fm.mounted ? "smart-rebuild-mirror-body" : "smart-rebuild-mirror-closed"),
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
      title: t("smart-task-title"),
      reassurance: t("smart-task-body"),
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

export function silentMember(pool: Pool, disks: StorageDisk[]): boolean {
  return pool.kind === "zfs" && disks.some((d) => d.silent && pool.disks.includes(d.disk.id));
}

export function classicNeedsAttention(pool: Pool, disks: StorageDisk[] = []): boolean {
  return (
    isPoolLocked(pool) ||
    silentMember(pool, disks) ||
    pool.health !== "online" ||
    pool.replaceable.length > 0 ||
    pool.parity?.mode === "none" ||
    Boolean(pool.goneFiles) ||
    Boolean(pool.activity) ||
    pool.checks.some((c) => c.lastResult === "failed")
  );
}

export function reopeningFolders(pool: SmartPool): boolean {
  return Boolean(pool.inventory?.paritySetStatus?.some((ps) => ps.shortRecovery) ||
    pool.inventory?.folders?.some((f) => !f.retainedUntil && f.editingHold === "reopening"));
}

export function smartNeedsAttention(pool: SmartPool): boolean {
  const inv = pool.inventory;
  if (pool.recordState === "opening") return false;
  return (
    !isSmartWritable(pool) ||
    Boolean(inv?.activeExpandJob?.missingMembers?.length) ||
    Boolean(pool.checkFindings?.problem || pool.checkFindings?.mayBeDamaged || pool.checkFindings?.unchecked?.length) ||
    Boolean(pool.findings && (pool.findings.unsaved || pool.findings.damaged + pool.findings.unchecked + pool.findings.unlisted)) ||
    Boolean(inv?.folders?.some((f) => !f.retainedUntil && (f.editingHold === "needsRepair" || f.editingHold === "openFailed" || f.editingHold === "checkFailed"))) ||
    Boolean(inv?.quarantinedReason) ||
    Boolean(inv?.parityQuarantinedReason) ||
    Boolean(inv?.fastMirrorStatus?.some((fm) => fm.degraded || (!fm.mounted && !fm.rereading) || fm.rebuilding || fm.unchecked)) ||
    Boolean(inv?.cacheStatus?.some((c) => c.degraded || c.bypassed || c.fenced || c.readErrorSsds)) ||
    Boolean(inv?.paritySetStatus?.some((ps) => ps.state !== "ready" || (!ps.shortRecovery && (!ps.writable || ps.unresolvedScrub))))
  );
}

export function classicCapacitySegments(pool: Pool, other: string): CapacitySegment[] {
  const total = Math.max(pool.sizeBytes, 1);
  if (!pool.usedBytes) return [];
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
      label: other,
      bytes: restBytes,
      percent: Math.min(100, (restBytes / total) * 100),
      color: SEGMENT_COLORS[4],
    });
  }
  return segments;
}

export function filterClassicPools(pools: Pool[], query: string, filter: PoolFilter, disks: StorageDisk[] = []): Pool[] {
  const q = query.trim().toLowerCase();
  return pools.filter((p) => {
    if (filter === "attention" && !classicNeedsAttention(p, disks)) return false;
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
    disk.silent ||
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
  t: Text,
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
      driveName(d.disk, t),
      d.disk.serial,
      d.disk.transport,
      d.role.kind,
      d.role.kind === "pool" ? d.role.pool : "",
      d.role.kind === "inUse" ? d.role.reason : "",
      d.role.kind === "vm" ? d.role.vm : "",
    ]
      .join(" ")
      .toLowerCase();
    return hay.includes(q);
  });
}

export function formatPowerOnHours(hours: number | null | undefined, t: Text): string {
  if (hours == null || !Number.isFinite(hours)) return "—";
  if (hours < 48) return t("disk-hours-short", { count: hours });
  if (hours < 24 * 365) return t("disk-days-short", { count: Math.round(hours / 24) });
  return t("disk-years-short", { count: Math.round((hours / 8766) * 10) / 10 });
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
