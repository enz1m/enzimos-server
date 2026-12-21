<script lang="ts" module>
  export type Home = { name: string; label: string; active: boolean; available: boolean; pool: string; area: string; withdrawal?: {reason:string} };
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
  import { t } from "../i18n";
  import { Badge, Button, Row, Section } from "../ui";

  let { onchange }: { onchange: (homes: Home[]) => void } = $props();
  let homes = $state<Home[]>([]);
  let pending = $state("");
  let error = $state("");
  let generation = 0;
  async function refresh() {
    const n = ++generation;
    try {
      const current = await api.appBackup<Home[]>("smart-homes");
      if (n !== generation || !Array.isArray(current)) return;
      if (JSON.stringify(current) !== JSON.stringify(homes)) {
        homes = current;
        onchange(current);
      }
    } catch (e) {
      if (n === generation && homes.length) error = describe(e);
    }
  }
  async function enable(home: Home) {
    if (home.active && !window.confirm(t("workload-stop-confirm"))) return;
    pending = home.name;
    error = "";
    try {
      await api.appBackup(home.active ? "smart-pause" : "smart-admit", { pool: home.name, confirm: true });
      await refresh();
    } catch (e) { error = describe(e); }
    finally { pending = ""; }
  }
  onMount(() => {
    refresh();
    const timer = setInterval(() => { if (!document.hidden && !pending) refresh(); }, 15000);
    return () => { ++generation; clearInterval(timer); };
  });
</script>
{#if homes.length}
  <Section title={t("workload-homes")} description={t("workload-hint")}>
    {#each homes as home (home.name)}
      <Row icon="database" title={home.label} subtitle={home.withdrawal ? t("workload-drain-" + home.withdrawal.reason) : home.active ? t("workload-active-subtitle") : t(home.available ? "workload-paused" : "workload-unavailable")}>
        {#snippet trailing()}
          {#if home.withdrawal}<Badge>{t("workload-withdrawing")}</Badge>
          {:else if home.active}<Badge tone="success">{t("workload-ready")}</Badge><Button disabled={!!pending} onclick={() => enable(home)}>{t("workload-stop")}</Button>
          {:else if home.available}<Button disabled={!!pending} onclick={() => enable(home)}>{pending === home.name ? t("loading") : t("workload-resume")}</Button>{/if}
        {/snippet}
      </Row>
    {/each}
    {#if error}<Row icon="triangle-alert" title={error} />{/if}
  </Section>
{/if}
