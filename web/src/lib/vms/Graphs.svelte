<script lang="ts">
  // Live figures of a running VM, polled every two seconds while the page
  // is visible. The server samples only while someone watches.
  import { onMount } from "svelte";
  import type { VmSample } from "../api/generated/VmSample";
  import type { VmStats } from "../api/generated/VmStats";
  import { binaryBytes } from "../format";
  import { t } from "../i18n";
  import { Meter, Sparkline, Stat } from "../ui";
  import { source } from "./source";

  let { name, running, vcpus, load = (n: string) => source.stats(n) }: { name: string; running: boolean; vcpus: number; load?: (name: string) => Promise<VmStats> } = $props();
  let samples = $state<VmSample[]>([]);

  onMount(() => {
    let stopped = false;
    async function tick() {
      if (stopped) return;
      if (document.visibilityState === "visible") {
        try {
          samples = (await load(name)).samples.slice(-60);
        } catch {
          // Keep the last figures; the next tick tries again.
        }
      }
    }
    tick();
    const timer = setInterval(tick, 2000);
    return () => {
      stopped = true;
      clearInterval(timer);
    };
  });

  const last = $derived(samples.at(-1));
  const disk = $derived(samples.map((s) => s.diskReadBytesPerSecond + s.diskWriteBytesPerSecond));
  const net = $derived(samples.map((s) => s.netReceiveBytesPerSecond + s.netTransmitBytesPerSecond));
  const memory = $derived(samples.map((s) => s.memoryUsedBytes));
  const peak = (values: number[]) => Math.max(1, ...values);
</script>

<div class="graphs" aria-live="off">
  <Stat label={t("vm-stat-cpu")} value={running && last ? `${Math.round(last.cpuPercent)}%` : "–"} detail={t("vm-stat-cpu-detail", { count: vcpus })}>
    <Sparkline values={samples.map((s) => s.cpuPercent)} label={t("vm-stat-cpu")} />
  </Stat>
  <Stat
    label={t("vm-stat-memory")}
    value={running && last ? binaryBytes(last.memoryUsedBytes) : "–"}
    detail={last ? t("vm-stat-memory-detail", { total: binaryBytes(last.memoryBytes) }) : ""}
  >
    {#if samples.length > 1}
      <Sparkline values={memory} max={peak(samples.map((s) => s.memoryBytes))} label={t("vm-stat-memory")} />
    {:else}
      <Meter label={t("vm-stat-memory")} value={last?.memoryUsedBytes ?? 0} max={last?.memoryBytes ?? 1} />
    {/if}
  </Stat>
  <Stat
    label={t("vm-stat-disk")}
    value={running && last ? t("vm-rate", { rate: binaryBytes(last.diskReadBytesPerSecond + last.diskWriteBytesPerSecond) }) : "–"}
    detail={last ? t("vm-stat-disk-detail", { read: binaryBytes(last.diskReadBytesPerSecond), write: binaryBytes(last.diskWriteBytesPerSecond) }) : ""}
  >
    <Sparkline values={disk} max={peak(disk)} label={t("vm-stat-disk")} />
  </Stat>
  <Stat
    label={t("vm-stat-network")}
    value={running && last ? t("vm-rate", { rate: binaryBytes(last.netReceiveBytesPerSecond + last.netTransmitBytesPerSecond) }) : "–"}
    detail={last ? t("vm-stat-network-detail", { down: binaryBytes(last.netReceiveBytesPerSecond), up: binaryBytes(last.netTransmitBytesPerSecond) }) : ""}
  >
    <Sparkline values={net} max={peak(net)} label={t("vm-stat-network")} />
  </Stat>
</div>

<style>
  .graphs { display: grid; grid-template-columns: repeat(auto-fit, minmax(200px, 1fr)); gap: var(--enz-space-6); }
  @media (max-width: 720px) { .graphs { grid-template-columns: 1fr 1fr; gap: var(--enz-space-4); } }
</style>
