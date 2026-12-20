<script lang="ts">
  import { Segmented } from "../lib/ui";
  let category = $state("general");
  import { onMount, untrack } from "svelte";
  import { api } from "../lib/api/client";
  import type { AiStatus } from "../lib/api/generated/AiStatus";
  import type { NotificationAgent } from "../lib/api/generated/NotificationAgent";
  import type { SmartSettings } from "../lib/api/client";
  import type { ServerSettings } from "../lib/api/generated/ServerSettings";
  import { describe } from "../lib/errors";
  import { t } from "../lib/i18n";
  import ChangeDialog from "../lib/storage/ChangeDialog.svelte";
  import Access from "../lib/settings/Access.svelte";
  import Certificate from "../lib/settings/Certificate.svelte";
  import BootSecurity from "../lib/settings/BootSecurity.svelte";
  import Updates from "../lib/settings/Updates.svelte";
  import Notifications from "../lib/settings/Notifications.svelte";
  import DiskChecks from "../lib/settings/DiskChecks.svelte";
  import Power from "../lib/settings/Power.svelte";
  import AutomationAccess from "../lib/settings/AutomationAccess.svelte";
  import SshAccess from "../lib/settings/SshAccess.svelte";
  import CloudBackup from "../lib/settings/CloudBackup.svelte";
  import ConfigBackup from "../lib/settings/ConfigBackup.svelte";
  import type { UpdateStatus } from "../lib/api/generated/UpdateStatus";
  import { zoneLabel } from "../lib/timezones";
  import { Badge, Button, Dialog, PageHeader, Row, Section, Select, Switch, TextField, showToast } from "../lib/ui";

  let {
    load = api.settings,
    save = api.setTimeZone,
    loadApps = () => api.apps(false),
    loadAi = api.ai,
    server = "",
    updates = {},
    showUpdates = true,
    loadLogs = api.logs,
    notifications = {},
    diskChecks = {},
    powerSection = {},
    configBackup = {},
  }: {
    load?: () => Promise<ServerSettings>;
    save?: (zone: string) => Promise<void>;
    loadApps?: () => Promise<{ plainWebPorts: boolean }>;
    loadAi?: () => Promise<AiStatus>;
    server?: string;
    /** The Updates section's loaders (demo data). */
    updates?: { load?: () => Promise<UpdateStatus>; check?: () => Promise<UpdateStatus> };
    showUpdates?: boolean;
    loadLogs?: (source: string, opts?: { since?: string; search?: string }) => Promise<{ logs: string }>;
    /** The Notifications section's loader (demo data). */
    notifications?: { load?: () => Promise<NotificationAgent[]>; preview?: boolean };
    /** The Disk checks section's loader (demo data). */
    diskChecks?: { load?: () => Promise<SmartSettings> };
    /** The Power section's loaders (demo data). */
    powerSection?: Record<string, unknown>;
    /** The settings backup's download (demo). */
    configBackup?: Record<string, unknown>;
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

  // Restarting and shutting down, reviewed like other changes.
  let power = $state<"restart" | "shutdown">("restart");
  let powerOpen = $state(false);
  const askPower = (action: "restart" | "shutdown") => ((power = action), (powerOpen = true));

  // Logs.
  const sources = ["problems", "server", "storage", "shares", "network", "apps", "vms", "updates"];
  let source = $state("problems");
  let since = $state("boot");
  let search = $state("");
  let logs = $state("");
  let logsOpen = $state(false);
  async function showLogs() {
    logs = t("loading");
    logsOpen = true;
    try {
      logs = (await loadLogs(source, { since, search })).logs.trim() || t("settings-logs-empty");
    } catch (e) {
      logs = describe(e);
    }
  }
  function downloadDiagnostics() {
    const a = document.createElement("a");
    a.href = "/api/v1/settings/diagnostics";
    a.download = "";
    a.click();
  }
  function saveLogs() {
    const a = document.createElement("a");
    a.href = URL.createObjectURL(new Blob([logs], { type: "text/plain" }));
    a.download = `${server || "server"}-${source}-logs.txt`;
    a.click();
    URL.revokeObjectURL(a.href);
  }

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

<div class="categories">
  <Segmented label={t("settings-title")} bind:value={category} options={[
    {value:"general",label:t("ops-general")},{value:"access",label:t("ops-access")},{value:"services",label:t("nav-apps")},{value:"maintenance",label:t("settings-maintenance")}
  ]} />
</div>
{#if category==="general"}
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

<Notifications {...notifications} />

<Power {...powerSection} {server} />

<DiskChecks {...diskChecks} />

{:else if category==="access"}
<Access admin />
<Certificate />
<SshAccess />
<AutomationAccess />
{#if settings?.bootSecurity}
  <BootSecurity boot={settings.bootSecurity} onchanged={() => load().then((s) => (settings = s)).catch(() => {})} />
{/if}

{:else if category==="services"}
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

{:else}
<CloudBackup />
<Section title={t("settings-maintenance")} description={t("settings-maintenance-description")}>
  <Row icon="scroll-text" title={t("settings-logs")} subtitle={t("settings-logs-hint")}>
    {#snippet trailing()}
      <Select label={t("settings-logs-source")} bind:value={source} options={sources.map((value) => ({ value, label: t(`settings-logs-${value}`) }))} />
      <Button onclick={showLogs}>{t("settings-logs-show")}</Button>
    {/snippet}
  </Row>
  <ConfigBackup {...configBackup} />
  <Row icon="archive" title={t("settings-diagnostics")} subtitle={t("settings-diagnostics-hint")}>
    {#snippet trailing()}<Button icon="download" onclick={downloadDiagnostics}>{t("settings-diagnostics-download")}</Button>{/snippet}
  </Row>
  <Row icon="refresh-cw" title={t("settings-restart")} subtitle={t("settings-restart-hint")}>
    {#snippet trailing()}<Button onclick={() => askPower("restart")}>{t("settings-restart-button")}</Button>{/snippet}
  </Row>
  <Row icon="power" title={t("settings-shutdown")} subtitle={t("settings-shutdown-hint")}>
    {#snippet trailing()}<Button variant="destructive" onclick={() => askPower("shutdown")}>{t("settings-shutdown-button")}</Button>{/snippet}
  </Row>
</Section>

{/if}
<ChangeDialog
  bind:open={powerOpen}
  title={t(`settings-${power}-title`, { server: server || "server" })}
  confirm={t(`settings-${power}-button`)}
  destructive={power === "shutdown"}
  done={t(`settings-${power}-done`)}
  request={() => ({ operation: "system-power", params: { action: power } })}
/>

<Dialog bind:open={logsOpen} title={t(`settings-logs-${source}`)} wide>
  <div class="log-tools">
    <Select label={t("settings-logs-source")} bind:value={source} options={sources.map((value) => ({ value, label: t(`settings-logs-${value}`) }))} onchange={showLogs} />
    <Select label={t("settings-logs-since")} bind:value={since} options={["hour", "day", "boot", "week", "all"].map((value) => ({ value, label: t(`settings-logs-since-${value}`) }))} onchange={showLogs} />
    <form class="search" onsubmit={(e) => { e.preventDefault(); showLogs(); }}><TextField label={t("settings-logs-search")} bind:value={search} placeholder={t("settings-logs-search-hint")} /></form>
  </div>
  <pre class="logs">{logs}</pre>
  {#snippet actions()}
    <Button icon="download" onclick={saveLogs}>{t("settings-logs-save")}</Button>
    <Button onclick={showLogs}>{t("settings-logs-refresh")}</Button>
    <Button autofocus onclick={() => (logsOpen = false)}>{t("close")}</Button>
  {/snippet}
</Dialog>

<ChangeDialog
  bind:open={switching}
  title={wanted ? t("settings-plain-ports-open-title") : t("settings-plain-ports-close-title")}
  confirm={wanted ? t("settings-plain-ports-open") : t("settings-plain-ports-close")}
  done={wanted ? t("settings-plain-ports-opened") : t("settings-plain-ports-closed")}
  request={() => ({ operation: "apps-web-ports", params: { open: wanted } })}
  ondone={refreshApps}
/>

<style>
 .categories { overflow:auto; flex:none; }
  .log-tools { display: flex; flex-wrap: wrap; align-items: flex-end; gap: var(--enz-space-6); margin-bottom: var(--enz-space-5); }
  .log-tools .search { flex: 1; min-width: 220px; }
  .logs { margin: 0; max-height: 65vh; overflow: auto; padding: var(--enz-space-5); border-radius: var(--enz-shape-row); background: var(--enz-surface-alt); color: var(--enz-text); font-family: var(--enz-font-mono); font-size: var(--enz-text-footnote); white-space: pre-wrap; word-break: break-all; }
</style>
