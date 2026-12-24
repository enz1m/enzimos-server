<script lang="ts">
  import type { SandboxesOverview } from "../api/generated/SandboxesOverview";
  import { t } from "../i18n";
  import { Button, Dialog, SelectField, Switch } from "../ui";
  import { ALL_CPUS, ALL_MEMORY_GIB, ALL_STORAGE_GIB, RUNNING, runningAtOnce, upTo, used } from "./choices";
  import { source } from "./source";
  import { explain, inGb, oneDecimal } from "./texts";

  let { open = $bindable(false), overview, onchanged }: { open?: boolean; overview: SandboxesOverview; onchanged: () => void } = $props();

  let allowed = $state(true);
  let memory = $state("");
  let cpus = $state("");
  let storage = $state("");
  let running = $state("");
  let home = $state(false);
  let busy = $state(false);
  let error = $state("");

  let shown = false;
  $effect.pre(() => {
    if (open && !shown) {
      const { limits } = overview;
      allowed = true;
      memory = String(limits.maxMemoryMib);
      cpus = String(limits.maxCpus);
      storage = String(limits.maxStorageGib);
      running = String(limits.maxRunning);
      home = limits.homeAllowed;
      error = "";
    }
    shown = open;
  });

  const host = $derived(overview.host);
  const inUse = $derived(used(overview));
  const count = $derived(overview.sandboxes.filter((s) => s.startedAt).length);
  const numbers = (all: number[]) => all.map((n) => ({ value: String(n), label: String(n) }));

  async function save() {
    busy = true;
    error = "";
    try {
      if (allowed) {
        await source.configure({
          ...runningAtOnce(overview.limits, Number(running)),
          maxMemoryMib: Number(memory),
          maxCpus: Number(cpus),
          maxStorageGib: Number(storage),
          homeAllowed: home,
        });
      } else {
        await source.turnOff();
      }
      open = false;
      onchanged();
    } catch (e) {
      error = explain(e);
    } finally {
      busy = false;
    }
  }
</script>

<Dialog
  bind:open
  icon="settings"
  title={t("sandbox-settings-title")}
  dismissible={!busy}
  facts={[
    { label: t("sandbox-running-now"), value: t("sandbox-count", { count }) },
    { label: t("sandbox-memory-used"), value: t("sandbox-gb", { gb: oneDecimal(inUse.memory) }) },
    { label: t("sandbox-storage-used"), value: t("sandbox-gb", { gb: oneDecimal(inUse.storage) }) },
  ]}
>
  <div class="stack">
    <div class="line">
      <span><b>{t("sandbox-allow")}</b><small>{t("sandbox-allow-hint")}</small></span>
      <Switch size="row" label={t("sandbox-allow")} bind:checked={allowed} />
    </div>
    <div class="two apart">
      <SelectField disabled={!allowed} label={t("sandbox-all-memory")} bind:value={memory} options={upTo(ALL_MEMORY_GIB.map((n) => n * 1024), host.memoryMib, overview.limits.maxMemoryMib).map((n) => ({ value: String(n), label: t("sandbox-of", { used: inGb(n), total: Math.round(host.memoryMib / 1024) }) }))} />
      <SelectField disabled={!allowed} label={t("sandbox-all-cpus")} bind:value={cpus} options={upTo(ALL_CPUS, host.cpus, overview.limits.maxCpus).map((n) => ({ value: String(n), label: t("sandbox-of-cpus", { count: n, total: host.cpus }) }))} />
    </div>
    <div class="two">
      <SelectField disabled={!allowed} label={t("sandbox-all-storage")} bind:value={storage} options={upTo(ALL_STORAGE_GIB, host.storageGib, overview.limits.maxStorageGib).map((n) => ({ value: String(n), label: t("sandbox-gb", { gb: n }) }))} />
      <SelectField disabled={!allowed} label={t("sandbox-at-once")} bind:value={running} options={numbers(upTo(RUNNING, 32, overview.limits.maxRunning))} />
    </div>
    <div class="line apart">
      <span><b>{t("sandbox-home")}</b><small>{t("sandbox-home-hint")}</small></span>
      <Switch size="row" disabled={!allowed} label={t("sandbox-home")} bind:checked={home} />
    </div>
    {#if error}<p class="error" role="alert">{error}</p>{/if}
  </div>
  {#snippet actions()}
    <Button disabled={busy} onclick={() => (open = false)}>{t("cancel")}</Button>
    <Button variant="primary" disabled={busy} onclick={save}>{t("settings-save")}</Button>
  {/snippet}
</Dialog>

<style>
  .stack { display: grid; grid-template-columns: minmax(0, 1fr); gap: 14px; }
  .two { display: grid; grid-template-columns: repeat(2, minmax(0, 1fr)); gap: 12px; }
  .line { display: flex; align-items: center; justify-content: space-between; gap: 12px; }
  .line b { display: block; font-weight: var(--enz-weight-semibold); }
  .line small { font-size: var(--enz-text-label); }
  .apart { padding-top: 14px; border-top: 1px solid var(--enz-border); }
  .error { margin: 0; color: var(--enz-tone-error-fg); }
</style>
