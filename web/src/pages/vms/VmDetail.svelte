<script lang="ts">
  // One VM: live figures, its screen, hardware, snapshots, backups, logs and
  // settings.
  import { onMount, untrack } from "svelte";
  import type { IsoLibrary } from "../../lib/api/generated/IsoLibrary";
  import type { VmDetails } from "../../lib/api/generated/VmDetails";
  import type { VmHost } from "../../lib/api/generated/VmHost";
  import type { VmJobSummary } from "../../lib/api/generated/VmJobSummary";
  import { binaryBytes } from "../../lib/format";
  import { describe } from "../../lib/errors";
  import { t } from "../../lib/i18n";
  import { Badge, Button, Icon, Row, Section, Segmented, Select } from "../../lib/ui";
  import Backups from "../../lib/vms/Backups.svelte";
  import Console from "../../lib/vms/Console.svelte";
  import Graphs from "../../lib/vms/Graphs.svelte";
  import Hardware from "../../lib/vms/Hardware.svelte";
  import { stateLabel, stateTone } from "../../lib/vms/labels";
  import PowerButtons from "../../lib/vms/PowerButtons.svelte";
  import Snapshots from "../../lib/vms/Snapshots.svelte";
  import { source } from "../../lib/vms/source";
  import VmSettings from "../../lib/vms/VmSettings.svelte";
  import "../../lib/vms/vms.css";

  let { name, host, library, jobs, tab: initialTab = "overview", onback, onopen, onchanged }: {
    name: string;
    host: VmHost;
    library: IsoLibrary | null;
    jobs: VmJobSummary[];
    tab?: string;
    onback: () => void;
    /** Opens another VM, such as a new clone. */
    onopen: (name: string) => void;
    onchanged: () => void;
  } = $props();
  let details = $state<VmDetails | null>(null);
  let error = $state("");
  let tab = $state(untrack(() => initialTab));
  let logs = $state("");
  // Opens the template's "New VM" dialog from the header.
  let cloneRequest = $state(0);

  async function load() {
    try {
      details = await source.details(name);
      error = "";
    } catch (e) {
      error = describe(e);
    }
  }
  function changed() {
    load();
    onchanged();
  }
  onMount(() => {
    load();
    // States change on their own (a guest shuts itself down).
    const timer = setInterval(() => document.visibilityState === "visible" && load(), 5000);
    return () => clearInterval(timer);
  });
  function loadLogs() {
    logs = t("loading");
    source.logs(name).then((l) => (logs = l.logs || t("vm-logs-empty"))).catch((e) => (logs = describe(e)));
  }
  $effect(() => {
    if (tab === "logs") untrack(loadLogs);
  });

  const running = $derived(details?.state === "running" || details?.state === "paused" || details?.state === "shuttingDown");
  const tabs = $derived([
    { value: "overview", label: t("vm-tab-overview") },
    { value: "console", label: t("vm-tab-console") },
    { value: "hardware", label: t("vm-tab-hardware") },
    { value: "snapshots", label: t("vm-tab-snapshots") },
    { value: "backups", label: t("vm-tab-backups") },
    { value: "logs", label: t("vm-tab-logs") },
    { value: "settings", label: t("vm-tab-settings") },
  ]);
  const osLabel = (os: string) => t(`vm-os-${os}`);
</script>

<div class="back"><Button variant="ghost" icon="chevron-left" onclick={onback}>{t("vms-title")}</Button></div>
<header class="head">
  <div class="title">
    <h1>{name}</h1>
    {#if details}
      <span class="meta">
        <Badge tone={stateTone[details.state]}>{stateLabel(details.state)}</Badge>
        {#if details.config.template}<Badge tone="accent">{t("vm-template")}</Badge>{/if}
        <span>{t("vm-os-on-pool", { os: osLabel(details.config.os), pool: details.config.pool })}</span>
      </span>
    {/if}
  </div>
  {#if details}
    <div class="power">
      {#if details.config.template}
        <Button variant="primary" icon="plus" onclick={() => { tab = "snapshots"; cloneRequest++; }}>{t("vm-copies-new-vm")}</Button>
      {:else}
        <PowerButtons {name} status={details.state} ondone={changed} />
      {/if}
    </div>
  {/if}
</header>

{#if error && !details}
  <Section><Row icon="triangle-alert" title={t("vm-unavailable")} subtitle={error} /></Section>
{:else if !details}
  <p class="loading">{t("loading")}</p>
{:else}
  <div class="tabs wide"><Segmented label={t("vm-tabs")} bind:value={tab} options={tabs} /></div>
  <div class="tabs narrow"><Select label={t("vm-tabs")} bind:value={tab} options={tabs} /></div>

  {#if details.attention}
    <p class="vm-note warning"><Icon name="triangle-alert" size={16} /><span>{details.attention}</span></p>
  {/if}
  {#if details.startProblem && !running}
    <p class="vm-note warning"><Icon name="triangle-alert" size={16} /><span>{details.startProblem}</span></p>
  {/if}

  {#if tab === "overview"}
    {#if running}<Graphs {name} {running} vcpus={details.config.cpu.sockets * details.config.cpu.cores * details.config.cpu.threads} />{/if}
    <Section title={t("vm-about")}>
      <Row icon="network" title={details.addresses.length ? details.addresses.join(", ") : t("vm-no-address")} subtitle={t("vm-addresses")} />
      <Row icon="cpu" title={t("vm-hw-cpu-value", { count: details.config.cpu.sockets * details.config.cpu.cores * details.config.cpu.threads })} subtitle={binaryBytes(details.config.memory.maxBytes)} />
      <Row icon="shield" title={t(`vm-firmware-${details.config.firmware}`)} subtitle={details.config.tpm ? t("vm-hw-tpm-on") : t("vm-hw-tpm-off")} />
      <Row icon="camera" title={t("vm-snap-title", { count: details.snapshots.length })} subtitle={t("vm-backup-list", { count: details.backups.length })} onclick={() => (tab = "snapshots")} />
      {#if details.config.description}<Row icon="info" title={details.config.description} />{/if}
    </Section>
    {#if !running && !details.config.template}
      <p class="vm-hint">{t("vm-overview-stopped")}</p>
    {/if}
  {:else if tab === "console"}
    {#key details.state}<Console {name} running={details.state === "running"} />{/key}
  {:else if tab === "hardware"}
    <Hardware {details} {host} {library} onchanged={changed} />
  {:else if tab === "snapshots"}
    <Snapshots {details} onchanged={changed} oncloned={onopen} {cloneRequest} />
  {:else if tab === "backups"}
    <Backups {details} {host} {jobs} onchanged={changed} />
  {:else if tab === "logs"}
    <div class="logs-bar">
      <div><h2>{t("vm-logs-title")}</h2><p class="vm-hint">{t("vm-logs-hint")}</p></div>
      <Button icon="refresh-cw" onclick={loadLogs}>{t("vm-logs-refresh")}</Button>
    </div>
    <pre class="vm-pre">{logs}</pre>
  {:else if tab === "settings"}
    <VmSettings {details} onchanged={changed} ondeleted={() => { onchanged(); onback(); }} />
  {/if}
{/if}

<style>
  .head { display: flex; align-items: center; gap: var(--enz-space-5); flex-wrap: wrap; }
  .title { flex: 1; min-width: 0; display: flex; flex-direction: column; gap: var(--enz-space-2); }
  h1 { margin: 0; font-size: var(--enz-text-title1); font-weight: var(--enz-weight-extrabold); overflow-wrap: anywhere; }
  .meta { display: flex; flex-wrap: wrap; gap: var(--enz-space-3); align-items: center; color: var(--enz-text-muted); font-size: var(--enz-text-label); }
  .back { margin: 0 0 calc(-1 * var(--enz-space-4)) calc(-1 * var(--enz-space-3)); }
  .tabs { margin: 0 calc(-1 * var(--enz-space-2)); padding: var(--enz-space-2); }
  .narrow { display: none; }
  @media (max-width: 600px) { .wide { display: none; } .narrow { display: block; } }
  .loading { color: var(--enz-text-muted); }
  .logs-bar { display: flex; justify-content: space-between; align-items: flex-end; gap: var(--enz-space-6); }
  .logs-bar h2 { margin: 0 0 var(--enz-space-1); font-size: var(--enz-text-title); font-weight: var(--enz-weight-semibold); }
  @media (max-width: 720px) { .power { width: 100%; } }
</style>
