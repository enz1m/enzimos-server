<script lang="ts">
  import { onMount } from "svelte";
  import { api, type Sensor, type UpsStatus } from "../api/client";
  import type { Disk } from "../api/generated/Disk";
  import { t } from "../i18n";
  import { Badge, Button, Row, Section } from "../ui";

  let { disks }: { disks: Disk[] | null } = $props();
  let readings = $state<Sensor[]>([]);
  let ups = $state<UpsStatus>();
  let expanded = $state(false);
  let unavailable = $state(false);
  const drives = $derived((disks ?? []).filter(d => d.temperatureCelsius != null));
  const groups = ["cpu","board","fan","power"] as const;
  const priority = { critical: 2, warning: 1, ok: 0 };
  const ordered = $derived(groups.flatMap(kind => readings.filter(r => r.kind === kind).sort((a,b) => priority[b.level] - priority[a.level] || b.value - a.value)));
  const summary = $derived(groups.flatMap(kind => ordered.filter(r => r.kind === kind).slice(0,1)));
  const more = $derived(ordered.length > summary.length || drives.length > 1);
  const hottest = $derived([...drives].sort((a,b) => b.temperatureCelsius! - a.temperatureCelsius!).slice(0,1));
  let loading = false;
  async function refresh() {
    if (loading) return;
    loading = true;
    try {
      readings = await api.sensors();
      unavailable = false;
    } catch { readings = []; unavailable = true; }
    ups = (await api.ups().catch(() => undefined))?.status;
    loading = false;
  }
  onMount(() => {
    void refresh();
    const timer = setInterval(refresh, 30000);
    return () => clearInterval(timer);
  });
</script>
<Section title={t("sensors-title")}>
  {#snippet actions()}
    {#if more}<Button variant="ghost" onclick={() => expanded = !expanded}>{t(expanded ? "sensors-less" : "sensors-more")}</Button>{/if}
  {/snippet}
  {#each expanded ? ordered : summary as r (r.id)}
    <Row icon={r.kind === "cpu" ? "cpu" : r.kind === "power" ? "zap" : "server"} title={t("sensors-"+r.kind)}
      subtitle={[r.chip,r.label].join(" · ")} detail={expanded && r.warning && r.critical ? t("sensors-limits", {warning:r.warning,critical:r.critical}) : undefined}>
      {#snippet trailing()}
        <Badge tone={r.level === "critical" ? "error" : r.level === "warning" ? "warning" : "neutral"}>{r.level === "ok" ? "" : t("sensors-" + r.level) + " · "}{Number(r.value.toFixed(1))} {r.unit}</Badge>
      {/snippet}
    </Row>
  {/each}
  {#each expanded ? drives : hottest as d (d.name)}
    <Row icon="hard-drive" title={t("sensors-disk")} subtitle={[d.model,d.name,d.asleep ? t("sensors-asleep") : ""].filter(Boolean).join(" · ")}>
      {#snippet trailing()}<Badge tone="neutral">{d.temperatureCelsius} °C</Badge>{/snippet}
    </Row>
  {/each}
  {#if ups}
    {@const battery = ups}
    <Row icon="zap" title={battery.model || "UPS"} subtitle={t("power-ups-badge-"+battery.state)}>
      {#snippet trailing()}<Badge tone={battery.state === "mains" ? "success" : "warning"}>{battery.charge != null ? battery.charge+"%" : "UPS"}</Badge>{/snippet}
    </Row>
  {/if}
  {#if unavailable || (!readings.length && !drives.length && !ups)}
    <Row icon="server" title={t(unavailable ? "sensors-failed" : "sensors-empty")} />
  {/if}
</Section>
