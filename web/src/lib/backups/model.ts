import type { SnapshotPolicy } from "../api/generated/SnapshotPolicy";
import type { StorageOverview } from "../api/generated/StorageOverview";
import type { Source } from "../settings/cloudRestore";
import type { Folder } from "../storage/smart";
import type { Bring } from "./bring";

export type RunResult = "success" | "partial" | "failed" | "cancelled";

export type CloudPolicy = {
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
  kept?: string[];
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
  missed?: { id: string; name: string }[];
  locked?: { id: string; name: string }[];
};

export type Tried = {
  at: number;
  error?: string | null;
  folders?: { good: number; of: number } | null;
  apps?: { good: number; of: number } | null;
  vms?: { good: number; of: number } | null;
  settings?: boolean | null;
  badCount?: number;
  bad?: string[];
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
  partly?: string[];
  /** When each source was last saved, in seconds. */
  saved?: Record<string, number>;
  tried?: Tried | null;
  uncleaned?: boolean;
  unsound?: number | null;
  bring?: Bring | null;
  bringing?: string | null;
  trying?: boolean;
  destinations?: CloudStatus[];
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
  action?: string;
  bytes?: number | null;
  at: number;
  status: string;
  history?: AppBackupHistoryEntry[];
};

export function installedAppPools(apps: { id: string; dataset?: string }[]): Record<string, string> {
  const pools: Record<string, string> = {};
  for (const app of apps) if (app.dataset) pools[`app:${app.id}`] = app.dataset.split("/")[0];
  return pools;
}

export type AppBackupInventory = {
  /** Somebody downloaded the recovery key that is in use now. */
  keySaved?: boolean;
  closedPools?: string[];
  keptPools?: Record<string, string>;
  customPools: Record<string, string>;
  customNames?: Record<string, string>;
  items: string[];
  targets: string[];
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
  config?: { name?: string | null } | null;
  id: string;
  item: string;
  at: number;
  scheduled: boolean;
  bytes?: number | null;
  target?: string;
};

export type AppArchivePage = {
  points: AppBackupPoint[];
  unreadable: number;
  newer: number;
  total: number;
  next?: [number, string] | null;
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
  waitingTime?: string | null;
  pool: string;
  folder: Folder;
  share: string;
  label: string;
  damaged?: boolean;
  snapshotHint: ReturnType<typeof snapshotAccess>;
};

export function snapshotAccess(
  folder: Folder & { retired?: boolean; recovery?: { connected: boolean } | null },
  hasAccess: boolean,
  readable: boolean,
  damaged: boolean,
) {
  if (folder.recovery?.connected) return "smart-history-copy";
  if (folder.retired || folder.recovery || !readable || folder.editingHold === "unreadable") return "smart-history-unavailable";
  if (hasAccess) return null;
  return damaged || folder.editingHold ? "smart-history-unavailable" : "smart-history-private";
}

export function smartHistory(sf: SmartFolderSnapshots) {
  return [...(sf.folder.history ?? [])].sort((a, b) => b.createdAt - a.createdAt);
}

export type DestinationKind = "snapshots" | "apps" | "replication" | "cloud";

/** Classifies whether a cloud backup error looks like an expired/invalid key or auth failure. */
export function isCloudAuthError(error?: string | null): boolean {
  if (!error) return false;
  return /\b(401|403|unauthorized|forbidden|invalidaccesskeyid|signaturedoesnotmatch|expired|auth|access key|credential|access denied|permission denied|application key|publickey)\b/i.test(
    error,
  );
}

export function cloudDestinations(status: CloudStatus | null): CloudStatus[] {
  return (status?.destinations?.length ? status.destinations : status ? [status] : []).filter((d) => d.plan);
}

export function sourceName(source: Source): string {
  return source.name ?? (source.id.startsWith("smart:") ? source.path : source.id).split(/[:/]/).pop()!;
}

const folderOf = (s: Pick<Source, "id" | "path">) => (s.id.startsWith("share:") ? s.path.replace(/^\/srv\/pools\//, "folder:") : "");
export const leftOut = (policy: CloudPolicy, s: Pick<Source, "id" | "path">) =>
  !!policy.except?.some((id) => id === s.id || id === folderOf(s));
export function pickedSources(policy: CloudPolicy, sources: Source[]): string[] {
  const all = [{ id: "config", path: "" }, ...sources];
  return policy.all ? all.filter((s) => !leftOut(policy, s)).map((s) => s.id) : [...policy.sources];
}
export function withPicked(policy: CloudPolicy, picked: string[], sources: Source[]): CloudPolicy {
  if (!policy.all) return { ...policy, sources: picked };
  const all = ["config", ...sources.map((s) => s.id)];
  const back = sources.filter((s) => picked.includes(s.id)).map(folderOf);
  const hidden = (policy.except ?? []).filter((id) => !all.includes(id) && !back.includes(id));
  return { ...policy, sources: [], except: [...hidden, ...all.filter((id) => !picked.includes(id))] };
}

export function omittedAtTry(dest: CloudStatus): string[] {
  const at = dest.tried?.at;
  if (!at) return [];
  const run = dest.history?.find((h) => h.endedAt <= at && (h.result === "success" || h.result === "partial"));
  return [...new Set([...missedNames(run), ...(run?.locked ?? []).map((m) => m.name)])];
}

export function missedNames(run?: CloudHistoryEntry): string[] {
  return run?.result === "partial" ? (run.missed ?? []).map((m) => m.name) : [];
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
    .flatMap((p) => p.datasets.filter((d) => !d.folder && !["docker", "vms", "vm-backups", "app-backups"].includes(d.name.split("/")[1])));
}
