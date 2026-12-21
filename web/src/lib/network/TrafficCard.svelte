<script lang="ts">
  import { t } from "../i18n";
  // Live network throughput (SSE) + 24-hour RX/TX history from /api/v1/history.
  import { onMount } from "svelte";
  import { request } from "../api/client";
  import type { SystemStats } from "../api/generated/SystemStats";
  import { bytes } from "../format";
  import { Icon } from "../ui";
  import { buildTrafficPath, trafficSeries, type TrafficSample } from "./network";

  let {
    stats = null,
    load,
  }: {
    stats?: SystemStats | null;
    load?: () => Promise<TrafficSample[]>;
  } = $props();

  let samples = $state<TrafficSample[]>([]);
  let loading = $state(true);

  async function refresh() {
    try {
      if (load) {
        samples = await load();
      } else {
        const reply = await request<{ samples: TrafficSample[] }>("GET", "/history?window=24h");
        samples = reply.samples ?? [];
      }
    } catch {
      // History is optional; keep live stats visible if history is unavailable.
    } finally {
      loading = false;
    }
  }

  onMount(() => {
    void refresh();
    const timer = setInterval(() => void refresh(), 60_000);
    return () => clearInterval(timer);
  });

  const series = $derived(trafficSeries(samples, stats));
  const rxPath = $derived(buildTrafficPath(series.rx, series.maxBytes, 300, 80));
  const txPath = $derived(buildTrafficPath(series.tx, series.maxBytes, 300, 80));
</script>

<section class="rail-card" aria-label="Live Traffic">
  <div class="card-head">
    <h3 class="card-title"><Icon name="arrow-right-left" size={15} /> {t("net-card-live-traffic")}</h3>
    <span class="period">24h</span>
  </div>
  <div class="rates">
    <span class="rx">↓ {bytes(series.currentRx)}/s</span>
    <span class="tx">↑ {bytes(series.currentTx)}/s</span>
  </div>
  {#if series.hasHistory}
    <svg class="chart" viewBox="0 0 300 80" preserveAspectRatio="none" role="img" aria-label="24-hour network traffic">
      <defs>
        <linearGradient id="net-rx-fill" x1="0" y1="0" x2="0" y2="1">
          <stop offset="0%" stop-color="var(--enz-accent)" stop-opacity="0.22" />
          <stop offset="100%" stop-color="var(--enz-accent)" stop-opacity="0.02" />
        </linearGradient>
        <linearGradient id="net-tx-fill" x1="0" y1="0" x2="0" y2="1">
          <stop offset="0%" stop-color="var(--enz-success, #22c55e)" stop-opacity="0.18" />
          <stop offset="100%" stop-color="var(--enz-success, #22c55e)" stop-opacity="0.02" />
        </linearGradient>
      </defs>
      <line x1="0" y1="20" x2="300" y2="20" class="grid" />
      <line x1="0" y1="50" x2="300" y2="50" class="grid" />
      <line x1="0" y1="79" x2="300" y2="79" class="grid" />
      <path d={rxPath.area} fill="url(#net-rx-fill)" />
      <path d={txPath.area} fill="url(#net-tx-fill)" />
      <path d={rxPath.line} fill="none" stroke="var(--enz-accent)" stroke-width="1.8" stroke-linejoin="round" stroke-linecap="round" />
      <path d={txPath.line} fill="none" stroke="var(--enz-success, #22c55e)" stroke-width="1.6" stroke-linejoin="round" stroke-linecap="round" />
    </svg>
  {:else}
    <div class="empty">{loading ? "Loading traffic history…" : "Collecting 24h traffic samples…"}</div>
  {/if}
</section>

<style>
  .rail-card {
    background: var(--enz-surface);
    border: 1px solid var(--enz-border);
    border-radius: var(--enz-shape-card);
    padding: var(--enz-space-7) var(--enz-space-8);
    display: flex;
    flex-direction: column;
    gap: var(--enz-space-4);
  }
  .card-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--enz-space-4);
  }
  .card-title {
    margin: 0;
    font-size: var(--enz-text-body);
    font-weight: var(--enz-weight-semibold);
    color: var(--enz-text);
    display: inline-flex;
    align-items: center;
    gap: var(--enz-space-3);
  }
  .period {
    font-family: var(--enz-font-mono);
    font-size: var(--enz-text-label);
    color: var(--enz-text-muted);
  }
  .rates {
    display: flex;
    align-items: center;
    justify-content: space-between;
    font-size: var(--enz-text-footnote);
    font-weight: var(--enz-weight-semibold);
    font-variant-numeric: tabular-nums;
  }
  .rx { color: var(--enz-accent); }
  .tx { color: var(--enz-tone-success-fg, #1e7e34); }
  .chart {
    width: 100%;
    height: 76px;
    display: block;
    overflow: visible;
  }
  .grid {
    stroke: var(--enz-border);
    stroke-width: 1;
    stroke-dasharray: 2 3;
    opacity: 0.7;
  }
  .empty {
    height: 60px;
    display: grid;
    place-items: center;
    border-radius: var(--enz-radius-md);
    background: var(--enz-surface-elevated);
    border: 1px dashed var(--enz-border);
    color: var(--enz-text-muted);
    font-size: var(--enz-text-footnote);
  }
</style>
