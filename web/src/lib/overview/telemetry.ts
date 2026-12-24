const UNITS = ["B", "KB", "MB", "GB", "TB", "PB"];
const BINARY_UNITS = ["B", "KiB", "MiB", "GiB", "TiB", "PiB"];

function formatBytes(n: number, digits = 1): string {
  let value = n;
  let unit = 0;
  while (value >= 1000 && unit < UNITS.length - 1) {
    value /= 1000;
    unit++;
  }
  const shown = unit === 0 || value >= 100 ? Math.round(value).toString() : value.toFixed(digits).replace(/\.0$/, "");
  return `${shown} ${UNITS[unit]}`;
}

function formatBinaryBytes(n: number, digits = 1): string {
  let value = n;
  let unit = 0;
  while (value >= 1024 && unit < BINARY_UNITS.length - 1) {
    value /= 1024;
    unit++;
  }
  const shown = unit === 0 || value >= 100 ? Math.round(value).toString() : value.toFixed(digits).replace(/\.0$/, "");
  return `${shown} ${BINARY_UNITS[unit]}`;
}

export type HistoryRange = "24h" | "7d" | "30d";
export type TelemetryTab = "throughput" | "memory" | "disk" | "gpu";

export type HistorySample = { at: number } & Record<string, number>;

export type ChartSeries = {
  primary: number[];
  secondary: number[];
  primaryLabel: string;
  secondaryLabel: string;
  peakLabel: string;
  maxPrimary: number;
  maxSecondary: number;
  timestamps: number[];
};

/** Builds normalized SVG polyline and area polygon coordinates for a series. */
export function buildAreaPath(
  values: readonly number[],
  width: number,
  height: number,
  maxValue: number,
  padTop = 10,
  padBottom = 8,
): { line: string; area: string } {
  if (values.length === 0) return { line: "", area: "" };
  const safeMax = Math.max(maxValue, 1e-6);
  const usableHeight = Math.max(1, height - padTop - padBottom);
  const pts = values.map((v, i) => {
    const x = values.length === 1 ? width / 2 : (i / (values.length - 1)) * width;
    const ratio = Math.min(1, Math.max(0, v / safeMax));
    const y = padTop + (1 - ratio) * usableHeight;
    return [Number(x.toFixed(1)), Number(y.toFixed(1))] as const;
  });
  const line = pts.map(([x, y], i) => `${i === 0 ? "M" : "L"}${x},${y}`).join(" ");
  const firstX = pts[0][0];
  const lastX = pts[pts.length - 1][0];
  const baseline = height;
  const area = `${line} L${lastX},${baseline} L${firstX},${baseline} Z`;
  return { line, area };
}

function sumMatchingKeys(sample: HistorySample, suffix: string): number {
  let total = 0;
  for (const [k, v] of Object.entries(sample)) {
    if (k.endsWith(suffix) && Number.isFinite(v)) total += v;
  }
  return total;
}

function maxMatchingKeys(sample: HistorySample, suffix: string): number {
  let max = 0;
  for (const [k, v] of Object.entries(sample)) {
    if (k.endsWith(suffix) && Number.isFinite(v)) max = Math.max(max, v);
  }
  return max;
}

export function hasGpuTelemetry(samples: readonly HistorySample[]): boolean {
  return samples.some((s) => Object.keys(s).some((k) => k.endsWith(" GPU %")));
}

export function extractChartSeries(
  tab: TelemetryTab,
  samples: readonly HistorySample[],
  liveCpu: readonly number[],
  liveNetRx: readonly number[],
  memoryTotalBytes: number,
): ChartSeries {
  const hasHistory = samples.length >= 2;

  if (tab === "throughput") {
    const rx = hasHistory
      ? samples.map((s) => s["Receive B/s"] ?? 0)
      : liveNetRx.length >= 2
        ? [...liveNetRx]
        : [0, 0];
    const cpu = hasHistory
      ? samples.map((s) => s["CPU %"] ?? 0)
      : liveCpu.length >= 2
        ? [...liveCpu]
        : [0, 0];
    const peakRx = Math.max(0, ...rx);
    return {
      primary: rx,
      secondary: cpu,
      primaryLabel: "Network RX",
      secondaryLabel: "CPU",
      peakLabel: `Peak ↓ ${formatBytes(peakRx)}/s`,
      maxPrimary: Math.max(1, peakRx * 1.15),
      maxSecondary: 100,
      timestamps: hasHistory ? samples.map((s) => s.at) : [],
    };
  }

  if (tab === "memory") {
    const ram = hasHistory
      ? samples.map((s) => s["RAM B"] ?? 0)
      : [0, 0];
    const peakRam = Math.max(0, ...ram);
    const total = Math.max(memoryTotalBytes, peakRam, 1);
    return {
      primary: ram,
      secondary: [],
      primaryLabel: "Memory used",
      secondaryLabel: "",
      peakLabel: `Peak ${formatBinaryBytes(peakRam)}`,
      maxPrimary: total,
      maxSecondary: 1,
      timestamps: hasHistory ? samples.map((s) => s.at) : [],
    };
  }

  if (tab === "gpu") {
    const gpu = hasHistory ? samples.map((s) => maxMatchingKeys(s, " GPU %")) : [0, 0];
    const video = hasHistory ? samples.map((s) => maxMatchingKeys(s, " Video %")) : [];
    const hasVideo = video.some((v) => v > 0);
    const peakGpu = Math.max(0, ...gpu);
    return {
      primary: gpu,
      secondary: hasVideo ? video : [],
      primaryLabel: "GPU",
      secondaryLabel: hasVideo ? "Video" : "",
      peakLabel: `Peak ${Math.round(peakGpu)}%`,
      maxPrimary: 100,
      maxSecondary: 100,
      timestamps: hasHistory ? samples.map((s) => s.at) : [],
    };
  }

  // Disk I/O tab: sum `<dev> read B/s` and `<dev> write B/s`
  const reads = hasHistory ? samples.map((s) => sumMatchingKeys(s, " read B/s")) : [0, 0];
  const writes = hasHistory ? samples.map((s) => sumMatchingKeys(s, " write B/s")) : [0, 0];
  const peakIo = Math.max(0, ...reads, ...writes);
  return {
    primary: reads,
    secondary: writes,
    primaryLabel: "Disk read",
    secondaryLabel: "Disk write",
    peakLabel: `Peak ${formatBytes(peakIo)}/s`,
    maxPrimary: Math.max(1, peakIo * 1.15),
    maxSecondary: Math.max(1, peakIo * 1.15),
    timestamps: hasHistory ? samples.map((s) => s.at) : [],
  };
}

/** Shortens kernel disk names for bay tiles (`nvme0n1` -> `nvme0`). */
export function shortDiskName(name: string): string {
  return name.replace(/n\d+$/, "");
}

export function formatPoolLayout(kind: string, layout: string): string {
  if (kind === "zfs") {
    if (layout === "mirror") return "ZFS Mirror";
    if (layout === "raidz1") return "ZFS RAIDZ1";
    if (layout === "raidz2") return "ZFS RAIDZ2";
    if (layout === "stripe") return "ZFS Stripe";
    return "ZFS";
  }
  if (kind === "smart") return "Smart Pool";
  if (kind === "array") return "Unraid Array";
  if (kind === "btrfs") return "Btrfs";
  return kind.toUpperCase();
}

export type CloudStatus = {
  plan?: { provider?: string } | null;
  last?: number | null;
  job?: { action: string; done: boolean; error?: string | null } | null;
};

export function backupResult({ last, job }: CloudStatus) {
  // Only successful backups advance last, even when a newer job failed.
  if (job?.action === "backup" && job.done && job.error && job.error !== "Cancelled") {
    return { ok: false, at: null };
  }
  return typeof last === "number" ? { ok: true, at: last } : null;
}

export function prioritySensor<T extends { kind: string; level: "ok" | "warning" | "critical"; value: number }>(
  sensors: T[], kind: string,
): T | undefined {
  const rank = { ok: 0, warning: 1, critical: 2 };
  return sensors.filter((s) => s.kind === kind)
    .sort((a, b) => rank[b.level] - rank[a.level] || b.value - a.value)[0];
}

export function poolBreakdown(pool: {
  datasets: { name: string; usedBytes: number }[];
  usedBytes: number;
  sizeBytes: number;
}, other: string) {
  if (!pool.sizeBytes || !pool.usedBytes) return [];
  const top = pool.datasets.filter((d) => d.usedBytes > 0)
    .sort((a, b) => b.usedBytes - a.usedBytes).slice(0, 4);
  const total = top.reduce((sum, d) => sum + d.usedBytes, 0);
  const parts = top.map((d) => ({ label: d.name.replace(/^[^/]*\//, ""), bytes: d.usedBytes }));
  if (total < pool.usedBytes) parts.push({ label: other, bytes: pool.usedBytes - total });
  const filled = Math.min(100, 100 * pool.usedBytes / pool.sizeBytes);
  return parts.map((part) => ({ ...part, pct: filled * part.bytes / Math.max(total, pool.usedBytes) }));
}

export function smartUsage(pools: { inventory?: { usedBytes?: number | null } }[]): number | null {
  let total: number | null = null;
  for (const pool of pools) {
    const used = pool.inventory?.usedBytes;
    if (used != null) total = (total ?? 0) + used;
  }
  return total;
}

export function watchSmartPools<T extends { activity?: unknown; busy?: boolean }>(
  load: () => Promise<T>,
  update: (data: T | null) => void,
) {
  let stopped = false;
  let timer: ReturnType<typeof setTimeout>;
  async function refresh() {
    if (document.hidden) {
      timer = setTimeout(refresh, 2000);
      return;
    }
    const data = await load().catch(() => null);
    if (stopped) return;
    update(data);
    timer = setTimeout(refresh, data?.activity ? 2000 : !data || data.busy ? 5000 : 30_000);
  }
  void refresh();
  return () => {
    stopped = true;
    clearTimeout(timer);
  };
}

export type FirstRunStepId = "pool" | "folder" | "share" | "person" | "backups";

export type FirstRunStep = {
  id: FirstRunStepId;
  icon: string;
  route: string;
  optional?: boolean;
};

export type FirstRunInput = {
  storage: {
    pools: {
      datasets: {
        snapshotPolicy: { hourly: number; daily: number; weekly: number; monthly: number };
      }[];
    }[];
    shares: unknown[];
    backups?: string;
  } | null;
  smartPools: {
    recordState: string;
    inventory?: { folders: { publication: string[] | null }[] };
  }[] | null;
  accounts: unknown[] | null;
  cloudStatus: CloudStatus | null;
  failed: boolean;
  dismissed: boolean;
};

/** Returns remaining first-run setup steps once all lists have loaded cleanly. */
export function firstRunSteps(input: FirstRunInput): FirstRunStep[] {
  if (input.dismissed || input.failed || !input.storage || !input.smartPools || !input.accounts || !input.cloudStatus) {
    return [];
  }
  const activeSmart = input.smartPools.filter((p) => p.recordState !== "destroyed");
  // A busy pool can't list its folders, so nothing is known to be missing.
  if (activeSmart.some((p) => !p.inventory)) return [];
  const hasPool = input.storage.pools.length > 0 || activeSmart.length > 0;
  const hasFolder =
    input.storage.pools.some((p) => p.datasets.length > 0) ||
    activeSmart.some((p) => (p.inventory?.folders.length ?? 0) > 0);
  const hasShare =
    input.storage.shares.length > 0 ||
    activeSmart.some((p) => (p.inventory?.folders ?? []).some((f) => Boolean(f.publication?.length)));
  const hasPerson = input.accounts.length > 1;
  const hasBackups =
    Boolean(input.cloudStatus.plan) ||
    typeof input.cloudStatus.last === "number" ||
    Boolean(input.storage.backups) ||
    input.storage.pools.some((p) =>
      p.datasets.some(
        (d) =>
          d.snapshotPolicy.hourly > 0 ||
          d.snapshotPolicy.daily > 0 ||
          d.snapshotPolicy.weekly > 0 ||
          d.snapshotPolicy.monthly > 0,
      ),
    );

  const steps: FirstRunStep[] = [];
  if (!hasPool) steps.push({ id: "pool", icon: "hard-drive", route: "pools" });
  if (!hasFolder) steps.push({ id: "folder", icon: "folder-plus", route: "pools" });
  if (!hasShare) steps.push({ id: "share", icon: "share-2", route: "shares" });
  if (!hasPerson) steps.push({ id: "person", icon: "user-plus", route: "users", optional: true });
  if (!hasBackups) steps.push({ id: "backups", icon: "shield-check", route: "snapshots", optional: true });
  return steps;
}

const ACTIVITY: [RegExp, string][] = [
  [/^(sign-in|sign-in-code|oidc-login)$/, "sign-in"],
  [/^sign-out$/, "sign-out"],
  [/^setup$/, "setup"],
  [/^operation-submit$/, "change"],
  [/^(password-change|share-password-)/, "password"],
  [/^two-factor-enable$/, "totp-on"],
  [/^two-factor-disable$/, "totp-off"],
  [/^ai-/, "ai"],
  [/^vm-/, "vm"],
  [/^sandbox-terminal$/, "sandbox-terminal"],
  [/^sandbox(es)?-/, "sandbox"],
  [/^account-/, "account"],
  [/^(pairing|device)-/, "device"],
  [/^peer-/, "server"],
  [/^alerts-/, "alerts"],
  [/^(vpn|network|certificate|app-access)-/, "network"],
  [/^apps?-/, "app"],
  [/^(system|update|power)-/, "change"],
  [/^(pool|smart|disks?|array|dataset|snapshot|import|share|smb|encryption|tpm)-/, "storage"],
  [/^(backups?|replication)-/, "backup"],
  [/^api-key/, "api-key"],
  [/^agents-turn-on$/, "agents-on"],
  [/^agents-turn-off$/, "agents-off"],
  [/^agent-allow$/, "agent-allow"],
  [/^agent-connect$/, "agent-connect"],
  [/^agent-change$/, "agent-change"],
  [/^agent-disconnect$/, "agent-disconnect"],
  [/^agent-use$/, "agent-use"],
  [/^agent-token-reused$/, "agent-stopped"],
];

/** What an entry of the activity log says: the i18n key of its action, and whether it went well. */
export function activityLabel(entry: { action: string; outcome: string }): { key: string; ok: boolean } {
  const ok = ["ok", "success", "submitted", "started"].includes(entry.outcome);
  const name = ACTIVITY.find(([pattern]) => pattern.test(entry.action))?.[1] ?? "settings";
  return { key: `overview-activity-action-${name === "sign-in" && !ok ? "sign-in-failed" : name}`, ok };
}
