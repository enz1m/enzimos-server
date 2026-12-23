import type { SnapshotPolicy } from "../api/generated/SnapshotPolicy";
import type { StorageOverview } from "../api/generated/StorageOverview";
import type { Source } from "../settings/cloudRestore";
import type { Folder } from "../storage/smart";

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

/** How it went when the server brought a few files back. */
export type Tried = {
  at: number;
  /** Why it could not be finished. */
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
  /** Virtual machines whose whole disks are not in the last backup. */
  partly?: string[];
  /** When each source was last saved, in seconds. */
  saved?: Record<string, number>;
  tried?: Tried | null;
  /** Is tried as soon as nothing else runs. */
  trying?: boolean;
  /** Every destination, on the reply for one of them. */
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

/** A shared folder's own ID. Sharing a folder that was left out doesn't put it back. */
const folderOf = (s: Pick<Source, "id" | "path">) => (s.id.startsWith("share:") ? s.path.replace(/^\/srv\/pools\//, "folder:") : "");
/** Whether a plan for everything leaves this out. */
export const leftOut = (policy: CloudPolicy, s: Pick<Source, "id" | "path">) =>
  !!policy.except?.some((id) => id === s.id || id === folderOf(s));
/** The ticks for a plan, and the plan for changed ticks. A plan for everything stays one. */
export function pickedSources(policy: CloudPolicy, sources: Source[]): string[] {
  const all = [{ id: "config", path: "" }, ...sources];
  return policy.all ? all.filter((s) => !leftOut(policy, s)).map((s) => s.id) : [...policy.sources];
}
export function withPicked(policy: CloudPolicy, picked: string[], sources: Source[]): CloudPolicy {
  if (!policy.all) return { ...policy, sources: picked };
  const all = ["config", ...sources.map((s) => s.id)];
  // What can't be seen now stays left out.
  const back = sources.filter((s) => picked.includes(s.id)).map(folderOf);
  const hidden = (policy.except ?? []).filter((id) => !all.includes(id) && !back.includes(id));
  return { ...policy, sources: [], except: [...hidden, ...all.filter((id) => !picked.includes(id))] };
}

/** Folders that a backup can't read, because nobody has access to them yet. */
export const unsharedFolders = (folders: Folder[]): string[] =>
  folders.filter((f) => !f.retainedUntil && f.publication?.length === 0).map((f) => f.name);

export function missedNames(run?: CloudHistoryEntry): string[] {
  return run?.result === "partial" ? (run.missed ?? []).map((m) => m.name) : [];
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
