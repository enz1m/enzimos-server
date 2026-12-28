<script lang="ts" module>
  import { t } from "../i18n";

  export type Home = { name: string; label: string; active: boolean; available: boolean; pool: string; area: string; withdrawal?: {reason:string} };
  export const deletedPool = (name?: string | null) => (name ? t("apps-data-deleted", { pool: name }) : t("apps-data-deleted-unnamed"));
  export function homeLabel(homes: Home[], value: string) {
    const name = value.split("/")[0];
    const home = homes.find(h => h.name === name);
    return home ? home.label + value.slice(name.length) : value;
  }
</script>
<script lang="ts">
  import { onMount } from "svelte";
  import { api } from "../api/client";
  import { describe } from "../errors";
  import { Badge, Button, Row, Section, showToast } from "../ui";
  import { pollVisible } from "../poll";

  let { onchange, pausedPool }: { pausedPool?: string; onchange: (homes: Home[]) => void } = $props();
  let homes = $state<Home[]>([]);
  const shown = $derived(pausedPool == null ? homes : homes.filter(h => h.name === pausedPool && !h.active));
  let pending = $state("");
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
  async function enable(home: Home) {
    if (home.active && !window.confirm(t("workload-stop-confirm"))) return;
    pending = home.name;
    error = "";
    try {
      await api.appBackup(home.active ? "smart-pause" : "smart-admit", { pool: home.name, confirm: true });
      await refresh();
      if (!home.active && homes.some(h => h.name === home.name && h.active)) {
        showToast("success", t("workload-verified", { name: home.label }));
      }
    } catch (e) { error = describe(e); }
    finally { pending = ""; }
  }
  onMount(() => {
    refresh();
    const stop = pollVisible(() => { if (!pending) refresh(); }, 15000);
    return () => { ++generation; stop(); };
  });
</script>
{#if shown.length || error || refreshError}
  <Section title={t("workload-homes")} description={t("workload-hint")}>
    {#each shown as home (home.name)}
      <Row icon="database" title={home.label} subtitle={home.withdrawal ? t("workload-drain-" + home.withdrawal.reason) : home.active ? t("workload-active-subtitle") : t(home.available ? "workload-paused" : "workload-unavailable")}>
        {#snippet trailing()}
          {#if home.withdrawal}<Badge>{t("workload-withdrawing")}</Badge>
          {:else if home.active}<Badge tone="success">{t("workload-ready")}</Badge><Button disabled={!!pending} onclick={() => enable(home)}>{t("workload-stop")}</Button>
          {:else if home.available}<Button disabled={!!pending} onclick={() => enable(home)}>{pending === home.name ? t("loading") : t("workload-resume")}</Button>{/if}
        {/snippet}
      </Row>
    {/each}
    {#if error || refreshError}<Row icon="triangle-alert" title={error || refreshError} />{/if}
  </Section>
{/if}
