<script lang="ts">
  import { onMount } from "svelte";
  import { api } from "../lib/api/client";
  import type { Disk } from "../lib/api/generated/Disk";
  import type { Notification } from "../lib/api/generated/Notification";
  import type { RunningApp } from "../lib/api/generated/RunningApp";
  import type { StorageOverview } from "../lib/api/generated/StorageOverview";
  import type { SystemStats } from "../lib/api/generated/SystemStats";
  import AppTile from "../lib/apps/AppTile.svelte";
  import { binaryBytes, bytes, relativeTime, uptime } from "../lib/format";
  import { t } from "../lib/i18n";
  import ChangeDialog from "../lib/storage/ChangeDialog.svelte";
  import { Badge, Button, IconButton, Meter, PageHeader, Row, Section, Sparkline, Stat } from "../lib/ui";
  import Workloads from "../lib/vms/Workloads.svelte";
  import History from "../lib/settings/History.svelte";
  import Sensors from "../lib/settings/Sensors.svelte";

  let {
    stats,
    cpuHistory,
    networkHistory,
    notifications,
    onread,
    admin = false,
    loadDisks = api.disks,
    loadApps = api.runningApps,
    loadStorage = api.storage,
    onnavigate,
  }: {
    stats: SystemStats | null;
    cpuHistory: number[];
    /** Received bytes per second, newest last. */
    networkHistory: number[];
    notifications: Notification[];
    onread: () => void;
    /** Administrators also see pools and disks and can start and stop apps. */
    admin?: boolean;
    loadDisks?: () => Promise<Disk[]>;
    loadApps?: () => Promise<RunningApp[]>;
    loadStorage?: () => Promise<StorageOverview>;
    /** Goes to another page: `apps`, `pools` or `disks`. */
    onnavigate?: (page: string) => void;
  } = $props();

  let disks = $state<Disk[] | null>(null);
  let disksFailed = $state(false);
  let apps = $state<RunningApp[] | null>(null);
  let storage = $state<StorageOverview | null>(null);

  function loadAll() {
    loadApps().then((a) => (apps = a)).catch(() => (apps = []));
    if (admin) {
      loadDisks().then((d) => (disks = d)).catch(() => (disksFailed = true));
      loadStorage().then((s) => (storage = s)).catch(() => {});
    }
  }
  onMount(() => {
    loadAll();
    if (!admin) return;
    const timer = setInterval(() => {
      loadDisks().then(rows => { disks = rows; disksFailed = false; }).catch(() => { disks = null; disksFailed = true; });
    }, 15 * 60 * 1000);
    return () => clearInterval(timer);
  });

  const memoryUsed = $derived(stats ? stats.memoryTotalBytes - stats.memoryAvailableBytes : 0);
  const network = $derived(
    (stats?.network ?? []).reduce(
      (sum, i) => ({ down: sum.down + i.receiveBytesPerSecond, up: sum.up + i.transmitBytesPerSecond }),
      { down: 0, up: 0 },
    ),
  );
  // Pools that report their size: locked ones do not.
  const pools = $derived((storage?.pools ?? []).filter((p) => p.health !== "locked"));
  const storageUsed = $derived(pools.reduce((sum, p) => sum + p.usedBytes, 0));
  const storageSize = $derived(pools.reduce((sum, p) => sum + p.sizeBytes, 0));
  const poolTone = (health: string) => (health === "online" ? "success" : health === "degraded" ? "warning" : health === "locked" ? "neutral" : "error");
  const statusTone = { running: "success", starting: "accent", unhealthy: "error", stopped: "neutral" } as const;
  const healthTone = { good: "success", attention: "warning", failing: "error", unknown: "neutral" } as const;
  const levelIcon = { info: "info", success: "circle-check", warning: "triangle-alert", error: "triangle-alert" } as const;
  const unread = $derived(notifications.filter((n) => !n.read).length);
  const troubled = $derived((disks ?? []).filter((d) => d.health === "attention" || d.health === "failing"));
  const healthy = $derived((disks ?? []).filter((d) => d.health === "good").length);

  // Starting and stopping an app, reviewed like every change.
  let controlled = $state<RunningApp | null>(null);
  let action = $state("start");
  let controlOpen = $state(false);
  function control(app: RunningApp, next: string) {
    controlled = app;
    action = next;
    controlOpen = true;
  }
  const open = (url: string) => window.open(url, "_blank", "noopener,noreferrer");
</script>

<PageHeader
  title={t("overview-title")}
  description={stats ? t("overview-subtitle", { server: stats.hostname, uptime: uptime(stats.uptimeSeconds) }) : ""}
/>

<div class="stats">
  <Stat
    label={t("stat-cpu")}
    value={stats ? `${Math.round(stats.cpuPercent)}%` : "–"}
    detail={stats ? t("stat-cpu-detail", { count: stats.cpuCount, load: stats.load[0].toFixed(2) }) : ""}
  >
    <Sparkline values={cpuHistory} label={t("stat-cpu")} />
  </Stat>
  <Stat
    label={t("stat-memory")}
    value={stats ? `${Math.round((memoryUsed / stats.memoryTotalBytes) * 100)}%` : "–"}
    detail={stats ? t("stat-memory-detail", { used: binaryBytes(memoryUsed), total: binaryBytes(stats.memoryTotalBytes) }) : ""}
  >
    <Meter label={t("stat-memory")} value={memoryUsed} max={stats?.memoryTotalBytes ?? 1} />
  </Stat>
  <Stat
    label={t("stat-network")}
    value={stats ? t("stat-network-value", { down: bytes(network.down) }) : "–"}
    detail={stats ? t("stat-network-detail", { up: bytes(network.up) }) : ""}
  >
    <Sparkline values={networkHistory} max={Math.max(1, ...networkHistory)} label={t("stat-network")} />
  </Stat>
  {#if admin}
    <Stat
      label={t("stat-storage")}
      value={storageSize ? `${Math.round((storageUsed / storageSize) * 100)}%` : "–"}
      detail={storageSize ? t("stat-storage-detail", { used: bytes(storageUsed), size: bytes(storageSize), count: pools.length }) : t("stat-storage-none")}
    >
      <Meter label={t("stat-storage")} value={storageUsed} max={Math.max(storageSize, 1)} />
    </Stat>
  {/if}
</div>

{#if admin}<History /><Sensors {disks} />{/if}

{#if apps && apps.length}
  <Section title={t("overview-apps")}>
    {#snippet actions()}
      {#if admin}<Button variant="ghost" onclick={() => onnavigate?.("apps")}>{t("overview-apps-all")}</Button>{/if}
    {/snippet}
    <div class="apps">
      {#each apps as app (app.id)}
        <div class="app">
          <AppTile id={app.id} name={app.name} hasIcon={app.hasIcon} size={40} />
          <div class="app-text">
            <span class="app-name">{app.name}</span>
            <Badge tone={statusTone[app.status as keyof typeof statusTone] ?? "neutral"}>{t(`apps-status-${app.status}`)}</Badge>
          </div>
          <div class="app-actions">
            {#if admin}
              {#if app.status === "stopped"}
                <IconButton icon="play" label={t("overview-app-start", { name: app.name })} onclick={() => control(app, "start")} />
              {:else}
                <IconButton icon="circle-stop" label={t("overview-app-stop", { name: app.name })} onclick={() => control(app, "stop")} />
              {/if}
            {/if}
            {#if app.webUrl && app.status === "running"}
              {@const url = app.webUrl}
              <IconButton icon="external-link" label={t("overview-app-open", { name: app.name })} onclick={() => open(url)} />
            {:else}
              <span class="slot" aria-hidden="true"></span>
            {/if}
          </div>
        </div>
      {/each}
    </div>
  </Section>
{/if}

{#if admin}
  <Workloads vmsOnly {onnavigate} />
{/if}

{#if admin && storage}
  <Section title={t("overview-pools")}>
    {#snippet actions()}<Button variant="ghost" onclick={() => onnavigate?.("pools")}>{t("overview-pools-all")}</Button>{/snippet}
    {#if storage.pools.length === 0}
      <Row icon="database" title={t("pools-none")} />
    {/if}
    {#each storage.pools as pool (pool.name)}
      <div class="pool">
        <Row icon="database" title={pool.name} subtitle={pool.health === "locked" ? t("pool-size-locked") : t("overview-pool-free", { free: bytes(Math.max(pool.sizeBytes - pool.usedBytes, 0)), size: bytes(pool.sizeBytes) })}>
          {#snippet trailing()}<Badge tone={poolTone(pool.health)}>{t(`health-pool-${pool.health}`)}</Badge>{/snippet}
        </Row>
        {#if pool.health !== "locked"}<div class="meter"><Meter label={pool.name} value={pool.usedBytes} max={Math.max(pool.sizeBytes, 1)} /></div>{/if}
      </div>
    {/each}
  </Section>
{/if}

{#if admin}
  <Section title={t("disks-title")}>
    {#snippet actions()}<Button variant="ghost" onclick={() => onnavigate?.("disks")}>{t("overview-disks-all")}</Button>{/snippet}
    {#if disksFailed}
      <Row icon="triangle-alert" title={t("disks-unavailable")} />
    {:else if disks && disks.length === 0}
      <Row icon="hard-drive" title={t("disks-empty")} />
    {:else if disks}
      <Row icon="hard-drive" title={t("overview-disks-summary", { count: disks.length, healthy })} subtitle={troubled.length ? undefined : t("overview-disks-fine")} />
      {#each troubled as disk (disk.id)}
        <Row icon="triangle-alert" title={disk.model || disk.name} subtitle={[disk.name, ...disk.healthNotes].join(" · ")}>
          {#snippet trailing()}<Badge tone={healthTone[disk.health]}>{t(`health-${disk.health}`)}</Badge>{/snippet}
        </Row>
      {/each}
    {/if}
  </Section>
{/if}

<Section title={t("notifications-title")}>
  {#if notifications.length === 0}
    <Row icon="bell" title={t("notifications-empty")} />
  {:else}
    {#each notifications.slice(0, 8) as n (n.id)}
      <div class="notification {n.level}" class:unread={!n.read}>
        <Row icon={levelIcon[n.level]} title={n.title} subtitle={n.body || undefined}>
          {#snippet trailing()}
            <span class="when">{relativeTime(n.at)}</span>
            {#if !n.read}<span class="dot"></span><span class="visually-hidden">{t("notification-unread")}</span>{/if}
          {/snippet}
        </Row>
      </div>
    {/each}
    {#if unread > 0}
      <div class="more"><Button variant="ghost" icon="check-check" onclick={onread}>{t("notifications-mark-read")}</Button></div>
    {/if}
  {/if}
</Section>

<ChangeDialog
  bind:open={controlOpen}
  title={t(`apps-${action}-title`, { name: controlled?.name ?? "" })}
  confirm={t(`apps-${action}`)}
  done={t(`apps-${action}-done`, { name: controlled?.name ?? "" })}
  request={() => (controlled ? { operation: "app-control", params: { id: controlled.id, action } } : null)}
  ondone={loadAll}
/>

<style>
  .stats { display: grid; grid-template-columns: repeat(auto-fit, minmax(200px, 1fr)); gap: var(--enz-space-6); }
  @media (max-width: 720px) {
    .stats { grid-template-columns: 1fr 1fr; gap: var(--enz-space-4); }
  }
  .apps { display: grid; grid-template-columns: repeat(auto-fill, minmax(240px, 1fr)); gap: var(--enz-space-2); padding: var(--enz-space-3); }
  .app { display: flex; align-items: center; gap: var(--enz-space-5); min-width: 0; padding: var(--enz-space-4) var(--enz-space-5); border-radius: var(--enz-shape-row); }
  .app:hover { background: var(--enz-overlay-hover); }
  .app-text { display: flex; flex-direction: column; align-items: flex-start; gap: var(--enz-space-1); flex: 1; min-width: 0; }
  .app-name { font-weight: var(--enz-weight-semibold); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; max-width: 100%; }
  .app-actions { display: flex; gap: var(--enz-space-1); }
  .slot { width: 32px; }
  .meter { padding: 0 var(--enz-space-5) var(--enz-space-3) calc(var(--enz-space-5) * 2 + 24px); }
  .when { font-size: var(--enz-text-label); white-space: nowrap; }
  .unread :global(.title) { font-weight: var(--enz-weight-semibold); }
  .warning :global(.leading) { color: var(--enz-tone-warning-fg); }
  .error :global(.leading) { color: var(--enz-tone-error-fg); }
  .success :global(.leading) { color: var(--enz-tone-success-fg); }
  .visually-hidden { position: absolute; width: 1px; height: 1px; overflow: hidden; clip-path: inset(50%); white-space: nowrap; }
  .dot { width: 8px; height: 8px; border-radius: 50%; background: var(--enz-accent); }
  .more { display: flex; justify-content: flex-end; padding: var(--enz-space-2) var(--enz-space-3); }
</style>
