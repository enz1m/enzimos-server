<script lang="ts" module>
  import { t } from "../i18n";
  import { poolName, type Home } from "./homes";
  export { homeLabel, homeOptions, type Home } from "./homes";
  export const deletedPool = (name?: string | null) => (name ? t("apps-data-deleted", { pool: name }) : t("apps-data-deleted-unnamed"));
</script>
<script lang="ts">
  import { onMount } from "svelte";
  import { api } from "../api/client";
  import { describe } from "../errors";
  import { Badge, Button, Icon, Question, Row, Section, showToast } from "../ui";
  import { pollVisible } from "../poll";

  let { onchange, pausedPool, compact = false }: { pausedPool?: string; compact?: boolean; onchange: (homes: Home[]) => void } = $props();
  let homes = $state<Home[]>([]);
  const candidates = $derived(pausedPool == null ? homes : homes.filter(h => h.name === pausedPool && !h.active));
  const group = (home: Home) => candidates.filter(h => h.pool === home.pool && h.active === home.active && h.available === home.available && h.withdrawal?.reason === home.withdrawal?.reason);
  const shown = $derived(candidates.filter(h => group(h)[0] === h));
  let pending = $state("");
  let pausing = $state<Home>();
  let error = $state("");
  let refreshError = $state("");
  let generation = 0;
  async function refresh() {
    const n = ++generation;
    try {
      const current = await api.appBackup<Home[]>("smart-homes");
      if (n !== generation || !Array.isArray(current)) return;
      refreshError = "";
      if (JSON.stringify(current) !== JSON.stringify(homes)) {
        homes = current;
        onchange(current);
      }
    } catch (e) {
      if (n === generation && homes.length) refreshError = describe(e);
    }
  }
  async function change(home: Home) {
    pending = home.name;
    error = "";
    const members = group(home);
    try {
      for (const member of members) {
        await api.appBackup(home.active ? "smart-pause" : "smart-admit", { pool: member.name, confirm: true });
      }
    } catch (e) { error = describe(e); }
    finally {
      await refresh();
      pending = "";
      if (!error && !home.active && members.every(m => homes.some(h => h.name === m.name && h.active))) {
        showToast("success", t("workload-verified", { name: poolName(home) }));
      }
    }
  }
  onMount(() => {
    refresh();
    const stop = pollVisible(() => { if (!pending) refresh(); }, 15000);
    return () => { ++generation; stop(); };
  });
</script>
{#snippet rows()}
  {#each shown as home (home.name)}
    <Row icon="database" title={poolName(home)} subtitle={home.withdrawal ? t("workload-drain-" + home.withdrawal.reason) : home.active ? t("workload-active-subtitle") : t(home.available ? "workload-paused" : "workload-unavailable")}>
      {#snippet trailing()}
        {#if home.withdrawal}<Badge>{t("workload-withdrawing")}</Badge>
        {:else if home.active}<Badge tone="success">{t("workload-ready")}</Badge><Button disabled={!!pending} onclick={() => (pausing = home)}>{pending === home.name ? t("loading") : t("workload-stop")}</Button>
        {:else if home.available}<Button disabled={!!pending} onclick={() => change(home)}>{pending === home.name ? t("loading") : t("workload-resume")}</Button>{/if}
      {/snippet}
    </Row>
  {/each}
  {#if error || refreshError}<Row icon="triangle-alert" title={error || refreshError} />{/if}
{/snippet}
<Question
  bind:open={() => !!pausing, (open) => { if (!open) pausing = undefined; }}
  icon="triangle-alert"
  title={pausing ? poolName(pausing) : ""}
  text={t("workload-stop-confirm")}
  confirm={t("workload-stop")}
  onconfirm={() => { const home = pausing!; pausing = undefined; void change(home); }}
/>
{#if shown.length || error || refreshError}
  {#if compact}
    <details>
      <summary><Icon name={error || refreshError || shown.some((h) => !h.active) ? "triangle-alert" : "database"} size={16} />{t("workload-homes")}</summary>
      {@render rows()}
    </details>
  {:else}
    <Section title={t("workload-homes")} description={t("workload-hint")}>{@render rows()}</Section>
  {/if}
{/if}

<style>
  summary { cursor: pointer; }
  summary :global(svg.icon) { display: inline-block; margin-inline: var(--enz-space-2); vertical-align: text-bottom; }
</style>
