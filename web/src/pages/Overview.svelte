<script lang="ts">
  import { onMount } from "svelte";
  import { api } from "../lib/api/client";
  import type { Disk } from "../lib/api/generated/Disk";
  import type { Notification } from "../lib/api/generated/Notification";
  import type { SystemStats } from "../lib/api/generated/SystemStats";
  import { binaryBytes, bytes, relativeTime } from "../lib/format";
  import { t } from "../lib/i18n";
  import { Badge, Button, Meter, PageHeader, Row, Section, Sparkline, Stat } from "../lib/ui";

  let { stats, cpuHistory, networkHistory, notifications, onread, loadDisks = api.disks }: {
    stats: SystemStats | null;
    cpuHistory: number[];
    /** Received bytes per second, newest last. */
    networkHistory: number[];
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
  function uptime(seconds: number): string {
    const days = Math.floor(seconds / 86400);
    const hours = Math.floor((seconds % 86400) / 3600);
    const minutes = Math.floor((seconds % 3600) / 60);
    if (days > 0) return t("uptime-days", { days, hours });
    if (hours > 0) return t("uptime-hours", { hours, minutes });
    return t("uptime-minutes", { minutes });
  }
  const unread = $derived(notifications.filter((n) => !n.read).length);
  const TRANSPORTS: Record<string, string> = { nvme: "NVMe", sata: "SATA", sas: "SAS", usb: "USB", virtio: "VirtIO", ata: "ATA" };
  const transportName = (t: string) => TRANSPORTS[t] ?? t.toUpperCase();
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
            device: disk.name,
            size: bytes(disk.sizeBytes),
            transport: transportName(disk.transport),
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

<style>
  .stats { display: grid; grid-template-columns: repeat(auto-fit, minmax(200px, 1fr)); gap: var(--enz-space-6); }
  @media (max-width: 720px) {
    .stats { grid-template-columns: 1fr 1fr; gap: var(--enz-space-4); }
    .stats > :global(:last-child) { grid-column: 1 / -1; }
  }
  .when { font-size: var(--enz-text-label); white-space: nowrap; }
  .unread :global(.title) { font-weight: var(--enz-weight-semibold); }
  .warning :global(.leading) { color: var(--enz-tone-warning-fg); }
  .error :global(.leading) { color: var(--enz-tone-error-fg); }
  .success :global(.leading) { color: var(--enz-tone-success-fg); }
  .visually-hidden { position: absolute; width: 1px; height: 1px; overflow: hidden; clip-path: inset(50%); white-space: nowrap; }
  .dot { width: 8px; height: 8px; border-radius: 50%; background: var(--enz-accent); }
  .more { display: flex; justify-content: flex-end; padding: var(--enz-space-2) var(--enz-space-3); }
</style>
