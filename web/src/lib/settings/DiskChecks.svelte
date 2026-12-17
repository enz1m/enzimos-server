<script lang="ts">
  // When disks test themselves (SMART self-tests) and how warm they may get
  // before the server warns.
  import { onMount } from "svelte";
  import { api, finished, type SmartSettings } from "../api/client";
  import { describe, describeOperationError } from "../errors";
  import { t } from "../i18n";
  import { Button, Row, Section, Select, TextField, showToast } from "../ui";

  let { load = api.smartSettings }: { load?: () => Promise<SmartSettings> } = $props();
  let settings = $state<SmartSettings | null>(null);
  let saved = $state("");
  let error = $state("");
  let busy = $state(false);
  // The limits as typed, in °C.
  const KEYS = ["hddWarning", "hddCritical", "ssdWarning", "ssdCritical"] as const;
  let temps = $state<Record<string, string>>({});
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
  async function save() {
    if (!current) return;
    const next = current;
    busy = true;
    try {
      const op = await api.plan("smart-settings-set", { ...next });
      const result = await finished(await api.submit(op.id, op.planSha256));
      if (result.state === "completed") {
        saved = JSON.stringify(next);
        showToast("success", t("disk-checks-saved"));
      } else {
        showToast("error", describeOperationError(result.error, result.result));
      }
    } catch (e) {
      showToast("error", t("disk-checks-not-saved"), describe(e));
    } finally {
      busy = false;
    }
  }
</script>

<Section title={t("disk-checks-title")} description={t("disk-checks-description")}>
  {#if error}
    <Row icon="triangle-alert" title={t("disk-checks-unavailable")} subtitle={error} />
  {:else if settings}
    <Row icon="scan-search" title={t("disk-checks-short")} subtitle={t("disk-checks-short-hint")}>
      {#snippet trailing()}<Select label={t("disk-checks-short")} bind:value={settings!.short} options={schedules(["daily", "weekly", "monthly", "off"])} />{/snippet}
    </Row>
    <Row icon="scan-search" title={t("disk-checks-long")} subtitle={t("disk-checks-long-hint")}>
      {#snippet trailing()}<Select label={t("disk-checks-long")} bind:value={settings!.long} options={schedules(["weekly", "monthly", "off"])} />{/snippet}
    </Row>
    <div class="limits">
      <span class="legend">{t("disk-checks-temperatures")}</span>
      <div class="grid">
        <TextField label={t("disk-checks-hdd-warning")} bind:value={temps.hddWarning} />
        <TextField label={t("disk-checks-hdd-critical")} bind:value={temps.hddCritical} />
        <TextField label={t("disk-checks-ssd-warning")} bind:value={temps.ssdWarning} />
        <TextField label={t("disk-checks-ssd-critical")} bind:value={temps.ssdCritical} />
      </div>
    </div>
    {#if changed}
      <div class="save"><Button variant="primary" disabled={busy} onclick={save}>{t("disk-checks-save")}</Button></div>
    {/if}
  {/if}
</Section>

<style>
  .limits { display: flex; flex-direction: column; gap: var(--enz-space-4); padding: var(--enz-space-4) var(--enz-space-5); }
  .legend { font-size: var(--enz-text-footnote); font-weight: var(--enz-weight-medium); color: var(--enz-text-muted); }
  .grid { display: grid; grid-template-columns: repeat(auto-fill, minmax(150px, 1fr)); gap: var(--enz-space-5); }
  .save { display: flex; justify-content: flex-end; padding: var(--enz-space-2) var(--enz-space-5) var(--enz-space-3); }
</style>
