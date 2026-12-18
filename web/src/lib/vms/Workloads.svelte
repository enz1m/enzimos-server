<script lang="ts">
  // Apps and VMs from `GET /workloads`; `vmsOnly` where apps are shown elsewhere.
  import { onMount } from "svelte";
  import type { Workloads } from "../api/generated/Workloads";
  import { t } from "../i18n";
  import { Badge, Row, Section } from "../ui";
  import { source } from "./source";
  import { stateLabel, stateTone } from "./labels";

  let {
    load = () => source.workloads(),
    onnavigate,
    vmsOnly = false,
  }: { load?: () => Promise<Workloads>; onnavigate?: (page: string) => void; vmsOnly?: boolean } = $props();
  let workloads = $state<Workloads | null>(null);
  onMount(() => {
    load().then((w) => (workloads = w)).catch(() => {});
  });
  const items = $derived((workloads?.items ?? []).filter((i) => !vmsOnly || i.kind === "vm"));
  const appTone = { running: "success", starting: "accent", unhealthy: "error", stopped: "neutral" } as const;
</script>

{#if workloads && items.length}
  <Section
    title={vmsOnly ? t("overview-vms") : t("workloads-title")}
    description={vmsOnly
      ? t("overview-vms-summary", { vms: workloads.vmsRunning, vmsTotal: workloads.vmsTotal })
      : t("workloads-summary", { apps: workloads.appsRunning, appsTotal: workloads.appsTotal, vms: workloads.vmsRunning, vmsTotal: workloads.vmsTotal })}
  >
    {#each items as item (item.kind + item.id)}
      <Row
        icon={item.kind === "vm" ? "monitor" : "package"}
        title={item.name}
        subtitle={item.detail}
        onclick={onnavigate ? () => onnavigate(item.kind === "vm" ? `vm:${item.id}` : item.page) : undefined}
      >
        {#snippet trailing()}
          {#if item.kind === "vm"}
            <Badge tone={stateTone[item.status as keyof typeof stateTone] ?? "neutral"}>{stateLabel(item.status)}</Badge>
          {:else}
            <Badge tone={appTone[item.status as keyof typeof appTone] ?? "neutral"}>{t(`apps-status-${item.status}`)}</Badge>
          {/if}
        {/snippet}
      </Row>
    {/each}
  </Section>
{/if}
