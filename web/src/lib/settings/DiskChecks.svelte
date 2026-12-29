<script lang="ts">
  // When disks test themselves (SMART self-tests) and how warm they may get
  // before the server warns.
  import { onMount } from "svelte";
  import { api, runPlanned, type SmartSettings } from "../api/client";
  import { describe, describeOperationError, failure } from "../errors";
  import { t } from "../i18n";
  import { Button, Row, Section, Select, showToast } from "../ui";

  let { load = api.smartSettings }: { load?: () => Promise<SmartSettings> } = $props();
  let settings = $state<SmartSettings | null>(null);
  let saved = $state("");
  let error = $state("");
  let busy = $state(false);
  // The limits as typed, in °C.
  const KEYS = ["hddWarning", "hddCritical", "ssdWarning", "ssdCritical"] as const;
  let temps = $state<Record<string, number | string>>({});
  onMount(async () => {
    try {
      settings = await load();
      saved = JSON.stringify(settings);
      temps = Object.fromEntries(KEYS.map((k) => [k, String(settings![k])]));
    } catch (e) {
      error = describe(e);
    }
  });
  const current = $derived(settings ? { ...settings, ...Object.fromEntries(KEYS.map((k) => [k, Number(temps[k]) || 0])) } : null);
  const schedules = (kinds: string[]) => kinds.map((value) => ({ value, label: t(`check-schedule-${value}`) }));
  const changed = $derived(current !== null && JSON.stringify(current) !== saved);
  const okPair = (w: number, c: number) => w >= 25 && w < c && c <= 95;
  const invalid = $derived(!!current && !(okPair(current.hddWarning, current.hddCritical) && okPair(current.ssdWarning, current.ssdCritical)));
  async function save() {
    if (!current) return;
    const next = current;
    busy = true;
    try {
      const op = await api.plan("smart-settings-set", { ...next });
      const result = await runPlanned(op);
      if (result.state === "completed") {
        saved = JSON.stringify(next);
        showToast("success", t("disk-checks-saved"));
      } else {
        showToast("error", describeOperationError(result.error, result.result));
      }
    } catch (e) {
      showToast("error", ...failure(t("disk-checks-not-saved"), e));
    } finally {
      busy = false;
    }
  }
</script>

<Section title={t("disk-checks-title")}>
  {#if error}
    <Row icon="triangle-alert" title={t("disk-checks-unavailable")} subtitle={error} />
  {:else if settings}
    <Row icon="scan-search" title={t("disk-checks-short")} subtitle={t("disk-checks-short-hint")}>
      {#snippet trailing()}<Select label={t("disk-checks-short")} bind:value={settings!.short} options={schedules(["daily", "weekly", "monthly", "off"])} />{/snippet}
    </Row>
    <Row icon="scan-search" title={t("disk-checks-long")} subtitle={t("disk-checks-long-hint")}>
      {#snippet trailing()}<Select label={t("disk-checks-long")} bind:value={settings!.long} options={schedules(["weekly", "monthly", "off"])} />{/snippet}
    </Row>
    {#each [["hdd", "hard-drive"], ["ssd", "zap"]] as [kind, icon] (kind)}
      <Row {icon} title={t(`disk-checks-${kind}`)} subtitle={t("disk-checks-temperature-hint")}>
        {#snippet trailing()}
          <label class="degrees">{t("disk-checks-warm")}<input aria-label={t(`disk-checks-${kind}-warning`)} type="number" inputmode="numeric" min="25" max="95" bind:value={temps[`${kind}Warning`]} />°C</label>
          <label class="degrees">{t("disk-checks-hot")}<input aria-label={t(`disk-checks-${kind}-critical`)} type="number" inputmode="numeric" min="25" max="95" bind:value={temps[`${kind}Critical`]} />°C</label>
        {/snippet}
      </Row>
    {/each}
    {#if invalid}<p class="error">{t("disk-checks-invalid")}</p>{/if}
    {#if changed}
      <div class="save"><Button variant="primary" disabled={busy} invalid={invalid && t("disk-checks-invalid")} onclick={save}>{t("disk-checks-save")}</Button></div>
    {/if}
  {/if}
</Section>

<style>
  .degrees { display: inline-flex; align-items: center; gap: var(--enz-space-3); font-size: var(--enz-text-label); color: var(--enz-text-muted); }
  .degrees input { width: 64px; height: 28px; padding: 0 var(--enz-space-3); border: var(--enz-stroke-hairline) solid var(--enz-border); border-radius: var(--enz-shape-field); background: var(--enz-surface); color: var(--enz-text); font: inherit; text-align: end; }
  .error { margin: 0; padding: 0 var(--enz-space-5); color: var(--enz-error); font-size: var(--enz-text-label); }
  .save { display: flex; justify-content: flex-end; padding: var(--enz-space-2) var(--enz-space-5) var(--enz-space-3); }
</style>
