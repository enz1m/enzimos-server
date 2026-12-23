import type { SnapshotWithSize } from "../api/client";
import type { Peer } from "../api/generated/Peer";
import type { SnapshotPolicy } from "../api/generated/SnapshotPolicy";
import type { StorageOverview } from "../api/generated/StorageOverview";
import type { Source } from "../settings/cloudRestore";
import type { Folder } from "../storage/smart";

function formatBytes(n: number): string {
  if (n < 1000) return `${n} B`;
  const units = ["KB", "MB", "GB", "TB", "PB"];
  let v = n;
  let i = -1;
  while (v >= 1000 && i < units.length - 1) {
    v /= 1000;
    i++;
  }
  return `${v >= 10 ? Math.round(v) : v.toFixed(1)} ${units[i]}`;
}

export type RunResult = "success" | "partial" | "failed" | "cancelled";

export type CloudPolicy = {
  /** Everything but `except`, what is new included. `sources` and `keep` don't count then. */
  all?: boolean;
  except?: string[];
  sources: string[];
  limit: number;
  keep: number;
  hour: number | null;
};

export type CloudSnapshot = {
  id: string;
  time: string;
  host: string;
};

export type CloudEntry = {
  path: string;
  type: "file" | "dir";
  size: number;
};

export type CloudJob = {
  id: string;
  action: string;
  done: boolean;
  bytes: number;
  total: number;
  phase: string;
  error?: string;
  /** A restore found its name taken. The backups are fine. */
  refused?: boolean;
  /** The place already holds a backup, which opens with its own key. */
  occupied?: boolean;
  data?: CloudSnapshot[] | CloudEntry[] | { restored: string };
};

export type CloudHistoryEntry = {
  startedAt: number;
  endedAt: number;
  result: RunResult;
  bytesAdded: number | null;
  error: string | null;
  /** What a partial backup could not save. */
  missed?: { id: string; name: string }[];
};

export type CloudStatus = {
  id?: string;
  label?: string;
  plan?: { kind: string; endpoint: string; region?: string; policy: CloudPolicy };
  last?: number;
  due?: number;
  job?: CloudJob;
  history?: CloudHistoryEntry[];
  repositoryBytes?: number | null;
  /** Every destination, on the reply for one of them. */
  destinations?: CloudStatus[];
};

/** How one off-site destination is doing. */
export type CloudHealth = {
  dest: CloudStatus;
  failed: boolean;
  authError: boolean;
  message: string;
  /** The names of what the last backup could not save. */
  missed: string[];
  hasRun: boolean;
  automatic: boolean;
};

export type AppBackupSchedule = {
  target: string;
  daily: number;
  weekly: number;
  hour: number;
};

export type AppBackupHistoryEntry = {
  at: number;
  action: "backup" | "restore";
  result: RunResult;
};

export type AppBackupLast = {
  at: number;
  status: string;
  history?: AppBackupHistoryEntry[];
};

export type AppBackupInventory = {
  /** Somebody downloaded the recovery key that is in use now. */
  keySaved?: boolean;
  customPools: Record<string, string>;
  customNames?: Record<string, string>;
  items: string[];
  targets: string[];
  /** The shares that reach into a target; targets nobody shares are absent. */
  shared?: Record<string, string[]>;
  pools: string[];
  settings: {
    schedules: Record<string, AppBackupSchedule>;
    last: Record<string, AppBackupLast>;
  };
};

/**
 * Apps whose backups go to a shared folder: by their schedule or, without one,
 * by where the newest backup was made. Older backups elsewhere don't count.
 */
export function sharedAppBackups(inventory: AppBackupInventory | null, points: AppBackupPoint[]) {
  return (inventory?.items ?? []).flatMap((item) => {
    const mine = points.filter((p) => p.item === item);
    const newest = mine.reduce<AppBackupPoint | undefined>((a, b) => (a && a.at >= b.at ? a : b), undefined);
    const target = inventory?.settings.schedules[item]?.target ?? newest?.target;
    return target && inventory?.shared?.[target] ? [{ item, target }] : [];
  });
}

export type AppBackupPoint = {
  id: string;
  item: string;
  at: number;
  scheduled: boolean;
  bytes?: number | null;
  /** Target dataset this archive lives on (attached when loading across all targets). */
  target?: string;
};

export type AppBackupJob = {
  id: string;
  item: string;
  phase: string;
  bytes: number;
  done: boolean;
};

export type ReplicationRef = { id: string; peer: string };

export type ReplicationHistoryEntry = {
  at: number;
  result: RunResult;
  bytes: number | null;
  error: string | null;
};

export type ReplicationJob = ReplicationRef & {
  source: { dataset: string; raw: boolean };
  enabled: boolean;
  status: string;
  cron: string;
  zone: string;
  lastSuccess: number | null;
  nextRun: number;
  missed: number | null;
  pinned: number;
  retiring: number;
  fencePending: boolean;
  history?: ReplicationHistoryEntry[];
};

export type ReplicationPoint = { id: string; created: number; guid: string };

export type ReplicationTarget = ReplicationRef & {
  pool: string;
  dataset: string;
  quota: number;
  points: ReplicationPoint[];
  enabled: boolean;
  raw: boolean;
  partial: boolean;
  expires: number | null;
  cleanup: boolean;
};

export type ReplicationInventory = {
  jobs: ReplicationJob[];
  targets: ReplicationTarget[];
};

export type SmartFolderSnapshots = {
  pool: string;
  folder: Folder;
  share: string;
  label: string;
  accessible: boolean;
};

export function smartHistory(sf: SmartFolderSnapshots) {
  return [...(sf.folder.history ?? [])].sort((a, b) => b.createdAt - a.createdAt);
}

export type DestinationKind = "snapshots" | "apps" | "replication" | "cloud";

export type DayEntry = {
  id: string;
  kind: DestinationKind;
  destinationLabel: string;
  title: string;
  detail: string;
  at: number;
  status: "ok" | "failed";
  count: number;
  restorable: boolean;
  /** The names of what a partial backup could not save. */
  missed?: string[];
  sizeBytes?: number | null;
  /** Optional identifiers used to pre-select the restore dialog. */
  dataset?: string;
  share?: string;
  snapshotName?: string;
  appPointId?: string;
  appTarget?: string;
  cloudDestination?: string;
  cloudSnapshotId?: string;
  replicationTargetId?: string;
  replicationPointId?: string;
};

export type TimelineDay = {
  /** YYYY-MM-DD in local time. */
  key: string;
  /** Midnight local epoch ms. */
  startMs: number;
  label: string;
  shortLabel: string;
  isToday: boolean;
  layers: Record<DestinationKind, "none" | "ok" | "failed">;
  entries: DayEntry[];
  hasFailure: boolean;
  totalPoints: number;
};

export type BackupsInput = {
  nowSec: number;
  days?: number;
  storage: StorageOverview | null;
  datasetSnapshots: Record<string, SnapshotWithSize[]>;
  smartFolders: SmartFolderSnapshots[];
  appInventory: AppBackupInventory | null;
  appPoints: AppBackupPoint[];
  appNames: Record<string, string>;
  cloudStatus: CloudStatus | null;
  cloudSnapshots: CloudSnapshot[];
  cloudSources: Source[];
  replication: ReplicationInventory | null;
  peers: Peer[];
  loadErrors?: Partial<Record<DestinationKind, string>>;
};

/** A daily app backup counts as missed after this many seconds. */
const APP_GRACE = 2 * 86400;

/** Hourly, daily, weekly and monthly snapshots count as missed after these many seconds. */
const SNAPSHOT_GRACE = [
  ["hourly", 3 * 3600],
  ["daily", 2 * 86400],
  ["weekly", 9 * 86400],
  ["monthly", 33 * 86400],
] as const;

export type SnapshotStatus = "off" | "partial" | "scheduled" | "healthy" | "overdue";

export type HealthSummary = {
  healthy: number;
  scheduled: number;
  issues: number;
  total: number;
  clouds: CloudHealth[];
  appsHasRun: boolean;
  replicationHasRun: boolean;
  /** Only folders with a schedule are covered. */
  snapshotCoverage: { covered: number; total: number; status: SnapshotStatus; lastManual: number | null };
  /** Something is backed up without anyone starting it. */
  automatic: boolean;
  /** Files are also kept off this server's disks. */
  secondCopy: boolean;
  failedAppItems: string[];
  /** Scheduled items without any backup yet. */
  newAppItems: string[];
  /** Scheduled items whose newest backup is too old. */
  overdueAppItems: string[];
  failedReplicationJobs: ReplicationJob[];
};

/** Returns YYYY-MM-DD in local timezone. */
export function dayKey(ms: number): string {
  const d = new Date(ms);
  const y = d.getFullYear();
  const m = String(d.getMonth() + 1).padStart(2, "0");
  const day = String(d.getDate()).padStart(2, "0");
  return `${y}-${m}-${day}`;
}

export function formatShortTime(epochSec: number): string {
  return new Date(epochSec * 1000).toLocaleTimeString(undefined, {
    hour: "2-digit",
    minute: "2-digit",
    hour12: false,
  });
}

function sizeSuffix(n?: number | null): string {
  return n !== null && n !== undefined ? ` · ${formatBytes(n)}` : "";
}

export function formatDayLabel(ms: number, todayKey: string): { label: string; shortLabel: string; isToday: boolean } {
  const key = dayKey(ms);
  if (key === todayKey) {
    return { label: "Today", shortLabel: "Today", isToday: true };
  }
  const d = new Date(ms);
  const shortLabel = d.toLocaleDateString(undefined, { month: "short", day: "numeric" });
  const label = d.toLocaleDateString(undefined, { weekday: "short", month: "short", day: "numeric" });
  return { label, shortLabel, isToday: false };
}

/** Converts a 5-field cron expression into a calm human-readable schedule. */
export function describeCron(cron: string): string {
  const parts = cron.trim().split(/\s+/);
  if (parts.length !== 5) return cron;
  const [min, hour, dom, mon, dow] = parts;
  const pad = (n: string) => n.padStart(2, "0");
  if (/^\d+$/.test(min) && hour === "*" && dom === "*" && mon === "*" && dow === "*") {
    return min === "0" ? "Hourly" : `Hourly at :${pad(min)}`;
  }
  if (/^\d+$/.test(min) && /^\d+$/.test(hour) && dom === "*" && mon === "*" && dow === "*") {
    return `Daily ${pad(hour)}:${pad(min)}`;
  }
  if (/^\d+$/.test(min) && /^\d+$/.test(hour) && dom === "*" && mon === "*" && /^[0-7]$/.test(dow)) {
    const names = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
    return `Weekly ${names[Number(dow)]} ${pad(hour)}:${pad(min)}`;
  }
  return cron;
}

/** Classifies whether a cloud backup error looks like an expired/invalid key or auth failure. */
export function isCloudAuthError(error?: string | null): boolean {
  if (!error) return false;
  return /\b(401|403|unauthorized|forbidden|invalidaccesskeyid|signaturedoesnotmatch|expired|auth|access key|credential|access denied|permission denied|application key|publickey)\b/i.test(
    error,
  );
}

/** The configured destinations. */
export function cloudDestinations(status: CloudStatus | null): CloudStatus[] {
  return (status?.destinations?.length ? status.destinations : status ? [status] : []).filter((d) => d.plan);
}

export function cloudTitle(dest: CloudStatus): string {
  return dest.label || cloudProviderLabel(dest.plan);
}

/** What somebody calls a source. */
export function sourceName(source: Source): string {
  return source.name ?? (source.id.startsWith("smart:") ? source.path : source.id).split(/[:/]/).pop()!;
}

/** The ticks for a plan, and the plan for changed ticks. A plan for everything stays one. */
export function pickedSources(policy: CloudPolicy, sources: Source[]): string[] {
  const all = ["config", ...sources.map((s) => s.id)];
  return policy.all ? all.filter((id) => !policy.except?.includes(id)) : [...policy.sources];
}
export function withPicked(policy: CloudPolicy, picked: string[], sources: Source[]): CloudPolicy {
  if (!policy.all) return { ...policy, sources: picked };
  const all = ["config", ...sources.map((s) => s.id)];
  // What can't be seen now stays left out.
  const hidden = (policy.except ?? []).filter((id) => !all.includes(id));
  return { ...policy, sources: [], except: [...hidden, ...all.filter((id) => !picked.includes(id))] };
}

/** Settings and the people's folders. Macs already keep their files elsewhere, and apps and VMs have backups of their own. */
export function defaultSources(sources: Source[], shares: { name: string; timeMachine: unknown }[] = []): string[] {
  const macs = new Set(shares.filter((s) => s.timeMachine).map((s) => `share:${s.name}`));
  return ["config", ...sources.map((s) => s.id).filter((id) => !/^(app|custom|vm):/.test(id) && !macs.has(id))];
}

/** Folders that a backup can't read, because nobody has access to them yet. */
export const unsharedFolders = (folders: Folder[]): string[] =>
  folders.filter((f) => !f.retainedUntil && f.publication?.length === 0).map((f) => f.name);

/** What went wrong in the last job, if anything did. */
function jobFailure({ job }: CloudStatus): string {
  return job?.done && !job.refused && job.error !== "Cancelled" ? (job.error ?? "") : "";
}

export function missedNames(run?: CloudHistoryEntry): string[] {
  return run?.result === "partial" ? (run.missed ?? []).map((m) => m.name) : [];
}

function cloudHealth(dest: CloudStatus, snapshots: CloudSnapshot[]): CloudHealth {
  const latest = dest.history?.[0];
  const message = jobFailure(dest) || (latest?.result === "failed" ? (latest.error ?? "Cloud backup failed") : "");
  return {
    dest,
    failed: !!message,
    authError: isCloudAuthError(message),
    message,
    missed: message ? [] : missedNames((dest.history ?? []).find((h) => h.result !== "cancelled")),
    hasRun: Boolean(dest.last) || snapshots.length > 0 || (dest.history ?? []).some((h) => h.result === "success" || h.result === "partial"),
    automatic: typeof dest.plan?.policy.hour === "number",
  };
}

/** Extracts a short provider label from a cloud endpoint URL. */
export function cloudProviderLabel(plan?: { kind: string; endpoint: string }): string {
  if (!plan) return "Cloud backup";
  const name = { sftp: "SFTP backup", local: "Local disk backup", gdrive: "Google Drive", onedrive: "OneDrive", dropbox: "Dropbox" }[plan.kind];
  if (name) return name;
  const ep = plan.endpoint.toLowerCase();
  if (ep.includes("backblazeb2") || ep.startsWith("b2:") || ep.includes("b2.")) return "Backblaze B2";
  if (ep.includes("r2.cloudflarestorage")) return "Cloudflare R2";
  if (ep.includes("amazonaws.com") || ep.startsWith("s3:")) return "Amazon S3";
  if (ep.includes("wasabisys")) return "Wasabi";
  return "S3 backup";
}

/** `appNames[""]` is what an app without a known name is called. */
export function appDisplayName(item: string, appNames: Record<string, string>): string {
  const [kind, id] = item.split(":");
  if (kind === "app" || kind === "custom") return appNames[id] ?? appNames[""] ?? id;
  if (kind === "vm") return `${id} (VM settings only, no disks)`;
  return id || item;
}

/** Detects failed or interrupted replication jobs from structured history or status text. */
export function isReplicationJobFailing(job: ReplicationJob): boolean {
  if (!job.enabled) return false;
  const latestRun = job.history?.[0];
  if (latestRun) {
    if (latestRun.result === "failed") return true;
    if (latestRun.result === "success") return false;
  }
  const s = job.status.toLowerCase();
  return (
    s.includes("interrupted") ||
    s.includes("fail") ||
    s.includes("error") ||
    s.includes("refused") ||
    s.includes("denied") ||
    s.includes("unreachable") ||
    s.includes("stalled")
  );
}

export function hasSchedule(policy?: SnapshotPolicy | null): policy is SnapshotPolicy {
  return !!policy && Object.values(policy).some((count) => count > 0);
}

/** How many of each kind to keep, as text for the form. A folder without a schedule gets suggested numbers. */
export function snapshotKeep(policy?: SnapshotPolicy | null): Record<string, string> {
  const keep = hasSchedule(policy) ? policy : { hourly: 24, daily: 7, weekly: 4, monthly: 6 };
  return { hourly: String(keep.hourly), daily: String(keep.daily), weekly: String(keep.weekly), monthly: String(keep.monthly) };
}

/**
 * The folders a snapshot schedule is for. Docker's own dataset only holds
 * images that can be downloaded again, VMs have their own backups, and
 * backups are not copied again.
 */
export function snapshotFolders(storage: StorageOverview | null) {
  return (storage?.pools ?? [])
    .filter((p) => p.kind !== "array")
    .flatMap((p) => p.datasets.filter((d) => !["docker", "vms", "vm-backups", "app-backups"].includes(d.name.split("/")[1])));
}

export function computeHealth(input: BackupsInput): HealthSummary {
  const errs = input.loadErrors ?? {};

  const datasets = snapshotFolders(input.storage);
  const scheduledDatasets = [
    ...datasets.map((d) => ({ policy: d.snapshotPolicy, taken: (input.datasetSnapshots[d.name] ?? []).filter((s) => s.automatic) })),
    ...input.smartFolders.map((sf) => ({
      policy: sf.folder.snapshotPolicy,
      taken: (sf.folder.history ?? []).filter((s) => s.automatic?.length),
    })),
  ].flatMap(({ policy, taken }) => {
    const grace = SNAPSHOT_GRACE.find(([kind]) => policy?.[kind])?.[1];
    if (!grace) return [];
    const last = Math.max(0, ...taken.map((s) => s.createdAt));
    return [{ last, overdue: last > 0 && last < input.nowSec - grace }];
  });
  const totalFolders = datasets.length + input.smartFolders.length;
  const coveredFolders = scheduledDatasets.length;
  const manualTimes = [
    ...Object.values(input.datasetSnapshots).flatMap((list) => list.filter((s) => !s.automatic)),
    ...input.smartFolders.flatMap((sf) => (sf.folder.history ?? []).filter((s) => !s.automatic?.length)),
  ].map((s) => s.createdAt);
  const snapshotStatus: SnapshotStatus = !coveredFolders
    ? "off"
    : scheduledDatasets.some((d) => d.overdue)
      ? "overdue"
      : coveredFolders < totalFolders
        ? "partial"
        : scheduledDatasets.every((d) => d.last > 0)
          ? "healthy"
          : "scheduled";

  const scheduledItems = Object.keys(input.appInventory?.settings.schedules ?? {});
  const hasAppSchedules = scheduledItems.length > 0;
  const lastAppBackup = (item: string) => {
    const last = input.appInventory?.settings.last[item];
    return Math.max(
      0,
      ...input.appPoints.filter((p) => p.item === item).map((p) => p.at),
      ...(last?.history ?? []).filter((h) => h.action === "backup" && h.result === "success").map((h) => h.at),
      !last?.history && last?.status === "complete" ? last.at : 0,
    );
  };
  const newAppItems = scheduledItems.filter((item) => !lastAppBackup(item));
  const appsHasRun = hasAppSchedules && !newAppItems.length;
  const overdueAppItems = scheduledItems.filter((item) => {
    const at = lastAppBackup(item);
    return at > 0 && at < input.nowSec - APP_GRACE;
  });

  const hasReplication =
    (input.replication?.jobs.length ?? 0) > 0 || (input.replication?.targets.length ?? 0) > 0;
  const replicationHasRun =
    (input.replication?.jobs ?? []).some((j) => j.lastSuccess !== null) ||
    (input.replication?.targets ?? []).some((t) => t.points.length > 0);

  // The loaded snapshots are those of the first destination.
  const clouds = cloudDestinations(input.cloudStatus).map((d, i) => cloudHealth(d, i ? [] : input.cloudSnapshots));

  const failedAppItems = Object.entries(input.appInventory?.settings.last ?? {})
    // A removed app can't be backed up again, so its last failure no longer counts.
    .filter(([item]) => scheduledItems.includes(item) || input.appInventory?.items.includes(item))
    .filter(([, last]) => {
      const latestBackup = last.history?.find((h) => h.action === "backup");
      if (latestBackup) return latestBackup.result === "failed";
      return !!last.status && last.status !== "complete";
    })
    .map(([item]) => item);

  const failedReplicationJobs = (input.replication?.jobs ?? []).filter(isReplicationJobFailing);

  let healthy = 0;
  let scheduled = 0;
  let issues = 0;

  if (errs.snapshots) issues++;
  else if (snapshotStatus === "overdue") issues++;
  else if (snapshotStatus === "healthy") healthy++;
  else if (snapshotStatus !== "off") scheduled++;

  if (errs.apps) issues++;
  else if (failedAppItems.length > 0 || overdueAppItems.length > 0) issues++;
  else if (appsHasRun) healthy++;
  else if (hasAppSchedules) scheduled++;

  if (errs.replication) issues++;
  else if (hasReplication) {
    if (failedReplicationJobs.length > 0) issues++;
    else if (replicationHasRun) healthy++;
    else scheduled++;
  }

  if (errs.cloud) issues++;
  else {
    for (const cloud of clouds) {
      if (cloud.failed || cloud.missed.length) issues++;
      else if (cloud.automatic && cloud.hasRun) healthy++;
      else if (cloud.automatic) scheduled++;
    }
  }

  return {
    healthy,
    scheduled,
    issues,
    total: healthy + scheduled + issues,
    clouds,
    appsHasRun,
    replicationHasRun,
    snapshotCoverage: {
      covered: coveredFolders,
      total: totalFolders,
      status: snapshotStatus,
      lastManual: manualTimes.length ? Math.max(...manualTimes) : null,
    },
    automatic:
      coveredFolders > 0 || hasAppSchedules || clouds.some((c) => c.automatic) || !!input.replication?.jobs.some((j) => j.enabled),
    // A repository on one of this server's own pools is lost with the server,
    // and the settings alone bring no file back.
    secondCopy:
      clouds.some(
        ({ dest }) => !dest.plan?.endpoint.startsWith("/srv/pools/") && (dest.plan?.policy.all || dest.plan?.policy.sources.some((id) => id !== "config")),
      ) || !!input.replication?.jobs.length,
    failedAppItems,
    newAppItems,
    overdueAppItems,
    failedReplicationJobs,
  };
}

/** The last part of a dataset's name. The disks of all VMs are named alike, so theirs start with the VM. */
function datasetTitle(dataset: string): string {
  const [, area, vm, disk] = dataset.split("/");
  return area === "vms" && disk ? `${vm} · ${disk}` : (dataset.split("/").pop() ?? dataset);
}

/**
 * Builds the chronological recovery timeline across the last `days` days (oldest → newest).
 */
export function buildTimeline(input: BackupsInput): TimelineDay[] {
  const count = input.days ?? 10;
  const nowMs = input.nowSec * 1000;
  const today = new Date(nowMs);
  today.setHours(0, 0, 0, 0);
  const todayKey = dayKey(today.getTime());

  const dayMap = new Map<string, TimelineDay>();
  const ordered: TimelineDay[] = [];

  for (let i = count - 1; i >= 0; i--) {
    const d = new Date(today.getTime());
    d.setDate(d.getDate() - i);
    const startMs = d.getTime();
    const key = dayKey(startMs);
    const { label, shortLabel, isToday } = formatDayLabel(startMs, todayKey);
    const item: TimelineDay = {
      key,
      startMs,
      label,
      shortLabel,
      isToday,
      layers: { snapshots: "none", apps: "none", replication: "none", cloud: "none" },
      entries: [],
      hasFailure: false,
      totalPoints: 0,
    };
    dayMap.set(key, item);
    ordered.push(item);
  }

  const shareByDataset = new Map<string, string>();
  for (const s of input.storage?.shares ?? []) {
    if (s.source) shareByDataset.set(s.source, s.name);
  }

  // 1. Local dataset snapshots — grouped by dataset per day
  for (const [dataset, snaps] of Object.entries(input.datasetSnapshots)) {
    const perDay = new Map<string, SnapshotWithSize[]>();
    for (const snap of snaps) {
      const k = dayKey(snap.createdAt * 1000);
      if (!dayMap.has(k)) continue;
      const list = perDay.get(k) ?? [];
      list.push(snap);
      perDay.set(k, list);
    }
    const shareName = shareByDataset.get(dataset);
    const displayName = shareName ?? datasetTitle(dataset);
    for (const [k, list] of perDay) {
      list.sort((a, b) => b.createdAt - a.createdAt);
      const latest = list[0];
      const day = dayMap.get(k)!;
      day.layers.snapshots = "ok";
      day.totalPoints += list.length;
      const refSize = latest.referencedBytes ?? null;
      day.entries.push({
        id: `snap:${dataset}:${k}`,
        kind: "snapshots",
        destinationLabel: "Local snapshots",
        title: displayName,
        detail:
          (list.length > 1
            ? `${list.length} snapshots · latest ${formatShortTime(latest.createdAt)}${latest.automatic ? "" : ", taken by hand"}`
            : `${latest.automatic ? "Automatic snapshot" : "Taken by hand"} · ${formatShortTime(latest.createdAt)}`) +
          sizeSuffix(refSize),
        at: latest.createdAt,
        status: "ok",
        count: list.length,
        restorable: !!shareName,
        sizeBytes: refSize,
        dataset,
        share: shareName,
        snapshotName: latest.name,
      });
    }
  }

  // 1b. Smart pool folder snapshots
  for (const sf of input.smartFolders) {
    const perDay = new Map<string, NonNullable<SmartFolderSnapshots["folder"]["history"]>>();
    for (const snap of sf.folder.history ?? []) {
      const k = dayKey(snap.createdAt * 1000);
      if (!dayMap.has(k)) continue;
      const list = perDay.get(k) ?? [];
      list.push(snap);
      perDay.set(k, list);
    }
    for (const [k, list] of perDay) {
      list.sort((a, b) => b.createdAt - a.createdAt);
      const latest = list[0];
      const day = dayMap.get(k)!;
      day.layers.snapshots = "ok";
      day.totalPoints += list.length;
      day.entries.push({
        id: `smart:${sf.folder.id}:${k}`,
        kind: "snapshots",
        destinationLabel: "Local snapshots",
        title: sf.folder.name,
        detail:
          list.length > 1
            ? `${list.length} snapshots · latest ${formatShortTime(latest.createdAt)}${latest.automatic?.length ? "" : ", taken by hand"}`
            : `${latest.automatic?.length ? "Automatic snapshot" : "Taken by hand"} · ${formatShortTime(latest.createdAt)}`,
        at: latest.createdAt,
        status: "ok",
        count: list.length,
        restorable: sf.accessible,
        share: sf.share,
        snapshotName: latest.name,
      });
    }
  }

  // 2. App Vault archive points (with archive sizes)
  const appsPerDay = new Map<string, Map<string, AppBackupPoint[]>>();
  for (const pt of input.appPoints) {
    const k = dayKey(pt.at * 1000);
    if (!dayMap.has(k)) continue;
    let byItem = appsPerDay.get(k);
    if (!byItem) {
      byItem = new Map();
      appsPerDay.set(k, byItem);
    }
    const list = byItem.get(pt.item) ?? [];
    list.push(pt);
    byItem.set(pt.item, list);
  }
  for (const [k, byItem] of appsPerDay) {
    const day = dayMap.get(k)!;
    if (day.layers.apps !== "failed") day.layers.apps = "ok";
    for (const [item, list] of byItem) {
      list.sort((a, b) => b.at - a.at);
      const latest = list[0];
      day.totalPoints += list.length;
      day.entries.push({
        id: `app:${item}:${k}`,
        kind: "apps",
        destinationLabel: "App Vault",
        title: appDisplayName(item, input.appNames),
        detail:
          (list.length > 1
            ? `${list.length} archives · latest ${formatShortTime(latest.at)}`
            : `${latest.scheduled ? "Scheduled" : "Manual"} archive · ${formatShortTime(latest.at)}`) +
          sizeSuffix(latest.bytes),
        at: latest.at,
        status: "ok",
        count: list.length,
        restorable: true,
        sizeBytes: latest.bytes ?? null,
        appPointId: latest.id,
        appTarget: latest.target,
      });
    }
  }

  // 2b. App Vault multi-day run history (failures + backup attempts without surviving archives)
  for (const [item, last] of Object.entries(input.appInventory?.settings.last ?? {})) {
    const runs = last.history ?? [];
    if (runs.length > 0) {
      const seenFailDay = new Set<string>();
      for (const run of runs) {
        if (run.action !== "backup" || run.result === "cancelled") continue;
        const k = dayKey(run.at * 1000);
        const day = dayMap.get(k);
        if (!day) continue;
        if (run.result === "failed") {
          if (seenFailDay.has(k)) continue;
          seenFailDay.add(k);
          day.layers.apps = "failed";
          day.hasFailure = true;
          day.entries.push({
            id: `app-fail:${item}:${k}`,
            kind: "apps",
            destinationLabel: "App Vault",
            title: appDisplayName(item, input.appNames),
            detail: `Backup failed · ${formatShortTime(run.at)}`,
            at: run.at,
            status: "failed",
            count: 1,
            restorable: false,
          });
        }
      }
    } else if (last.status && last.status !== "complete") {
      const k = dayKey(last.at * 1000);
      const day = dayMap.get(k);
      if (day) {
        day.layers.apps = "failed";
        day.hasFailure = true;
        day.entries.push({
          id: `app-fail:${item}:${k}`,
          kind: "apps",
          destinationLabel: "App Vault",
          title: appDisplayName(item, input.appNames),
          detail: `Backup failed (${last.status}) · ${formatShortTime(last.at)}`,
          at: last.at,
          status: "failed",
          count: 1,
          restorable: false,
        });
      }
    }
  }

  // 3. Replication (outgoing multi-day job history + incoming targets)
  const peerName = (id: string) => input.peers.find((p) => p.id === id)?.name ?? "Linked server";
  for (const job of input.replication?.jobs ?? []) {
    const runs = job.history ?? [];
    if (runs.length > 0) {
      const byDay = new Map<string, ReplicationHistoryEntry[]>();
      for (const run of runs) {
        if (run.result === "cancelled") continue;
        const k = dayKey(run.at * 1000);
        if (!dayMap.has(k)) continue;
        const list = byDay.get(k) ?? [];
        list.push(run);
        byDay.set(k, list);
      }
      for (const [k, list] of byDay) {
        list.sort((a, b) => b.at - a.at);
        const latest = list[0];
        const day = dayMap.get(k)!;
        const dsTitle = datasetTitle(job.source.dataset);
        if (latest.result === "failed") {
          day.layers.replication = "failed";
          day.hasFailure = true;
          day.entries.push({
            id: `repl-fail:${job.id}:${k}`,
            kind: "replication",
            destinationLabel: `${peerName(job.peer)} (Replica)`,
            title: dsTitle,
            detail: `${latest.error || "Replication failed"} · ${formatShortTime(latest.at)}`,
            at: latest.at,
            status: "failed",
            count: 1,
            restorable: false,
          });
        } else {
          if (day.layers.replication !== "failed") day.layers.replication = "ok";
          day.totalPoints += list.filter((r) => r.result === "success").length;
          day.entries.push({
            id: `repl-job:${job.id}:${k}`,
            kind: "replication",
            destinationLabel: `${peerName(job.peer)} (Replica)`,
            title: dsTitle,
            detail: `Synced to ${peerName(job.peer)} · ${formatShortTime(latest.at)}${sizeSuffix(latest.bytes)}`,
            at: latest.at,
            status: "ok",
            count: list.length,
            restorable: false,
            sizeBytes: latest.bytes,
          });
        }
      }
    } else {
      if (job.lastSuccess) {
        const k = dayKey(job.lastSuccess * 1000);
        const day = dayMap.get(k);
        if (day) {
          if (day.layers.replication !== "failed") day.layers.replication = "ok";
          day.totalPoints += 1;
          day.entries.push({
            id: `repl-job:${job.id}:${k}`,
            kind: "replication",
            destinationLabel: `${peerName(job.peer)} (Replica)`,
            title: datasetTitle(job.source.dataset),
            detail: `Synced to ${peerName(job.peer)} · ${formatShortTime(job.lastSuccess)}`,
            at: job.lastSuccess,
            status: "ok",
            count: 1,
            restorable: false,
          });
        }
      }
      if (isReplicationJobFailing(job)) {
        const failAt = job.missed ?? input.nowSec;
        const k = dayKey(failAt * 1000);
        const day = dayMap.get(k) ?? ordered[ordered.length - 1];
        if (day) {
          day.layers.replication = "failed";
          day.hasFailure = true;
          day.entries.push({
            id: `repl-fail:${job.id}:${day.key}`,
            kind: "replication",
            destinationLabel: `${peerName(job.peer)} (Replica)`,
            title: datasetTitle(job.source.dataset),
            detail: job.status,
            at: failAt,
            status: "failed",
            count: 1,
            restorable: false,
          });
        }
      }
    }
  }
  for (const target of input.replication?.targets ?? []) {
    const perDay = new Map<string, ReplicationPoint[]>();
    for (const pt of target.points) {
      const k = dayKey(pt.created * 1000);
      if (!dayMap.has(k)) continue;
      const list = perDay.get(k) ?? [];
      list.push(pt);
      perDay.set(k, list);
    }
    for (const [k, list] of perDay) {
      list.sort((a, b) => b.created - a.created);
      const latest = list[0];
      const day = dayMap.get(k)!;
      if (day.layers.replication !== "failed") day.layers.replication = "ok";
      day.totalPoints += list.length;
      day.entries.push({
        id: `repl-target:${target.id}:${k}`,
        kind: "replication",
        destinationLabel: `${peerName(target.peer)} (Incoming)`,
        title: datasetTitle(target.dataset),
        detail: `${list.length} verified ${list.length === 1 ? "point" : "points"} · ${formatShortTime(latest.created)}`,
        at: latest.created,
        status: "ok",
        count: list.length,
        restorable: true,
        replicationTargetId: target.id,
        replicationPointId: latest.id,
      });
    }
  }

  // 4. Cloud backup: prefer structured multi-day history[], enriched with loaded cloudSnapshots
  // The loaded snapshots are those of the first destination.
  for (const [index, dest] of cloudDestinations(input.cloudStatus).entries()) {
    const cloudLabel = cloudTitle(dest);
    const cloudDestination = dest.id ?? "default";
    const encrypted = dest.plan?.kind === "local" ? "Encrypted" : "Encrypted off-site";
    const sourceLabels = dest.plan?.policy.all ? ["Everything"] : (dest.plan?.policy.sources ?? []).map((id) => {
      if (id === "config") return "Settings";
      if (id.startsWith("share:")) return id.slice(6);
      if (id.startsWith("app:")) return appDisplayName(id, input.appNames);
      if (id.startsWith("vm:")) return id.slice(3);
      if (id.startsWith("folder:")) return id.split("/").pop() ?? id;
      if (id.startsWith("custom:")) return input.cloudSources.find((s) => s.id === id)?.name ?? id.slice(7);
      if (id.startsWith("smart:")) {
        const src = input.cloudSources.find((s) => s.id === id);
        return src ? src.path.split("/").pop() || src.path : id.slice(6);
      }
      return id;
    });
    const sourceSummary =
      sourceLabels.length > 0
        ? sourceLabels.slice(0, 3).join(", ") + (sourceLabels.length > 3 ? ` +${sourceLabels.length - 3}` : "")
        : "Encrypted backup";

    const cloudSnapByDay = new Map<string, CloudSnapshot>();
    for (const snap of index ? [] : input.cloudSnapshots) {
      const ms = Date.parse(snap.time);
      if (Number.isNaN(ms)) continue;
      const k = dayKey(ms);
      if (!cloudSnapByDay.has(k)) cloudSnapByDay.set(k, snap);
    }

    const cloudHistory = dest.history ?? [];
    if (cloudHistory.length > 0) {
      const byDay = new Map<string, CloudHistoryEntry[]>();
      for (const run of cloudHistory) {
        if (run.result === "cancelled") continue;
        const k = dayKey(run.endedAt * 1000);
        if (!dayMap.has(k)) continue;
        const list = byDay.get(k) ?? [];
        list.push(run);
        byDay.set(k, list);
      }
      for (const [k, list] of byDay) {
        list.sort((a, b) => b.endedAt - a.endedAt);
        const latest = list[0];
        const day = dayMap.get(k)!;
        const successes = list.filter((r) => r.result === "success");
        const latestGood = successes[0];
        if (latest.result === "failed") {
          day.layers.cloud = "failed";
          day.hasFailure = true;
          const failTitle = cloudLabel.toLowerCase().endsWith("backup")
            ? `${cloudLabel} failed`
            : `${cloudLabel} backup failed`;
          day.entries.unshift({
            id: `cloud-fail:${cloudDestination}:${k}`,
            kind: "cloud",
            cloudDestination,
            destinationLabel: cloudLabel,
            title: failTitle,
            detail: `${latest.error || "Backup failed"} · ${formatShortTime(latest.endedAt)}`,
            at: latest.endedAt,
            status: "failed",
            count: 1,
            restorable: false,
          });
        } else if (latest.result === "partial") {
          day.layers.cloud = "failed";
          day.hasFailure = true;
          day.totalPoints += 1;
          day.entries.unshift({
            id: `cloud-partial:${cloudDestination}:${k}`,
            kind: "cloud",
            cloudDestination,
            destinationLabel: cloudLabel,
            title: "Backup incomplete",
            detail: formatShortTime(latest.endedAt),
            missed: missedNames(latest),
            at: latest.endedAt,
            status: "failed",
            count: 1,
            restorable: true,
            cloudSnapshotId: cloudSnapByDay.get(k)?.id,
          });
        } else if (day.layers.cloud !== "failed") {
          day.layers.cloud = "ok";
        }
        if (latestGood) {
          day.totalPoints += successes.length;
          const added = latestGood.bytesAdded !== null && latestGood.bytesAdded !== undefined ? ` · +${formatBytes(latestGood.bytesAdded)}` : "";
          day.entries.push({
            id: `cloud:${cloudDestination}:${k}`,
            kind: "cloud",
            cloudDestination,
            destinationLabel: cloudLabel,
            title: sourceSummary,
            detail: `${encrypted} backup · ${formatShortTime(latestGood.endedAt)}${added}`,
            at: latestGood.endedAt,
            status: "ok",
            count: successes.length,
            restorable: true,
            sizeBytes: latestGood.bytesAdded,
            cloudSnapshotId: cloudSnapByDay.get(k)?.id,
          });
        }
      }
    } else {
      // Fallback if history[] is empty (e.g. fresh upgrade before first run)
      for (const [k, snap] of cloudSnapByDay) {
        const day = dayMap.get(k);
        if (!day) continue;
        const atSec = Math.floor(Date.parse(snap.time) / 1000);
        if (day.layers.cloud !== "failed") day.layers.cloud = "ok";
        day.totalPoints += 1;
        day.entries.push({
          id: `cloud:${cloudDestination}:${k}`,
          kind: "cloud",
          cloudDestination,
          destinationLabel: cloudLabel,
          title: sourceSummary,
          detail: `${encrypted} snapshot · ${formatShortTime(atSec)}`,
          at: atSec,
          status: "ok",
          count: 1,
          restorable: true,
          cloudSnapshotId: snap.id,
        });
      }
      if (dest.last) {
        const k = dayKey(dest.last * 1000);
        const day = dayMap.get(k);
        if (day && !cloudSnapByDay.has(k)) {
          if (day.layers.cloud !== "failed") day.layers.cloud = "ok";
          day.totalPoints += 1;
          day.entries.push({
            id: `cloud-last:${cloudDestination}:${k}`,
            kind: "cloud",
            cloudDestination,
            destinationLabel: cloudLabel,
            title: sourceSummary,
            detail: `${encrypted} backup · ${formatShortTime(dest.last)}`,
            at: dest.last,
            status: "ok",
            count: 1,
            restorable: true,
          });
        }
      }
      const cloudErr = jobFailure(dest);
      if (cloudErr) {
        const targetDay = ordered[ordered.length - 1];
        if (targetDay) {
          targetDay.layers.cloud = "failed";
          targetDay.hasFailure = true;
          targetDay.entries.unshift({
            id: `cloud-fail:${cloudDestination}:${targetDay.key}`,
            kind: "cloud",
            cloudDestination,
            destinationLabel: cloudLabel,
            title: `${cloudLabel} backup failed`,
            detail: cloudErr,
            at: input.nowSec,
            status: "failed",
            count: 1,
            restorable: false,
          });
        }
      }
    }
  }

  // Sort entries within each day: failures first, then most recent
  for (const day of ordered) {
    day.entries.sort((a, b) => {
      if (a.status !== b.status) return a.status === "failed" ? -1 : 1;
      return b.at - a.at;
    });
  }

  return ordered;
}

/** Picks the best initial day on load: latest day with a failure or latest day with data, else Today. */
export function defaultSelectedDayKey(days: TimelineDay[]): string {
  if (!days.length) return "";
  for (let i = days.length - 1; i >= 0; i--) {
    if (days[i].hasFailure) return days[i].key;
  }
  for (let i = days.length - 1; i >= 0; i--) {
    if (days[i].totalPoints > 0) return days[i].key;
  }
  return days[days.length - 1].key;
}

/** Summarises the first active dataset snapshot schedule, including monthly retention. */
export function formatSnapshotScheduleSummary(
  datasets: { snapshotPolicy?: { hourly?: number; daily?: number; weekly?: number; monthly?: number } | null }[],
  unavailable = false,
): string {
  if (unavailable) return "Unavailable";
  const withPolicy = datasets.find(
    (d) =>
      d.snapshotPolicy &&
      (d.snapshotPolicy.hourly || d.snapshotPolicy.daily || d.snapshotPolicy.weekly || d.snapshotPolicy.monthly),
  );
  if (!withPolicy?.snapshotPolicy) {
    return "No schedule set";
  }
  const p = withPolicy.snapshotPolicy;
  const parts: string[] = [];
  if (p.hourly) parts.push(`Hourly (${p.hourly})`);
  if (p.daily) parts.push(`Daily (${p.daily})`);
  if (p.weekly) parts.push(`Weekly (${p.weekly})`);
  if (p.monthly) parts.push(`Monthly (${p.monthly})`);
  return parts.join(" · ");
}
