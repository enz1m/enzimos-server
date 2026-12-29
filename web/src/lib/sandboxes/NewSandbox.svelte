<script lang="ts">
  import { validate } from "../ui/validation";
  import type { SandboxesOverview } from "../api/generated/SandboxesOverview";
  import type { SandboxReach } from "../api/generated/SandboxReach";
  import { t } from "../i18n";
  import { Button, Dialog, SelectField, TextField } from "../ui";
  import { DISK_GIB, freeName, IDLE_MINUTES, KEEP_DAYS, nearest, sizes, upTo, validName } from "./choices";
  import { source } from "./source";
  import { days, explain, minutes, reachOptions, sizeText } from "./texts";

  let { open = $bindable(false), overview, onmade }: { open?: boolean; overview: SandboxesOverview; onmade: (id: string) => void } = $props();

  const limits = $derived(overview.limits);
  const offered = $derived(sizes(limits));
  const left = $derived(limits.maxStorageGib - overview.sandboxes.reduce((sum, s) => sum + s.diskGib, 0));
  const disks = $derived(upTo(DISK_GIB, left));
  const keeps = $derived(upTo(KEEP_DAYS, limits.maxKeepDays));

  let name = $state("");
  let size = $state("medium");
  let reach = $state("internet");
  let disk = $state("");
  let idle = $state("30");
  let keep = $state("");
  let busy = $state(false);
  let error = $state("");

  let shown = false;
  $effect.pre(() => {
    if (open && !shown) {
      name = freeName(overview.sandboxes.map((s) => s.name));
      size = offered.find((s) => s.name === "medium")?.name ?? offered[0].name;
      reach = "internet";
      disk = String(nearest(disks, 20) ?? "");
      idle = "30";
      keep = String(nearest(keeps, 3) ?? 0);
      error = "";
    }
    shown = open;
  });

  const chosen = $derived(offered.find((s) => s.name === size) ?? offered[0]);

  async function make() {
    busy = true;
    error = "";
    try {
      const made = await source.create({
        name,
        cpus: chosen.cpus,
        memoryMib: chosen.memoryMib,
        diskGib: Number(disk),
        reach: reach as SandboxReach,
        idleMinutes: Number(idle),
        keepDays: Number(keep),
      });
      open = false;
      onmade(made.id);
    } catch (e) {
      error = explain(e);
    } finally {
      busy = false;
    }
  }
</script>

<Dialog
  bind:open
  icon="box"
  title={t("sandbox-new")}
  dismissible={!busy}
  facts={[
    { label: t("sandbox-gets"), value: sizeText(chosen) },
    { label: t("sandbox-reaches"), value: t(`sandbox-reach-${reach}`) },
    { label: t("sandbox-stops-label"), value: t("sandbox-stops-after", { time: minutes(Number(idle)) }) },
    { label: t("sandbox-deleted-label"), value: t("sandbox-deleted-later", { time: days(Number(keep)) }) },
  ]}
>
  <form use:validate={() => !validName(name) || !disk} id="new-sandbox" onsubmit={(e) => { e.preventDefault(); void make(); }}>
    <TextField label={t("sandbox-name")} bind:value={name} maxlength={40} autocomplete="off" hint={t("sandbox-name-hint")} error={name && !validName(name) ? t("sandbox-name-invalid") : undefined} autofocus />
    <div class="sizes" role="radiogroup" aria-label={t("sandbox-size")}>
      {#each offered as s (s.name)}
        <button type="button" role="radio" aria-checked={size === s.name} class:selected={size === s.name} onclick={() => (size = s.name)}>
          <b>{t(`sandbox-size-${s.name}`)}</b><small>{sizeText(s)}</small>
        </button>
      {/each}
    </div>
    <div class="two">
      <SelectField label={t("sandbox-network")} bind:value={reach} options={reachOptions(limits.homeAllowed)} />
      <SelectField label={t("sandbox-storage")} bind:value={disk} options={disks.map((n) => ({ value: String(n), label: t("sandbox-up-to", { gb: n }) }))} />
    </div>
    <div class="two">
      <SelectField label={t("sandbox-idle")} bind:value={idle} options={IDLE_MINUTES.map((n) => ({ value: String(n), label: minutes(n) }))} />
      <SelectField label={t("sandbox-keep")} bind:value={keep} options={(keeps.length ? keeps : [0]).map((n) => ({ value: String(n), label: days(n) }))} />
    </div>
    {#if !disks.length}<p class="error" role="alert">{t("sandbox-error-storage-limit")}</p>{/if}
    {#if error}<p class="error" role="alert">{error}</p>{/if}
  </form>
  {#snippet actions()}
    <Button disabled={busy} onclick={() => (open = false)}>{t("cancel")}</Button>
    <Button variant="primary" disabled={busy} invalid={!validName(name) || !disk} onclick={make}>{t("sandbox-make")}</Button>
  {/snippet}
</Dialog>

<style>
  form { display: grid; grid-template-columns: minmax(0, 1fr); gap: 14px; }
  .two { display: grid; grid-template-columns: repeat(2, minmax(0, 1fr)); gap: 12px; }
  .sizes { display: grid; grid-auto-flow: column; grid-auto-columns: minmax(0, 1fr); gap: 8px; }
  .sizes button { padding: 10px 8px; border: 1px solid var(--enz-border); border-radius: 10px; background: none; color: var(--enz-text); font: inherit; cursor: pointer; }
  .sizes button:hover { background: var(--enz-overlay-hover); }
  .sizes .selected { border-color: var(--enz-accent); background: var(--enz-accent-soft); }
  .sizes b { display: block; font-weight: var(--enz-weight-semibold); }
  .sizes small { font-size: var(--enz-text-label); color: var(--enz-text-muted); }
  .error { margin: 0; color: var(--enz-tone-error-fg); }
  @media (max-width: 480px) { .sizes { grid-auto-flow: row; } }
</style>
