<script lang="ts">
  import { poolAnswers, type Answer } from "../lib/storage/answer";
  import { displayedPoolHealth, isPoolClosed, silentMember, reopeningFolders, smartNeedsAttention } from "../lib/storage/pools";
  import { nameOf, opening, status, type Pool as SmartPool } from "../lib/storage/smart";
  import { activityTitle, loadActivity as fetchActivity, type ActivityEntry } from "../lib/overview/activity";
  import { activityLabel, smartUsage, watchSmartPools } from "../lib/overview/telemetry";
  import { onMount } from "svelte";
  import { api, request, type AppSample, type Sensor, type UpsStatus } from "../lib/api/client";
  import type { Disk } from "../lib/api/generated/Disk";
  import type { Pool } from "../lib/api/generated/Pool";
  import type { RunningApp } from "../lib/api/generated/RunningApp";
  import type { StorageOverview } from "../lib/api/generated/StorageOverview";
  import type { SystemStats } from "../lib/api/generated/SystemStats";
  import type { UpdateStatus } from "../lib/api/generated/UpdateStatus";
  import type { VmsOverview } from "../lib/api/generated/VmsOverview";
  import AppTile from "../lib/apps/AppTile.svelte";
  import DiskSummary from "../lib/storage/DiskSummary.svelte";
  import { disksAway, standingOf, type DiskEntry } from "../lib/storage/standing";
  import { driveName, driveTag } from "../lib/storage/drives";
  import { diskReadings } from "../lib/storage/pools";
  import { binaryBytes, bytes, duration, relativeTime } from "../lib/format";
  import { dateLocale, t } from "../lib/i18n";
  import { isUpdateAvailable } from "../lib/settings/settings";
  import {
    backupResult,
    firstRunSteps,
    prioritySensor,
    poolBreakdown,
    type CloudStatus,
    buildAreaPath,
    extractChartSeries,
    hasGpuTelemetry,
    formatPoolLayout,
    type HistoryRange,
    type HistorySample,
    type TelemetryTab,
  } from "../lib/overview/telemetry";
  import { notificationsApi } from "../lib/notifications/client";
  import ChangeDialog from "../lib/storage/ChangeDialog.svelte";
  import { Badge, Button, Icon, Row, Section, Segmented } from "../lib/ui";
  import { stateLabel, stateTone } from "../lib/vms/labels";
  import { source as vmSource } from "../lib/vms/source";
  import { pollVisible } from "../lib/poll";
  import { customWebUrl } from "./apps/custom";

  export type OverviewActivityItem = {
    id: string;
    icon: string;
    tone: "success" | "warning" | "error" | "info";
    title: string;
    detail: string;
    route?: string;
  };

  let {
    stats,
    cpuHistory,
    networkHistory,
    admin = false,
    loadDisks = api.disks,
    loadApps = api.runningApps,
    loadAppUsage = api.appUsage,
    loadStorage = api.storage,
    loadSensors = api.sensors,
    loadUps = async () => (await api.ups()).status,
    loadHistory = (w: HistoryRange) => request<{ samples: HistorySample[] }>("GET", `/history?window=${w}`).then((r) => r.samples),
    loadVms = () => vmSource.overview(),
    loadUpdates = api.updates,
    loadCloudStatus = () => api.cloudBackup<CloudStatus>("status"),
    loadActivity = () => fetchActivity(5),
    appUpdates,
    activityOverride,
    onnavigate,
  }: {
    stats: SystemStats | null;
    cpuHistory: number[];
    /** Received bytes per second, newest last. */
    networkHistory: number[];
    admin?: boolean;
    loadDisks?: () => Promise<Disk[]>;
    loadApps?: () => Promise<RunningApp[]>;
    loadAppUsage?: () => Promise<AppSample[]>;
    loadStorage?: () => Promise<StorageOverview>;
    loadSensors?: () => Promise<Sensor[]>;
    loadUps?: () => Promise<UpsStatus | undefined>;
    loadHistory?: (window: HistoryRange) => Promise<HistorySample[]>;
    loadVms?: () => Promise<VmsOverview>;
    loadUpdates?: () => Promise<UpdateStatus>;
    loadCloudStatus?: () => Promise<CloudStatus>;
    loadActivity?: () => Promise<ActivityEntry[]>;
    appUpdates?: Record<string, string>;
    /** Optional prebuilt activity items (used in demo mode). */
    activityOverride?: OverviewActivityItem[];
    onnavigate?: (page: string) => void;
  } = $props();

  let range = $state<HistoryRange>("24h");
  let tab = $state<TelemetryTab>("throughput");

  // Lazy history cache per window (5-minute TTL) so switching tabs or ranges stays instant.
  const historyCache = new Map<HistoryRange, { at: number; samples: HistorySample[] }>();
  let historySamples = $state<HistorySample[]>([]);
  let historyLoading = $state(false);

  let disks = $state<Disk[] | null>(null);
  let apps = $state<RunningApp[] | null>(null);
  let installedUpdates = $state<Record<string, string>>({});
  let diskFailed = $state(false);
  let usageMap = $state<Record<string, { cpu: number; mem: number }>>({});
  let smartBusy = $state(false);
  let answer = $state<Answer>("fresh");
  let storageAnswer = $state<Answer>("fresh");
  const poolsAnswer = $derived(answer === "fresh" ? storageAnswer : answer);
  let smartPools = $state<SmartPool[] | null>(null);
  let storage = $state<StorageOverview | null>(null);
  let sensors = $state<Sensor[]>([]);
  let ups = $state<UpsStatus | undefined>(undefined);
  let vmsOverview = $state<VmsOverview | null>(null);
  let updateStatus = $state<UpdateStatus | null>(null);
  let cloudStatus = $state<CloudStatus | null>(null);
  let cloudLastRun = $state<ReturnType<typeof backupResult>>(null);
  let accounts = $state<unknown[] | null>(null);
  let nextStepsFailed = $state(false);
  const NEXT_STEPS_KEY = "enzimos-overview-next-steps-dismissed";
  let nextStepsDismissed = $state(
    typeof localStorage !== "undefined" && localStorage.getItem(NEXT_STEPS_KEY) === "1",
  );
  function dismissNextSteps() {
    nextStepsDismissed = true;
    try {
      localStorage.setItem(NEXT_STEPS_KEY, "1");
    } catch {
    }
  }
  const nextSteps = $derived(
    admin
      ? firstRunSteps({
          storage,
          smartPools,
          accounts,
          cloudStatus,
          failed: nextStepsFailed,
          dismissed: nextStepsDismissed,
        })
      : [],
  );
  let recentBackups = $state<OverviewActivityItem[]>([]);
  function loadBackupActivity() {
    notificationsApi.list({ limit: 30 }).then(({ items }) => {
      recentBackups = items.filter((item) => item.category === "backups")
        .sort((a, b) => Date.parse(b.updated_at) - Date.parse(a.updated_at))
        .slice(0, 2).map((item) => ({
          id: `backup-${item.id}`,
          icon: "history",
          title: item.title,
          detail: fmtRelative(Date.parse(item.updated_at) / 1000),
          tone: item.severity === "info" ? "info" : "warning",
          route: "snapshots",
        }));
    }).catch(() => {});
  }
  let recentActivity = $state<ActivityEntry[]>([]);
  let nowTick = $state(Date.now());
  function fmtRelative(at: number): string {
    void nowTick;
    return relativeTime(at);
  }

  async function fetchHistory(w: HistoryRange, force = false) {
    const cached = historyCache.get(w);
    if (!force && cached && Date.now() - cached.at < 5 * 60_000) {
      historySamples = cached.samples;
      return;
    }
    historyLoading = true;
    try {
      const samples = await loadHistory(w);
      historyCache.set(w, { at: Date.now(), samples });
      if (range === w) historySamples = samples;
    } catch {
      if (range === w) historySamples = [];
    } finally {
      if (range === w) historyLoading = false;
    }
  }

  function aggregateUsage(samples: AppSample[]): Record<string, { cpu: number; mem: number }> {
    const out: Record<string, { cpu: number; mem: number }> = {};
    for (const s of samples) {
      const prev = out[s.app] ?? { cpu: 0, mem: 0 };
      out[s.app] = {
        cpu: prev.cpu + (s.cpuPercent ?? 0),
        mem: prev.mem + (s.memoryBytes ?? 0),
      };
    }
    return out;
  }

  let sampling = false;
  async function refreshUsage() {
    if (sampling) return;
    sampling = true;
    try {
      usageMap = aggregateUsage(await loadAppUsage());
    } catch {
      usageMap = {};
    } finally {
      sampling = false;
    }
  }

  let askingDisks = false;
  async function refreshDisks() {
    if (askingDisks) return;
    askingDisks = true;
    try {
      disks = (await loadDisks()).map(diskReadings);
      diskFailed = false;
    } catch {
      disks = null;
      diskFailed = true;
    }
    askingDisks = false;
  }

  /** Calls `slow` every 20 seconds for as long as an answer takes. */
  async function patiently<T>(ask: () => Promise<T>, slow: () => void): Promise<T> {
    const timer = setInterval(slow, 20_000);
    try {
      return await ask();
    } finally {
      clearInterval(timer);
    }
  }

  const storageAnswered = poolAnswers();
  let askingStorage = false;
  let nextStorageAsk = 0;
  async function refreshStorage() {
    if (askingStorage) return;
    askingStorage = true;
    void refreshDisks();
    try {
      storage = await patiently(loadStorage, () => (storageAnswer = storageAnswered(undefined, true)));
      storageAnswer = storageAnswered();
      nextStorageAsk = Date.now() + 60_000;
    } catch (e) {
      storageAnswer = storageAnswered(e);
      nextStorageAsk = Date.now() + 5_000;
    }
    askingStorage = false;
  }

  function loadAll() {
    loadApps().then((a) => (apps = a)).catch(() => (apps = []));
    if (admin) {
      void refreshStorage();
      if (!appUpdates) {
        api.apps().then(({ installed }) => {
          installedUpdates = Object.fromEntries(installed.flatMap((a) => a.update ? [[a.id, a.update]] : []));
        }).catch(() => (installedUpdates = {}));
      }
      api.accounts().then((list) => (accounts = list)).catch(() => (nextStepsFailed = true));
      void refreshUsage();
      loadSensors().then((s) => (sensors = s)).catch(() => {});
      loadUps().then((u) => (ups = u)).catch(() => {});
      loadVms().then((v) => (vmsOverview = v)).catch(() => {});
      loadUpdates().then((u) => (updateStatus = u)).catch(() => {});
      if (!activityOverride) {
        loadBackupActivity();
        loadCloudStatus()
          .then((status) => {
            cloudStatus = status;
            cloudLastRun = backupResult(status);
          })
          .catch(() => {
            cloudLastRun = null;
            nextStepsFailed = true;
          });
        loadActivity()
          .then((rows) => (recentActivity = Array.isArray(rows) ? rows.slice(0, 3) : []))
          .catch(() => {});
      } else {
        cloudStatus = {};
      }
    }
  }

  let routerReachable = $state<boolean | null>(null);
  onMount(() => {
    loadAll();
    if (admin) {
      void fetchHistory(range);
    }
    if (!admin) return;
    const answered = poolAnswers();
    const load = async () => {
      try {
        const data = status(await patiently(api.smartPools, () => (answer = answered(undefined, true))));
        if (!data.busy && (answer !== "fresh" || Date.now() >= nextStorageAsk)) {
          if (answer !== "fresh") storageAnswer = answer;
          void refreshStorage();
        }
        answer = answered(undefined, data.busy === true);
        return data;
      } catch (e) {
        answer = answered(e);
        throw e;
      }
    };
    const stopPools = watchSmartPools(load, (data) => {
      smartBusy = Boolean(data?.activity);
      if (!data && answer !== "failed") return;
      if (!smartBusy || data?.pools.length) smartPools = data?.pools.filter((p) => p.recordState !== "destroyed" || p.job) ?? null;
    });
    async function checkRouter() {
      try {
        routerReachable = (await api.network()).routerReachable ?? null;
      } catch {
        routerReachable = null;
      }
    }
    void checkRouter();
    const stopUsage = pollVisible(() => {
      void checkRouter();
      // Later can open the dashboard before the first check has an answer.
      if (updateStatus?.checking) loadUpdates().then((u) => (updateStatus = u)).catch(() => {});
      return refreshUsage();
    }, 15_000);
    const refreshActivity = () => {
      // The dashboard may reconnect before the apps have finished starting.
      loadApps().then((a) => (apps = a)).catch(() => {});
      nowTick = Date.now();
      if (!activityOverride) {
        loadBackupActivity();
        loadCloudStatus()
          .then((status) => (cloudLastRun = backupResult(status)))
          .catch(() => (cloudLastRun = null));
        loadActivity()
          .then((rows) => (recentActivity = Array.isArray(rows) ? rows.slice(0, 3) : []))
          .catch(() => {});
      }
    };
    const stopSensors = pollVisible(() => {
      loadSensors().then((s) => (sensors = s)).catch(() => {});
      loadUps().then((u) => (ups = u)).catch(() => {});
      refreshActivity();
    }, 60_000);
    const stopDisks = pollVisible(() => {
      void refreshDisks();
    }, 15 * 60_000);
    const stopHistory = pollVisible(() => {
      void fetchHistory(range, true);
    }, 5 * 60_000);
    return () => {
      stopPools();
      stopUsage();
      stopSensors();
      stopDisks();
      stopHistory();
    };
  });

  $effect(() => {
    const w = range;
    if (admin) void fetchHistory(w);
  });

  const memoryUsed = $derived(stats ? stats.memoryTotalBytes - stats.memoryAvailableBytes : 0);
  const network = $derived(
    (stats?.network ?? []).reduce(
      (sum, i) => ({ down: sum.down + i.receiveBytesPerSecond, up: sum.up + i.transmitBytesPerSecond }),
      { down: 0, up: 0 },
    ),
  );
  const primaryNic = $derived(stats?.network?.[0]?.name ?? "");

  const unlockedPools = $derived((storage?.pools ?? []).filter((p) => p.health !== "locked" && !p.locked));
  const smartUsed = $derived(smartUsage(smartPools ?? []));
  const storageUsed = $derived(unlockedPools.reduce((sum, p) => sum + p.usedBytes, smartUsed ?? 0));
  const storageSize = $derived(unlockedPools.reduce((sum, p) => sum + p.sizeBytes, 0));

  const showGpuTab = $derived(admin && hasGpuTelemetry(historySamples));
  const chart = $derived(
    extractChartSeries(tab, historySamples, cpuHistory, networkHistory, stats?.memoryTotalBytes ?? 1),
  );
  const CHART_W = 640;
  const CHART_H = 148;
  const primaryPath = $derived(buildAreaPath(chart.primary, CHART_W, CHART_H, chart.maxPrimary));
  const secondaryPath = $derived(
    chart.secondary.length >= 2 ? buildAreaPath(chart.secondary, CHART_W, CHART_H, chart.maxSecondary) : null,
  );

  const cpuSensor = $derived(prioritySensor(sensors, "cpu"));
  const fanSensor = $derived(prioritySensor(sensors, "fan"));
  const powerSensor = $derived(prioritySensor(sensors, "power"));

  const peakDiskTemp = $derived(
    (disks ?? []).reduce((m, d) => (d.temperatureCelsius != null && d.temperatureCelsius > m ? d.temperatureCelsius : m), 0),
  );

  const diskEntries = $derived<DiskEntry[]>([
    ...disksAway(disks ?? [], storage?.disks ?? [], storage?.pools ?? [], smartPools ?? []).map((d): DiskEntry => ({
      key: `${d.pool}/${d.id}`,
      standing: "missing",
      name: d.model ? driveName({ model: d.model, sizeBytes: d.sizeBytes ?? 0 }, t) : "",
      tag: d.serial || d.id.replace(/^(serial|wwn)-/, ""),
      sizeBytes: d.sizeBytes,
      look: { rotational: !d.id.startsWith("nvme-"), transport: d.id.startsWith("nvme-") ? "nvme" : "" },
      pool: d.pool,
    })),
    ...(disks ?? []).map((disk): DiskEntry => {
      const standing = standingOf(disk, storage?.disks.some((d) => d.silent && d.disk.id === disk.id));
      return {
        key: disk.id,
        standing,
        name: driveName(disk, t),
        tag: driveTag(disk, disks ?? [], t) || (standing === "good" || standing === "unknown" ? "" : disk.serial),
        sizeBytes: disk.sizeBytes,
        look: disk,
        notes: disk.healthNotes,
        temperatureCelsius: disk.temperatureCelsius,
        asleep: disk.asleep,
      };
    }),
  ]);

  const healthyDiskCount = $derived(diskEntries.filter((d) => d.standing === "good").length);

  const SEGMENT_COLORS = ["#1565ef", "#6366f1", "#10b981", "#f59e0b", "#8490a3"];

  function scrubSummary(pool: Pool): string {
    const check = pool.checks?.[0];
    if (!check) return "";
    if (check.running) return t("overview-pool-scrub-running");
    if (check.lastFinished) {
      const when = fmtRelative(check.lastFinished);
      if (check.lastResult === "failed") return t("overview-pool-scrub-failed", { when });
      return t("overview-pool-scrub-ok", { when });
    }
    return "";
  }

  // Active Workloads: apps + non-template VMs.
  const vmList = $derived((vmsOverview?.vms ?? []).filter((v) => !v.template));
  const vmJobs = $derived(
    Object.fromEntries((vmsOverview?.jobs ?? []).filter((j) => j.state === "running").map((j) => [j.vm, j])),
  );

  // Backups & Activity items (Concept 1).
  const offerCheck = $derived(admin && updateStatus?.supported && !updateStatus.checking &&
    (!updateStatus.lastCheck || !!updateStatus.lastCheck.error));

  async function openActivity(item: OverviewActivityItem) {
    if (item.id === "system-update" && offerCheck) {
      try {
        updateStatus = await api.checkUpdates();
      } catch {
        // Settings can show the error and offer another check.
      }
    }
    if (item.route) onnavigate?.(item.route);
  }

  const activityItems = $derived.by<OverviewActivityItem[]>(() => {
    if (activityOverride) return activityOverride;
    const list: OverviewActivityItem[] = [...recentBackups];
    if (cloudLastRun) {
      list.push({
        id: "cloud-backup",
        icon: cloudLastRun.ok ? "upload" : "triangle-alert",
        tone: cloudLastRun.ok ? "success" : "warning",
        title: cloudLastRun.ok ? t("overview-activity-cloud-ok") : t("overview-activity-cloud-failed"),
        detail: cloudLastRun.at == null ? "" : fmtRelative(cloudLastRun.at),
        route: "snapshots",
      });
    }
    const checked = !!updateStatus?.lastCheck && !updateStatus.lastCheck.error;
    if (updateStatus && (checked || updateStatus.installed)) {
      const hasUpdate = isUpdateAvailable(updateStatus);
      const offered = hasUpdate ? updateStatus.lastCheck?.release : undefined;
      const formatRel = (r?: { channel: string; sequence: number }) => (r ? `${r.channel} #${r.sequence}` : "");
      list.push({
        id: "system-update",
        icon: hasUpdate ? "download" : "circle-check",
        tone: hasUpdate ? "info" : "success",
        title: hasUpdate
          ? t("overview-activity-update-available", { version: formatRel(offered) })
          : updateStatus.installed
            ? t("overview-activity-update-current", { version: formatRel(updateStatus.installed) })
            : t("overview-activity-up-to-date"),
        detail: hasUpdate
          ? t("overview-activity-update-ready")
          : updateStatus.installed && checked
            ? t("overview-activity-up-to-date")
            : "",
        route: "settings",
      });
    }
    if (disks && disks.length > 0) {
      const measured = diskEntries.filter((d) => d.standing !== "unknown").length;
      const allHealthy = healthyDiskCount === diskEntries.length;
      const details = [
        peakDiskTemp > 0 ? t("overview-activity-peak-temp", { temp: peakDiskTemp }) : "",
        ups ? `${ups.model || "UPS"} ${ups.charge != null ? `${ups.charge}%` : ""}`.trim() : "",
      ].filter(Boolean);
      list.push({
        id: "drive-health",
        icon: allHealthy ? "shield-check" : "shield",
        tone: allHealthy ? "success" : "info",
        title: measured ? t("overview-activity-drives", { healthy: healthyDiskCount, total: measured }) : t("health-unknown"),
        detail: details.join(" · "),
        route: "disks",
      });
    }
    if (list.length < 3 && recentActivity.length > 0) {
      for (const [index, entry] of recentActivity.slice(0, 3 - list.length).entries()) {
        const { ok } = activityLabel(entry);
        list.push({
          id: `audit-${entry.at}-${entry.action}-${index}`,
          icon: ok ? "history" : "triangle-alert",
          tone: ok ? "info" : "warning",
          title: activityTitle(entry),
          detail: [entry.actor, entry.agent, fmtRelative(entry.at)].filter(Boolean).join(" · "),
          route: "activity",
        });
      }
    }
    return list.slice(0, 3);
  });

  let controlled = $state<RunningApp | null>(null);
  let controlAction = $state("start");
  let controlOpen = $state(false);
  function controlApp(app: RunningApp, next: string) {
    controlled = app;
    controlAction = next;
    controlOpen = true;
  }
  const openExternal = (url: string) => window.open(url, "_blank", "noopener,noreferrer");

  const rangeOptions = [
    { value: "24h", label: "24h" },
    { value: "7d", label: "7d" },
    { value: "30d", label: "30d" },
  ];

  const poolTone = (health: string) =>
    health === "online" ? "success" : health === "degraded" ? "warning" : health === "locked" ? "neutral" : "error";
</script>

{#snippet unsure(answer: Answer)}
  {#if answer === "late"}<Badge tone="warning">{t("health-attention")}</Badge>
  {:else}<Badge tone="neutral">{t(answer === "busy" ? "ui-pools-busy" : answer === "offline" ? "storage-offline" : "storage-starting")}</Badge>{/if}
{/snippet}

{#snippet sensorWarning(sensor: Sensor | undefined)}
  {#if sensor && sensor.level !== "ok"}
    <Badge tone={sensor.level === "critical" ? "error" : "warning"}>{t(`notifications-severity-${sensor.level}`)}</Badge>
  {/if}
{/snippet}

<div class="dashboard">
  <header class="dash-head">
    <div class="head-id">
      <h1>{stats?.hostname ?? t("overview-title")}</h1>
      {#if routerReachable === false}
        <button type="button" class="link-btn" onclick={() => onnavigate?.("network")}>{t("net-no-router")}</button>
      {:else if stats}
        <span class="online-pill">
          {t(routerReachable ? "overview-online-pill" : "settings-rail-uptime", { uptime: duration(stats.uptimeSeconds) })}
        </span>
      {/if}
    </div>
    {#if admin}
      <div class="head-range">
        <Segmented label={t("overview-range-label")} options={rangeOptions} bind:value={range} />
      </div>
    {/if}
  </header>

  {#if nextSteps.length > 0}
    <Section title={t("overview-next-steps-title")}>
      {#snippet actions()}
        <Button variant="ghost" onclick={dismissNextSteps}>{t("overview-next-steps-dismiss")}</Button>
      {/snippet}
      {#each nextSteps as step, i (step.id)}
        <Row
          icon={step.icon}
          title={t(`overview-next-step-${step.id}-title`)}
          subtitle={t(`overview-next-step-${step.id}-hint`)}
        >
          {#snippet trailing()}
            <Button variant={i === 0 && !step.optional ? "primary" : "default"} onclick={() => onnavigate?.(step.route)}>
              {t(`overview-next-step-${step.id}-action`)}
            </Button>
          {/snippet}
        </Row>
      {/each}
    </Section>
  {/if}

  <div class="hw-grid" class:single={!admin}>
    <section class="card chart-card">
      <div class="chart-head">
        <div class="chart-tabs" role="tablist" aria-label={t("overview-telemetry-tabs")}>
          <button
            type="button"
            role="tab"
            class="tab-pill"
            class:active={tab === "throughput"}
            aria-selected={tab === "throughput"}
            onclick={() => (tab = "throughput")}
          >
            {t("overview-tab-throughput")}
          </button>
          <button
            type="button"
            role="tab"
            class="tab-pill"
            class:active={tab === "memory"}
            aria-selected={tab === "memory"}
            onclick={() => (tab = "memory")}
          >
            {t("overview-tab-memory")}
          </button>
          {#if admin}
            <button
              type="button"
              role="tab"
              class="tab-pill"
              class:active={tab === "disk"}
              aria-selected={tab === "disk"}
              onclick={() => (tab = "disk")}
            >
              {t("overview-tab-disk")}
            </button>
          {/if}
          {#if showGpuTab}
            <button
              type="button"
              role="tab"
              class="tab-pill"
              class:active={tab === "gpu"}
              aria-selected={tab === "gpu"}
              onclick={() => (tab = "gpu")}
            >
              {t("overview-tab-gpu")}
            </button>
          {/if}
        </div>
        <span class="chart-meta">
          {#if tab === "throughput" && primaryNic}
            {primaryNic} · {chart.peakLabel}
          {:else}
            {chart.peakLabel}
          {/if}
        </span>
      </div>

      <div class="chart-stage" class:loading={historyLoading}>
        <svg viewBox="0 0 {CHART_W} {CHART_H}" preserveAspectRatio="none" role="img" aria-label={chart.primaryLabel}>
          <defs>
            <linearGradient id="enz-grad-primary" x1="0" y1="0" x2="0" y2="1">
              <stop offset="0%" stop-color="var(--enz-accent)" stop-opacity="0.24" />
              <stop offset="100%" stop-color="var(--enz-accent)" stop-opacity="0.01" />
            </linearGradient>
            <linearGradient id="enz-grad-secondary" x1="0" y1="0" x2="0" y2="1">
              <stop offset="0%" stop-color="var(--enz-success)" stop-opacity="0.18" />
              <stop offset="100%" stop-color="var(--enz-success)" stop-opacity="0.01" />
            </linearGradient>
          </defs>

          <line x1="0" y1="36" x2={CHART_W} y2="36" class="grid-line" />
          <line x1="0" y1="74" x2={CHART_W} y2="74" class="grid-line" />
          <line x1="0" y1="112" x2={CHART_W} y2="112" class="grid-line" />

          {#if secondaryPath}
            <path d={secondaryPath.area} fill="url(#enz-grad-secondary)" />
            <path d={secondaryPath.line} fill="none" stroke="var(--enz-success)" stroke-width="1.8" vector-effect="non-scaling-stroke" />
          {/if}
          {#if primaryPath.line}
            <path d={primaryPath.area} fill="url(#enz-grad-primary)" />
            <path d={primaryPath.line} fill="none" stroke="var(--enz-accent)" stroke-width="2" vector-effect="non-scaling-stroke" />
          {/if}
        </svg>
      </div>

      <div class="kpi-strip" class:cols-3={!admin}>
        <div class="kpi">
          <span class="kpi-label">
            {stats ? t("overview-kpi-cpu-cores", { count: stats.cpuCount }) : t("stat-cpu")}
          </span>
          <div class="kpi-val">
            <strong class="tone-success">{stats ? `${Math.round(stats.cpuPercent)}%` : "–"}</strong>
            {#if stats}<span class="kpi-sub">load {stats.load[0].toFixed(2)}</span>{/if}
          </div>
        </div>

        <div class="kpi">
          <span class="kpi-label">{t("stat-memory")}</span>
          <div class="kpi-val">
            <strong>{stats ? binaryBytes(memoryUsed) : "–"}</strong>
            {#if stats}<span class="kpi-sub">/ {binaryBytes(stats.memoryTotalBytes)}</span>{/if}
          </div>
        </div>

        <div class="kpi">
          <span class="kpi-label">{t("overview-kpi-network")}</span>
          <div class="kpi-val">
            <strong class="tone-accent">{stats ? `${bytes(network.down)}/s` : "–"}</strong>
            {#if stats}<span class="kpi-sub">/ {bytes(network.up)}/s</span>{/if}
          </div>
        </div>

        {#if admin}
          <div class="kpi">
            <span class="kpi-label">{t("overview-kpi-storage")}</span>
            <div class="kpi-val">
              <strong>{storageSize || smartUsed != null ? bytes(storageUsed) : "–"}</strong>
              {#if storageSize && !smartPools?.length}<span class="kpi-sub">/ {bytes(storageSize)}</span>{/if}
            </div>
          </div>
        {/if}
      </div>
    </section>

    {#if admin}
      <section class="card bays-card">
        <div class="card-head">
          <h2>{t("disks-title")}</h2>
          {#if disks}
            <button type="button" class="link-btn" onclick={() => onnavigate?.("disks")}>
              {t("overview-bays-count", { count: disks.length })}
            </button>
          {/if}
        </div>

        {#if diskFailed}
          <p role="alert" class="tone-warning">{t("overview-disks-failed")}</p>
        {:else if disks === null}
          <p class="empty-inline">{t("loading")}</p>
        {:else if diskEntries.length > 0}
          <DiskSummary disks={diskEntries} onshow={(d) => onnavigate?.(d.standing === "missing" ? `pool:${d.pool}` : `disk:${d.key}`)} />
        {:else}
          <p class="empty-inline">{t("disks-empty")}</p>
        {/if}

        <div class="thermal-rows">
          <div class="thermal-row">
            <span class="thermal-label">{t("overview-thermal-cpu")}</span>
            <strong class="thermal-val">
              {cpuSensor ? `${Math.round(cpuSensor.value)} ${cpuSensor.unit}` : "–"}
            </strong>
            {@render sensorWarning(cpuSensor)}
          </div>
          <div class="thermal-row">
            <span class="thermal-label">{t("overview-thermal-fan")}</span>
            <strong class="thermal-val">
              {fanSensor ? `${Math.round(fanSensor.value).toLocaleString(dateLocale())} ${fanSensor.unit}` : "–"}
            </strong>
            {@render sensorWarning(fanSensor)}
          </div>
          <div class="thermal-row">
            <span class="thermal-label">{ups?.model || t("overview-thermal-ups")}</span>
            {#if ups}
              <strong class="thermal-val" class:tone-success={ups.state === "mains"} class:tone-warning={ups.state !== "mains"}>
                {[
                  t(`power-ups-badge-${ups.state}`),
                  ups.charge != null ? `${ups.charge}%` : "",
                  powerSensor ? `${Math.round(powerSensor.value)} ${powerSensor.unit}` : "",
                ]
                  .filter(Boolean)
                  .join(" · ")}
              </strong>
            {:else if powerSensor}
              <strong class="thermal-val">{Math.round(powerSensor.value)} {powerSensor.unit}</strong>
            {:else}
              <strong class="thermal-val muted">–</strong>
            {/if}
            {@render sensorWarning(powerSensor)}
          </div>
        </div>
      </section>
    {/if}
  </div>

  <div class="work-grid" class:single={!admin}>
    {#if admin}
      <div class="left-stack">
        <section class="card pools-card">
          <div class="card-head">
            <h2>{t("overview-pools")}</h2>
            <button type="button" class="link-btn" onclick={() => onnavigate?.("pools")}>
              {disks ? t("overview-pools-and-disks", { count: disks.length }) : t("overview-pools-all")} ›
            </button>
          </div>

          {#if poolsAnswer === "late"}
            <p class="empty-inline">{t("storage-late")} · {t(smartPools || storage?.pools.length ? "storage-late-known" : "storage-late-hint")}</p>
          {:else if poolsAnswer === "offline"}
            <p class="empty-inline">{t("storage-offline")} · {t("storage-updates-itself")}</p>
          {:else if poolsAnswer === "starting" || (poolsAnswer === "busy" && !(smartPools && storage))}
            <p class="empty-inline">{t(poolsAnswer === "busy" ? "ui-pools-busy" : "storage-starting")} · {t("storage-updates-itself")}</p>
          {/if}
          {#if smartBusy && !smartPools?.length}<p class="empty-inline">{t("loading")}</p>{/if}
          {#if !storage?.pools.length && !smartPools?.length && (!storage || !smartPools)}
            {#if !smartBusy && (poolsAnswer === "fresh" || poolsAnswer === "failed")}<p class="empty-inline">—</p>{/if}
          {:else if !storage?.pools.length && !smartPools?.length}
            <p class="empty-inline">{t("pools-none")}</p>
          {:else}
            <div class="pool-list">
              {#each smartPools ?? [] as item (item.pool)}
                {@const attention = !item.settling && smartNeedsAttention(item)}
                <div class="pool-item">
                  <div class="pool-top">
                    <div class="pool-id">
                      <Icon name="layers" size={15} />
                      <span class="pool-name">{nameOf(item)}</span>
                      <span class="pool-layout">{t("ui-smart-pool-smart-pool")}</span>
                    </div>
                    <div class="pool-right">
                      {#if item.inventory?.usedBytes != null}<strong>{bytes(item.inventory.usedBytes)}</strong>{/if}
                      {#if answer !== "fresh"}{@render unsure(answer)}
                      {:else if item.settling}<Badge tone="neutral">{t("smart-parity-checking")}</Badge>
                      {:else if opening(item)}<Badge tone="neutral">{t("backups-preparing")}</Badge>
                      {:else if !attention && reopeningFolders(item)}<Badge tone="neutral">{t("smart-reopening")}</Badge>
                      {:else}<Badge tone={attention ? "warning" : "success"}>{t(attention ? "health-attention" : "health-pool-online")}</Badge>{/if}
                    </div>
                  </div>
                  {#if attention && item.recovery.reason}<p class="empty-inline">{item.recovery.reason}</p>{/if}
                </div>
              {/each}
              {#each storage?.pools ?? [] as pool (pool.name)}
                {@const isLocked = pool.health === "locked" || Boolean(pool.locked)}
                {@const closed = isPoolClosed(pool)}
                {@const segs = isLocked ? [] : poolBreakdown(pool, t("overview-pool-other"))}
                {@const scrub = scrubSummary(pool)}
                <div class="pool-item">
                  <div class="pool-top">
                    <div class="pool-id">
                      <span class="pool-icon">
                        <Icon name={isLocked ? "lock" : pool.kind === "btrfs" ? "zap" : "database"} size={15} />
                      </span>
                      <span class="pool-name">{pool.name}</span>
                      <span class="pool-layout">
                        {isLocked ? t("overview-pool-encrypted", { kind: formatPoolLayout(pool.kind, pool.layout) }) : formatPoolLayout(pool.kind, pool.layout)}
                      </span>
                      {#if isLocked && pool.sizeBytes > 0}
                        <span class="pool-layout">· {bytes(pool.sizeBytes)}</span>
                      {/if}
                    </div>
                    <div class="pool-right">
                      {#if !isLocked}
                        <span class="pool-usage">
                          {#if closed}
                            <span class="muted">{t("pool-size-closed")}</span>
                          {:else}
                            <strong>{bytes(pool.usedBytes)}</strong>
                            <span class="muted">{t("overview-of-total", { total: bytes(pool.sizeBytes) })}</span>
                          {/if}
                        </span>
                        {#if poolsAnswer !== "fresh"}{@render unsure(poolsAnswer)}
                        {:else if pool.health === "online" && silentMember(pool, storage?.disks ?? [])}<Badge tone="warning">{t("pool-disk-silent")}</Badge>
                        {:else}<Badge tone={poolTone(displayedPoolHealth(pool))}>{t(`health-pool-${displayedPoolHealth(pool)}`)}</Badge>{/if}
                      {:else}
                        <Badge tone="neutral">{t("health-pool-locked")}</Badge>
                        <Button target={pool.name} onclick={() => onnavigate?.(`pool:${pool.name}`)}>
                          {t("overview-pool-unlock")}
                        </Button>
                      {/if}
                    </div>
                  </div>

                  {#if !isLocked && !closed}
                    <div class="seg-track" role="img" aria-label="{pool.name} usage">
                      {#each segs as seg, i}
                        <span
                          class="seg-bar"
                          style:width="{seg.pct}%"
                          style:background={SEGMENT_COLORS[i]}
                          title="{seg.label}: {bytes(seg.bytes)}"
                        ></span>
                      {/each}
                    </div>

                    {#if segs.length > 0 || scrub}
                      <div class="pool-foot">
                        <div class="seg-legend">
                          {#each segs as seg, i}
                            <span class="legend-item">
                              <span class="legend-dot" style:background={SEGMENT_COLORS[i]}></span>
                              <span>{seg.label} {bytes(seg.bytes)}</span>
                            </span>
                          {/each}
                        </div>
                        {#if scrub}
                          <span class="scrub-note">{scrub}</span>
                        {/if}
                      </div>
                    {/if}
                  {/if}
                </div>
              {/each}
            </div>
          {/if}
        </section>

        <section class="card activity-card">
          <div class="card-head">
            <h2>{t("overview-backups-activity")}</h2>
            <span class="links">
              <button type="button" class="link-btn" onclick={() => onnavigate?.("snapshots")}>
                {t("nav-snapshots")} ›
              </button>
              <button type="button" class="link-btn" onclick={() => onnavigate?.("activity")}>
                {t("overview-activity-all")} ›
              </button>
            </span>
          </div>

          {#if activityItems.length === 0}
            <p class="empty-inline">{t("overview-activity-empty")}</p>
          {:else}
            <div class="activity-list">
              {#each activityItems as item (item.id)}
                <button
                  type="button"
                  class="activity-row"
                  onclick={() => openActivity(item)}
                >
                  <span class="act-icon {item.tone}">
                    <Icon name={item.icon} size={15} />
                  </span>
                  <div class="act-copy">
                    <span class="act-title">{item.title}</span>
                    {#if item.detail}
                      <span class="act-detail">{item.detail}</span>
                    {/if}
                  </div>
                  {#if item.id === "system-update" && offerCheck}
                    <span class="link-btn">{t("updates-check")} ›</span>
                  {/if}
                </button>
              {/each}
            </div>
          {/if}
        </section>
      </div>
    {/if}

    <!-- Active Workloads: Unified Apps & VMs -->
    <section class="card workloads-card">
      <div class="card-head">
        <h2>{t("overview-workloads-title")}</h2>
        {#if admin}
          <button type="button" class="link-btn" onclick={() => onnavigate?.("apps")}>
            {t("overview-workloads-all")} ›
          </button>
        {/if}
      </div>

      {#if (!apps || apps.length === 0) && vmList.length === 0}
        <p class="empty-inline">{t("overview-workloads-empty")}</p>
      {:else}
        <div class="workload-list">
          {#each apps ?? [] as app (app.id)}
            {@const url = app.webUrl ?? (app.customWeb ? customWebUrl(app.customWeb, stats?.hostname) : undefined)}
            {@const u = usageMap[app.id]}
            {@const updateVer = (appUpdates ?? installedUpdates)[app.id]}
            <div class="wl-row">
              <div class="wl-left">
                <AppTile id={app.id} name={app.name} hasIcon={app.hasIcon} size={32} />
                <div class="wl-name-wrap">
                  <span class="wl-name">{app.name}</span>
                  {#if updateVer}
                    <span class="ver-pill">{updateVer}</span>
                  {/if}
                </div>
              </div>

              <div class="wl-right">
                {#if app.status === "unhealthy"}
                  <Badge tone="error">{t("apps-status-unhealthy")}</Badge>
                {:else if app.status === "stopped"}
                  <Badge tone="neutral">{t(app.waiting ? "apps-waiting" : "apps-status-stopped")}</Badge>
                {:else if app.status === "starting"}
                  <Badge tone="neutral">{t("apps-status-starting")}</Badge>
                {:else if u && (u.cpu > 0 || u.mem > 0)}
                  <span class="wl-metric">{u.cpu.toFixed(1)}% · {binaryBytes(u.mem)}</span>
                {:else}
                  <Badge tone="success">{t("apps-status-running")}</Badge>
                {/if}

                {#if app.status === "unhealthy" && admin}
                  <Button target={app.name} onclick={() => controlApp(app, "restart")}>
                    {t("overview-app-restart")}
                  </Button>
                {:else if app.status === "stopped" && admin}
                  <Button target={app.name} onclick={() => controlApp(app, "start")}>
                    {t("overview-app-start-short")}
                  </Button>
                {:else if url && app.status === "running"}
                  <Button target={app.name} onclick={() => openExternal(url)}>
                    {t("overview-app-open-short")}
                  </Button>
                {/if}
              </div>
            </div>
          {/each}

          {#if admin}
            {#each vmList as vm (vm.name)}
              {@const job = vmJobs[vm.name]}
              <div
                class="wl-row clickable"
                role="button"
                tabindex="0"
                onclick={() => onnavigate?.(`vm:${vm.name}`)}
                onkeydown={(e) => { if (e.key === "Enter" || e.key === " ") { e.preventDefault(); onnavigate?.(`vm:${vm.name}`); } }}
              >
                <div class="wl-left">
                  <span class="vm-tile"><Icon name="monitor" size={16} /></span>
                  <div class="wl-name-wrap">
                    <span class="wl-name">{vm.name}</span>
                    <span class="vm-tag">
                      VM{#if vm.passthrough.length} · {vm.passthrough[0]}{/if}
                    </span>
                  </div>
                </div>

                <div class="wl-right">
                  {#if job}
                    <Badge tone="accent">
                      {t("overview-vm-job", { kind: job.kind, pct: Math.round(job.permille / 10) })}
                    </Badge>
                  {:else}
                    <span class="wl-metric">{vm.vcpus} vCPU · {binaryBytes(vm.memoryBytes, 0)}</span>
                  {/if}
                  <Badge tone={stateTone[vm.state as keyof typeof stateTone] ?? "neutral"}>
                    {stateLabel(vm.state)}
                  </Badge>
                </div>
              </div>
            {/each}
          {/if}
        </div>
      {/if}
    </section>
  </div>
</div>

<ChangeDialog
  icon={controlAction === "stop" ? "square" : controlAction === "start" ? "play" : "refresh-cw"}
  bind:open={controlOpen}
  title={t(`apps-${controlAction}-title`, { name: controlled?.name ?? "" })}
  confirm={t(`apps-${controlAction}`)}
  done={t(`apps-${controlAction}-done`, { name: controlled?.name ?? "" })}
  request={() => (controlled ? { operation: "app-control", params: { id: controlled.id, action: controlAction } } : null)}
  ondone={loadAll}
/>

<style>
  .dashboard {
    container-type: inline-size;
    display: flex;
    flex-direction: column;
    gap: var(--enz-space-7);
    width: 100%;
  }

  .dash-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    flex-wrap: wrap;
    gap: var(--enz-space-4);
  }
  .head-id {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: var(--enz-space-4);
  }
  h1 {
    margin: 0;
    font-size: var(--enz-text-title1);
    font-weight: var(--enz-weight-bold);
    letter-spacing: -0.025em;
    line-height: 1.15;
  }
  .online-pill {
    display: inline-flex;
    align-items: center;
    padding: 3px 10px;
    border-radius: var(--enz-radius-full);
    background: var(--enz-success-soft);
    color: var(--enz-tone-success-fg);
    font-size: var(--enz-text-footnote);
    font-weight: var(--enz-weight-semibold);
  }

  .card {
    background: var(--enz-surface);
    border: var(--enz-stroke-hairline) solid var(--enz-border);
    border-radius: var(--enz-shape-card);
    padding: var(--enz-space-7);
    display: flex;
    flex-direction: column;
    gap: var(--enz-space-5);
    min-width: 0;
    box-shadow: var(--enz-elevation-1);
  }
  .card-head {
    display: flex;
    align-items: flex-start;
    justify-content: space-between;
    gap: var(--enz-space-4);
  }
  .card-head h2 {
    margin: 0;
    font-size: var(--enz-text-section);
    font-weight: var(--enz-weight-semibold);
    letter-spacing: -0.01em;
  }
  .card-sub {
    margin: 2px 0 0;
    font-size: var(--enz-text-footnote);
    color: var(--enz-text-muted);
  }
  .links { display: flex; flex-wrap: wrap; justify-content: flex-end; gap: 0 var(--enz-space-4); }
  .link-btn {
    border: 0;
    background: transparent;
    color: var(--enz-accent);
    font-size: var(--enz-text-footnote);
    font-weight: var(--enz-weight-medium);
    cursor: pointer;
    padding: 2px 4px;
    border-radius: var(--enz-radius-sm);
    white-space: nowrap;
  }
  .link-btn:hover {
    background: var(--enz-overlay-hover);
  }

  .hw-grid {
    display: grid;
    grid-template-columns: minmax(0, 1.85fr) minmax(300px, 1fr);
    gap: var(--enz-space-6);
  }
  .hw-grid.single {
    grid-template-columns: 1fr;
  }

  .chart-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    flex-wrap: wrap;
    gap: var(--enz-space-3);
  }
  .chart-tabs {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: var(--enz-space-2);
  }
  .tab-pill {
    border: 0;
    background: transparent;
    color: var(--enz-text-muted);
    font-size: var(--enz-text-footnote);
    font-weight: var(--enz-weight-medium);
    padding: 5px 11px;
    border-radius: var(--enz-radius-md);
    cursor: pointer;
    transition: background var(--enz-motion-fast) ease, color var(--enz-motion-fast) ease;
  }
  .tab-pill:hover {
    background: var(--enz-overlay-hover);
    color: var(--enz-text);
  }
  .tab-pill.active {
    background: var(--enz-accent-soft);
    color: var(--enz-accent-ink-on-soft);
    font-weight: var(--enz-weight-semibold);
  }
  .chart-meta {
    font-size: var(--enz-text-footnote);
    color: var(--enz-text-muted);
    white-space: nowrap;
  }

  .chart-stage {
    width: 100%;
    height: 148px;
    transition: opacity var(--enz-motion-fast) ease;
  }
  .chart-stage.loading {
    opacity: 0.6;
  }
  .chart-stage svg {
    display: block;
    width: 100%;
    height: 100%;
  }
  .grid-line {
    stroke: var(--enz-border);
    stroke-width: 1;
    stroke-opacity: 0.55;
    vector-effect: non-scaling-stroke;
  }

  .kpi-strip {
    display: grid;
    grid-template-columns: repeat(4, minmax(0, 1fr));
    gap: var(--enz-space-5);
    padding-top: var(--enz-space-5);
    border-top: var(--enz-stroke-hairline) solid var(--enz-border);
  }
  .kpi-strip.cols-3 {
    grid-template-columns: repeat(3, minmax(0, 1fr));
  }
  .kpi {
    display: flex;
    flex-direction: column;
    gap: 2px;
    min-width: 0;
  }
  .kpi-label {
    font-size: var(--enz-text-label);
    color: var(--enz-text-muted);
  }
  .kpi-val {
    display: flex;
    align-items: baseline;
    flex-wrap: wrap;
    gap: var(--enz-space-2);
    font-size: var(--enz-text-section);
  }
  .kpi-val strong {
    font-weight: var(--enz-weight-bold);
    letter-spacing: -0.015em;
  }
  .kpi-sub {
    font-size: var(--enz-text-footnote);
    color: var(--enz-text-muted);
  }
  .tone-success { color: var(--enz-tone-success-fg); }
  .tone-accent { color: var(--enz-accent); }
  .tone-warning { color: var(--enz-tone-warning-fg); }
  .muted { color: var(--enz-text-muted); }

  .thermal-rows {
    display: flex;
    flex-direction: column;
    margin-top: auto;
  }
  .thermal-row {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--enz-space-4);
    padding: var(--enz-space-3) 0;
    border-top: var(--enz-stroke-hairline) solid var(--enz-border);
    font-size: var(--enz-text-body);
  }
  .thermal-label {
    color: var(--enz-text-muted);
  }
  .thermal-val {
    font-weight: var(--enz-weight-semibold);
    text-align: right;
  }

  .work-grid {
    display: grid;
    grid-template-columns: minmax(0, 1.32fr) minmax(0, 1fr);
    gap: var(--enz-space-6);
    align-items: start;
  }
  .work-grid.single {
    grid-template-columns: 1fr;
  }
  .left-stack {
    display: flex;
    flex-direction: column;
    gap: var(--enz-space-6);
    min-width: 0;
  }

  .pool-list {
    display: flex;
    flex-direction: column;
  }
  .pool-item {
    display: flex;
    flex-direction: column;
    gap: var(--enz-space-3);
    padding: var(--enz-space-5) 0;
    border-top: var(--enz-stroke-hairline) solid var(--enz-border);
  }
  .pool-item:first-child {
    border-top: 0;
    padding-top: 0;
  }
  .pool-item:last-child {
    padding-bottom: 0;
  }
  .pool-top {
    display: flex;
    align-items: center;
    justify-content: space-between;
    flex-wrap: wrap;
    gap: var(--enz-space-3);
  }
  .pool-id {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: var(--enz-space-2);
    min-width: 0;
  }
  .pool-icon {
    color: var(--enz-text-muted);
    display: inline-flex;
  }
  .pool-name {
    font-weight: var(--enz-weight-semibold);
    font-size: var(--enz-text-body);
  }
  .pool-layout {
    font-size: var(--enz-text-footnote);
    color: var(--enz-text-muted);
  }
  .pool-right {
    display: flex;
    align-items: center;
    gap: var(--enz-space-3);
  }
  .pool-usage {
    font-size: var(--enz-text-footnote);
    white-space: nowrap;
  }

  .seg-track {
    display: flex;
    height: 7px;
    border-radius: var(--enz-radius-full);
    background: var(--enz-meter-track);
    overflow: hidden;
  }
  .seg-bar {
    height: 100%;
    border-radius: var(--enz-radius-full);
  }
  .pool-foot {
    display: flex;
    align-items: center;
    justify-content: space-between;
    flex-wrap: wrap;
    gap: var(--enz-space-3);
    font-size: var(--enz-text-label);
    color: var(--enz-text-muted);
  }
  .seg-legend {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: var(--enz-space-4);
  }
  .legend-item {
    display: inline-flex;
    align-items: center;
    gap: 5px;
  }
  .legend-dot {
    width: 7px;
    height: 7px;
    border-radius: 2px;
    flex: none;
  }
  .scrub-note {
    white-space: nowrap;
  }

  .activity-list {
    display: flex;
    flex-direction: column;
  }
  .activity-row {
    display: flex;
    align-items: center;
    gap: var(--enz-space-4);
    padding: var(--enz-space-4) var(--enz-space-2);
    border: 0;
    border-top: var(--enz-stroke-hairline) solid var(--enz-border);
    background: transparent;
    color: var(--enz-text);
    text-align: left;
    cursor: pointer;
    border-radius: var(--enz-radius-md);
    transition: background var(--enz-motion-fast) ease;
  }
  .activity-row:first-child {
    border-top: 0;
  }
  .activity-row:hover {
    background: var(--enz-overlay-hover);
  }
  .act-icon {
    flex: none;
    width: 30px;
    height: 30px;
    border-radius: var(--enz-radius-full);
    display: grid;
    place-items: center;
  }
  .act-icon.success {
    background: var(--enz-success-soft);
    color: var(--enz-tone-success-fg);
  }
  .act-icon.warning {
    background: var(--enz-warning-soft);
    color: var(--enz-tone-warning-fg);
  }
  .act-icon.error {
    background: var(--enz-danger-soft);
    color: var(--enz-tone-error-fg);
  }
  .act-icon.info {
    background: var(--enz-accent-soft);
    color: var(--enz-accent-ink-on-soft);
  }
  .act-copy {
    display: flex;
    flex-direction: column;
    gap: 1px;
    min-width: 0;
  }
  .act-title {
    font-size: var(--enz-text-body);
    font-weight: var(--enz-weight-semibold);
  }
  .act-detail {
    font-size: var(--enz-text-footnote);
    color: var(--enz-text-muted);
  }

  .workload-list {
    display: flex;
    flex-direction: column;
  }
  .wl-row {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--enz-space-4);
    padding: var(--enz-space-4) var(--enz-space-2);
    border-top: var(--enz-stroke-hairline) solid var(--enz-border);
    border-radius: var(--enz-radius-md);
  }
  .wl-row:first-child {
    border-top: 0;
    padding-top: var(--enz-space-1);
  }
  .wl-row:last-child {
    padding-bottom: var(--enz-space-1);
  }
  .wl-row.clickable {
    cursor: pointer;
    transition: background var(--enz-motion-fast) ease;
  }
  .wl-row.clickable:hover {
    background: var(--enz-overlay-hover);
  }
  .wl-left {
    display: flex;
    align-items: center;
    gap: var(--enz-space-4);
    min-width: 0;
  }
  .wl-name-wrap {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: var(--enz-space-2);
    min-width: 0;
  }
  .wl-name {
    font-weight: var(--enz-weight-semibold);
    font-size: var(--enz-text-body);
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .ver-pill {
    padding: 1px 7px;
    border-radius: var(--enz-radius-full);
    background: var(--enz-accent-soft);
    color: var(--enz-accent-ink-on-soft);
    font-size: var(--enz-text-label);
    font-weight: var(--enz-weight-semibold);
  }
  .vm-tile {
    flex: none;
    width: 32px;
    height: 32px;
    border-radius: var(--enz-radius-md);
    background: var(--enz-background);
    border: var(--enz-stroke-hairline) solid var(--enz-border);
    display: grid;
    place-items: center;
    color: var(--enz-text-muted);
  }
  .vm-tag {
    font-size: var(--enz-text-footnote);
    color: var(--enz-text-muted);
  }
  .wl-right {
    display: flex;
    align-items: center;
    gap: var(--enz-space-3);
    flex: none;
  }
  .wl-metric {
    font-size: var(--enz-text-footnote);
    color: var(--enz-text-muted);
    white-space: nowrap;
  }
  .empty-inline {
    margin: 0;
    color: var(--enz-text-muted);
    font-size: var(--enz-text-body);
  }

  @media (max-width: 1120px) {
    .hw-grid,
    .work-grid {
      grid-template-columns: 1fr;
    }
  }
  @container (max-width: 780px) {
    .hw-grid,
    .work-grid {
      grid-template-columns: 1fr;
    }
  }
  @media (max-width: 720px) {
    .card {
      padding: var(--enz-space-6);
    }
    .kpi-strip,
    .kpi-strip.cols-3 {
      grid-template-columns: 1fr 1fr;
      gap: var(--enz-space-4);
    }
    .wl-row {
      flex-wrap: wrap;
    }
    .wl-right {
      margin-left: auto;
    }
  }
</style>
