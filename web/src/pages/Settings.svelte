<script lang="ts">
  import { onMount } from "svelte";
  import { api } from "../lib/api/client";
  import type { ServerSettings } from "../lib/api/generated/ServerSettings";
  import { describe } from "../lib/errors";
  import { t } from "../lib/i18n";
  import { zoneLabel } from "../lib/timezones";
  import { PageHeader, Row, Section, Select, showToast } from "../lib/ui";

  let { load = api.settings, save = api.setTimeZone }: { load?: () => Promise<ServerSettings>; save?: (zone: string) => Promise<void> } = $props();
  let settings = $state<ServerSettings | null>(null);
  let zone = $state("");
  let error = $state("");

  onMount(async () => {
    try {
      settings = await load();
      zone = settings.timeZone;
    } catch (e) {
      error = describe(e);
    }
  });
  async function change(next: string) {
    if (!settings || next === settings.timeZone) return;
    try {
      await save(next);
      settings = { ...settings, timeZone: next };
      showToast("success", t("settings-time-zone-saved", { zone: zoneLabel(next) }));
    } catch (e) {
      zone = settings.timeZone;
      showToast("error", t("settings-time-zone-failed"), describe(e));
    }
  }
  $effect(() => {
    if (zone) change(zone);
  });
</script>

<PageHeader title={t("settings-title")} description={t("settings-description")} />

<Section>
  {#if error}
    <Row icon="triangle-alert" title={t("settings-unavailable")} subtitle={error} />
  {:else if settings}
    <Row icon="clock" title={t("settings-time-zone")} subtitle={t("settings-time-zone-hint")}>
      {#snippet trailing()}
        <Select label={t("settings-time-zone")} bind:value={zone} options={settings!.timeZones.map((z) => ({ value: z, label: zoneLabel(z) }))} />
      {/snippet}
    </Row>
  {/if}
</Section>
