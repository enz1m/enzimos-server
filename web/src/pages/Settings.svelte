<script lang="ts">
  import { onMount, untrack } from "svelte";
  import { api } from "../lib/api/client";
  import type { AiStatus } from "../lib/api/generated/AiStatus";
  import type { ServerSettings } from "../lib/api/generated/ServerSettings";
  import { describe } from "../lib/errors";
  import { t } from "../lib/i18n";
  import ChangeDialog from "../lib/storage/ChangeDialog.svelte";
  import BootSecurity from "../lib/settings/BootSecurity.svelte";
  import Updates from "../lib/settings/Updates.svelte";
  import type { UpdateStatus } from "../lib/api/generated/UpdateStatus";
  import { zoneLabel } from "../lib/timezones";
  import { Badge, PageHeader, Row, Section, Select, Switch, showToast } from "../lib/ui";

  let {
    load = api.settings,
    save = api.setTimeZone,
    loadApps = () => api.apps(false),
    loadAi = api.ai,
    server = "",
    updates = {},
    showUpdates = true,
  }: {
    load?: () => Promise<ServerSettings>;
    save?: (zone: string) => Promise<void>;
    loadApps?: () => Promise<{ plainWebPorts: boolean }>;
    loadAi?: () => Promise<AiStatus>;
    server?: string;
    /** The Updates section's loaders (demo data). */
    updates?: { load?: () => Promise<UpdateStatus>; check?: () => Promise<UpdateStatus> };
    showUpdates?: boolean;
  } = $props();
  let settings = $state<ServerSettings | null>(null);
  let zone = $state("");
  let error = $state("");
  let plain = $state<boolean | null>(null);
  let ai = $state<AiStatus | null>(null);

  async function refreshApps() {
    try {
      plain = (await loadApps()).plainWebPorts;
    } catch {
      plain = null;
    }
  }
  onMount(async () => {
    refreshApps();
    loadAi().then((s) => (ai = s)).catch(() => {});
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

  // Opening or closing apps' plain web addresses restarts running apps, so
  // it is reviewed like other changes.
  let switching = $state(false);
  let wanted = $state(true);
  function toggle(next: boolean) {
    wanted = next;
    switching = true;
  }
  // Cancelled or done, the switch shows the server's state again.
  $effect(() => {
    if (!switching) untrack(refreshApps);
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

{#if showUpdates}<Updates {...updates} />{/if}

{#if settings?.bootSecurity}
  <BootSecurity boot={settings.bootSecurity} onchanged={() => load().then((s) => (settings = s)).catch(() => {})} />
{/if}

{#if plain !== null}
  <Section title={t("settings-apps-title")}>
    <Row icon="globe" title={t("settings-plain-ports")} subtitle={t("settings-plain-ports-hint", { server: server || "server" })}>
      {#snippet trailing()}{#key plain}<Switch size="row" label={t("settings-plain-ports")} checked={plain!} onchange={toggle} />{/key}{/snippet}
    </Row>
  </Section>
{/if}

{#if ai}
  <Section title={t("settings-ai-title")}>
    {#if ai.available && ai.models.length}
      <Row icon="sparkles" title={t("settings-ai-ready")} subtitle={t("settings-ai-models", { models: ai.models.join(", ") })}>
        {#snippet trailing()}<Badge tone="success">{t("settings-ai-running")}</Badge>{/snippet}
      </Row>
    {:else if ai.available}
      <Row icon="sparkles" title={t("settings-ai-no-models")} subtitle={t("settings-ai-no-models-hint")} />
    {:else}
      <Row icon="sparkles" title={t("settings-ai-off")} subtitle={t("settings-ai-off-hint")}>
        {#snippet trailing()}<Badge tone="neutral">{t("settings-ai-stopped")}</Badge>{/snippet}
      </Row>
    {/if}
  </Section>
{/if}

<ChangeDialog
  bind:open={switching}
  title={wanted ? t("settings-plain-ports-open-title") : t("settings-plain-ports-close-title")}
  confirm={wanted ? t("settings-plain-ports-open") : t("settings-plain-ports-close")}
  done={wanted ? t("settings-plain-ports-opened") : t("settings-plain-ports-closed")}
  request={() => ({ operation: "apps-web-ports", params: { open: wanted } })}
  ondone={refreshApps}
/>
