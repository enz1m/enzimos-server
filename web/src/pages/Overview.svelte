<script lang="ts">
  import { onMount } from "svelte";
  import { api } from "../lib/api/client";
  import type { Disk } from "../lib/api/generated/Disk";
  import type { Notification } from "../lib/api/generated/Notification";
  import type { SystemStats } from "../lib/api/generated/SystemStats";
  import { binaryBytes, bytes, duration, relativeTime } from "../lib/format";
  import { t } from "../lib/i18n";
  import { Badge, Button, Meter, PageHeader, Row, Section, Sparkline, Stat } from "../lib/ui";

  let { stats, cpuHistory, notifications, onread, loadDisks = api.disks }: {
    stats: SystemStats | null;
    cpuHistory: number[];
    notifications: Notification[];
    onread: () => void;
    loadDisks?: () => Promise<Disk[]>;
  } = $props();

  let disks = $state<Disk[] | null>(null);
  let disksFailed = $state(false);

  onMount(() => {
    loadDisks().then((d) => (disks = d)).catch(() => (disksFailed = true));
  });

  const memoryUsed = $derived(stats ? stats.memoryTotalBytes - stats.memoryAvailableBytes : 0);
  const network = $derived(
    (stats?.network ?? []).reduce(
      (sum, i) => ({ down: sum.down + i.receiveBytesPerSecond, up: sum.up + i.transmitBytesPerSecond }),
      { down: 0, up: 0 },
    ),
  );
  const healthTone = { good: "success", attention: "warning", failing: "error", unknown: "neutral" } as const;
  const levelIcon = { info: "info", success: "circle-check", warning: "triangle-alert", error: "triangle-alert" } as const;
  const unread = $derived(notifications.filter((n) => !n.read).length);
</script>

<PageHeader
  title={t("overview-title")}
  description={stats ? t("overview-subtitle", { server: stats.hostname, uptime: duration(stats.uptimeSeconds) }) : ""}
/>

<div class="stats">
  <Stat
    label={t("stat-cpu")}
    value={stats ? `${Math.round(stats.cpuPercent)} %` : "–"}
    detail={stats ? t("stat-cpu-detail", { count: stats.cpuCount, load: stats.load[0].toFixed(2) }) : ""}
  >
    <Sparkline values={cpuHistory} label={t("stat-cpu")} />
  </Stat>
  <Stat
    label={t("stat-memory")}
    value={stats ? `${Math.round((memoryUsed / stats.memoryTotalBytes) * 100)} %` : "–"}
    detail={stats ? t("stat-memory-detail", { used: binaryBytes(memoryUsed), total: binaryBytes(stats.memoryTotalBytes) }) : ""}
  >
    <Meter label={t("stat-memory")} value={memoryUsed} max={stats?.memoryTotalBytes ?? 1} />
  </Stat>
  <Stat
    label={t("stat-network")}
    value={stats ? `${bytes(network.down + network.up)}/s` : "–"}
    detail={stats ? t("stat-network-detail", { down: bytes(network.down), up: bytes(network.up) }) : ""}
  />
</div>

<Section title={t("disks-title")} description={t("disks-description")}>
  {#if disksFailed}
    <Row icon="triangle-alert" title={t("disks-unavailable")} />
  {:else if disks && disks.length === 0}
    <Row icon="hard-drive" title={t("disks-empty")} />
  {:else if disks}
    {#each disks as disk (disk.id)}
      <Row
        icon="hard-drive"
        title={disk.model || disk.name}
        subtitle={[
          t("disk-subtitle", {
            size: bytes(disk.sizeBytes),
            transport: disk.transport.toUpperCase(),
            kind: t(disk.rotational ? "disk-kind-hdd" : "disk-kind-ssd"),
            temperature: disk.temperatureCelsius ?? "none",
          }),
          ...disk.healthNotes.filter(() => disk.health !== "unknown"),
        ].join(" · ")}
      >
        {#snippet trailing()}<Badge tone={healthTone[disk.health]}>{t(`health-${disk.health}`)}</Badge>{/snippet}
      </Row>
    {/each}
  {/if}
</Section>

<Section title={t("notifications-title")}>
  {#if notifications.length === 0}
    <Row icon="bell" title={t("notifications-empty")} />
  {:else}
    {#each notifications.slice(0, 8) as n (n.id)}
      <Row icon={levelIcon[n.level]} title={n.title} subtitle={`${n.body}${n.body ? " · " : ""}${relativeTime(n.at)}`}>
        {#snippet trailing()}{#if !n.read}<span class="dot" aria-label="unread"></span>{/if}{/snippet}
      </Row>
    {/each}
    {#if unread > 0}
      <div class="more"><Button variant="ghost" onclick={onread}>{t("notifications-mark-read")}</Button></div>
    {/if}
  {/if}
</Section>

<style>
  .stats { display: grid; grid-template-columns: repeat(auto-fit, minmax(200px, 1fr)); gap: var(--enz-space-6); }
  .dot { width: 8px; height: 8px; border-radius: 50%; background: var(--enz-accent); }
  .more { display: flex; justify-content: flex-end; padding: var(--enz-space-2) var(--enz-space-3); }
</style>
