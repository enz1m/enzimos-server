<script lang="ts">
  // Live and historical figures of a running VM. Live mode polls every two
  // seconds while visible; 1h/24h/7d query stored history from /vms/{name}/stats.
  import { untrack } from "svelte";
  import type { VmStatsRange } from "../api/client";
  import type { VmSample } from "../api/generated/VmSample";
  import type { VmStats } from "../api/generated/VmStats";
  import { binaryBytes } from "../format";
  import { t } from "../i18n";
  import { Icon, Meter, Sparkline } from "../ui";
  import { source } from "./source";

  let {
    name,
    running,
    vcpus,
    balloon = false,
    load = (n: string, r: VmStatsRange) => source.stats(n, r),
  }: {
    name: string;
    running: boolean;
    vcpus: number;
    balloon?: boolean;
    load?: (name: string, range: VmStatsRange) => Promise<VmStats>;
  } = $props();

  const RANGES: VmStatsRange[] = ["live", "1h", "24h", "7d"];
  let range = $state<VmStatsRange>("live");
  let samples = $state<VmSample[]>([]);

  $effect(() => {
    const currentName = name;
    const currentRange = range;
    let stopped = false;
    async function tick() {
      if (stopped) return;
      if (document.visibilityState === "visible") {
        try {
          const res = await untrack(() => load(currentName, currentRange));
          if (!stopped) samples = (res.samples ?? []).slice(-120);
        } catch {
          // Keep the last figures; the next tick tries again.
        }
      }
    }
    tick();
    const intervalMs = currentRange === "live" ? 2000 : 30000;
    const timer = setInterval(tick, intervalMs);
    return () => {
      stopped = true;
      clearInterval(timer);
    };
  });

  const last = $derived(samples.at(-1));
  const cpuValues = $derived(samples.map((s) => s.cpuPercent));
  const cpuPeak = $derived(cpuValues.length ? Math.round(Math.max(...cpuValues)) : null);
  const disk = $derived(samples.map((s) => s.diskReadBytesPerSecond + s.diskWriteBytesPerSecond));
  const net = $derived(samples.map((s) => s.netReceiveBytesPerSecond + s.netTransmitBytesPerSecond));
  const memory = $derived(samples.map((s) => s.memoryUsedBytes));
  const peak = (values: number[]) => Math.max(1, ...values);
</script>

<div class="graphs-wrap">
  <div class="graphs-bar">
    <h3 class="kicker">{t("vm-live-usage")}</h3>
    <div class="range-pills" role="tablist" aria-label={t("vm-stats-range")}>
      {#each RANGES as r (r)}
        <button
          type="button"
          role="tab"
          aria-selected={range === r}
          class="rpill"
          class:active={range === r}
          onclick={() => (range = r)}
        >{r === "live" ? t("vm-stats-live") : r}</button>
      {/each}
    </div>
  </div>

  <div class="graphs" aria-live="off">
    <div class="metric-card">
      <div class="metric-head">
        <span class="metric-label"><Icon name="cpu" size={14} />{t("vm-stat-cpu")}</span>
        <span class="metric-val">{(running || range !== "live") && last ? `${last.cpuPercent.toFixed(1)}%` : "–"}</span>
      </div>
      <div class="metric-chart">
        <Sparkline values={cpuValues} label={t("vm-stat-cpu")} />
      </div>
      <div class="metric-foot">
        <span>{vcpus} vCPU</span>
        {#if cpuPeak !== null}<span>{t("vm-stat-peak", { value: `${cpuPeak}%` })}</span>{/if}
      </div>
    </div>

    <div class="metric-card">
      <div class="metric-head">
        <span class="metric-label"><Icon name="memory-stick" size={14} />{t("vm-stat-memory")}</span>
        <span class="metric-val">{(running || range !== "live") && last ? binaryBytes(last.memoryUsedBytes) : "–"}</span>
      </div>
      <div class="metric-chart">
        {#if samples.length > 1}
          <Sparkline values={memory} max={peak(samples.map((s) => s.memoryBytes))} label={t("vm-stat-memory")} />
        {:else}
          <Meter label={t("vm-stat-memory")} value={last?.memoryUsedBytes ?? 0} max={last?.memoryBytes ?? 1} />
        {/if}
      </div>
      <div class="metric-foot">
        <span>{last ? t("vm-stat-memory-detail", { total: binaryBytes(last.memoryBytes) }) : ""}</span>
        <span>{balloon ? t("vm-stat-balloon-on") : t("vm-stat-balloon-fixed")}</span>
      </div>
    </div>

    <div class="metric-card">
      <div class="metric-head">
        <span class="metric-label"><Icon name="hard-drive" size={14} />{t("vm-stat-disk")}</span>
        <span class="metric-val">{(running || range !== "live") && last ? t("vm-rate", { rate: binaryBytes(last.diskReadBytesPerSecond + last.diskWriteBytesPerSecond) }) : "–"}</span>
      </div>
      <div class="metric-chart">
        <Sparkline values={disk} max={peak(disk)} label={t("vm-stat-disk")} />
      </div>
      <div class="metric-foot">
        <span>{last ? t("vm-stat-disk-detail", { read: binaryBytes(last.diskReadBytesPerSecond), write: binaryBytes(last.diskWriteBytesPerSecond) }) : ""}</span>
      </div>
    </div>

    <div class="metric-card">
      <div class="metric-head">
        <span class="metric-label"><Icon name="network" size={14} />{t("vm-stat-network")}</span>
        <span class="metric-val">{(running || range !== "live") && last ? t("vm-rate", { rate: binaryBytes(last.netReceiveBytesPerSecond + last.netTransmitBytesPerSecond) }) : "–"}</span>
      </div>
      <div class="metric-chart">
        <Sparkline values={net} max={peak(net)} label={t("vm-stat-network")} />
      </div>
      <div class="metric-foot">
        <span>{last ? t("vm-stat-network-detail", { down: binaryBytes(last.netReceiveBytesPerSecond), up: binaryBytes(last.netTransmitBytesPerSecond) }) : ""}</span>
      </div>
    </div>
  </div>
</div>

<style>
  .graphs-wrap {
    container-type: inline-size;
    display: flex;
    flex-direction: column;
    gap: var(--enz-space-4);
  }
  .graphs-bar {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--enz-space-4);
    flex-wrap: wrap;
  }
  .kicker {
    margin: 0;
    font-size: var(--enz-text-label);
    font-weight: var(--enz-weight-bold);
    text-transform: uppercase;
    letter-spacing: 0.04em;
    color: var(--enz-text-muted);
  }
  .range-pills {
    display: inline-flex;
    align-items: center;
    gap: 2px;
    padding: 2px;
    border-radius: var(--enz-radius-full);
    background: var(--enz-surface);
    border: 1px solid var(--enz-border);
  }
  .rpill {
    padding: 3px 10px;
    border: 0;
    border-radius: var(--enz-radius-full);
    background: transparent;
    color: var(--enz-text-muted);
    font: inherit;
    font-size: var(--enz-text-label);
    font-weight: var(--enz-weight-medium);
    cursor: pointer;
    transition:
      background var(--enz-motion-fast) ease,
      color var(--enz-motion-fast) ease;
  }
  .rpill:hover {
    color: var(--enz-text);
  }
  .rpill.active {
    background: var(--enz-accent-soft);
    color: var(--enz-accent-ink-on-soft);
    font-weight: var(--enz-weight-semibold);
  }

  .graphs {
    display: grid;
    grid-template-columns: repeat(4, minmax(0, 1fr));
    gap: var(--enz-space-5);
  }
  .metric-card {
    background: var(--enz-surface);
    border: 1px solid var(--enz-border);
    border-radius: 12px;
    padding: var(--enz-space-6) var(--enz-space-7);
    display: flex;
    flex-direction: column;
    gap: var(--enz-space-4);
    min-width: 0;
  }
  .metric-head {
    display: flex;
    align-items: baseline;
    justify-content: space-between;
    gap: var(--enz-space-3);
  }
  .metric-label {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    font-size: var(--enz-text-footnote);
    font-weight: var(--enz-weight-medium);
    color: var(--enz-text-muted);
    white-space: nowrap;
  }
  .metric-val {
    font-size: var(--enz-text-title3);
    font-weight: var(--enz-weight-bold);
    color: var(--enz-text);
    font-variant-numeric: tabular-nums;
    white-space: nowrap;
  }
  .metric-chart {
    min-height: 28px;
    display: flex;
    align-items: center;
  }
  .metric-chart :global(svg) {
    width: 100%;
  }
  .metric-foot {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--enz-space-2);
    font-size: var(--enz-text-label);
    color: var(--enz-text-muted);
    font-variant-numeric: tabular-nums;
  }
  .metric-foot span {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  @container (max-width: 760px) {
    .graphs {
      grid-template-columns: repeat(2, minmax(0, 1fr));
    }
  }
  @container (max-width: 420px) {
    .graphs {
      grid-template-columns: 1fr;
    }
  }
</style>
