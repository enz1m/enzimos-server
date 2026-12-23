<script lang="ts">
  // Processor, memory and pools at a glance. Everything comes from the event
  // stream that is open anyway, so this asks the server for nothing.
  import { untrack } from "svelte";
  import type { PoolGlance } from "./api/generated/PoolGlance";
  import type { SystemStats } from "./api/generated/SystemStats";
  import { t } from "./i18n";
  import { Indicator } from "./ui";

  let { stats, pools, onnavigate }: { stats: SystemStats | null; pools: PoolGlance[]; onnavigate: (page: string) => void } = $props();

  const HIGH = 90;
  const SHOWN = 4;
  let cpu = $state<number | null>(null);
  let memory = $state<number | null>(null);
  $effect.pre(() => {
    if (!stats || (document.hidden && untrack(() => cpu) !== null)) return;
    // Whole percents, so that most updates change nothing on the page.
    cpu = Math.round(stats.cpuPercent);
    memory = stats.memoryTotalBytes ? Math.round(100 * (1 - stats.memoryAvailableBytes / stats.memoryTotalBytes)) : null;
  });
  const troubled = (pool: PoolGlance) => pool.state === "problem" || pool.state === "attention";
  const urgency = (pool: PoolGlance) => (troubled(pool) ? 2 : pool.state === "locked" ? 1 : 0);
  // With many pools: the troubled ones, the locked ones, then the fullest. They keep their places.
  const ranked = $derived([...pools].sort((a, b) => urgency(b) - urgency(a) || (b.usedPercent ?? 0) - (a.usedPercent ?? 0)));
  const shown = $derived(pools.map((pool) => ({ pool, rank: ranked.indexOf(pool) })).filter((x) => x.rank < SHOWN));

  function describe(pool: PoolGlance) {
    const name = pool.usedPercent == null ? pool.name : t("bar-pool", { name: pool.name, percent: pool.usedPercent });
    if (pool.state === "locked") return `${name} · ${t("health-pool-locked")}`;
    return troubled(pool) ? `${name} · ${t("health-attention")}` : name;
  }
</script>

<div class="status" role="group" aria-label={t("bar-status")}>
  <Indicator icon="cpu" percent={cpu} label={cpu === null ? t("stat-cpu") : t("bar-cpu", { percent: cpu })} onclick={() => onnavigate("overview")} />
  <Indicator icon="memory-stick" percent={memory} tone={(memory ?? 0) >= HIGH ? "warning" : "accent"} label={memory === null ? t("stat-memory") : t("bar-memory", { percent: memory })} onclick={() => onnavigate("overview")} />
  {#each shown as { pool, rank } (pool.name)}
    <span class="rank-{rank}">
      <Indicator
        icon={pool.state === "locked" ? "lock" : troubled(pool) ? "triangle-alert" : "database"}
        percent={pool.usedPercent ?? undefined}
        tone={pool.state === "problem" ? "error" : pool.state === "attention" || (pool.usedPercent ?? 0) >= HIGH ? "warning" : "accent"}
        label={describe(pool)}
        onclick={() => onnavigate("pools")}
      />
    </span>
  {/each}
</div>

<style>
  .status { display: flex; align-items: center; }
  .status > span { display: contents; }
  /* What a narrow window leaves out first, after the name in the logo. */
  @media (max-width: 480px) { .status > .rank-3 { display: none; } }
  @media (max-width: 350px) { .status > .rank-2 { display: none; } }
</style>
