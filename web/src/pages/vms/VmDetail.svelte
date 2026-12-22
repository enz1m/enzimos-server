<script lang="ts">
  import { homeLabel, type Home } from "../../lib/storage/WorkloadHomes.svelte";
  import LoadError from "../../lib/LoadError.svelte";
  // Right-hand inspector for one virtual machine: header actions, underline
  // tabs, live resource sparklines, compact icon-prefixed overview cards,
  // interactive VNC console, hardware, snapshots, backups, settings and logs.
  import { onMount, untrack } from "svelte";
  import { finished } from "../../lib/api/client";
  import type { IsoLibrary } from "../../lib/api/generated/IsoLibrary";
  import type { VmDetails } from "../../lib/api/generated/VmDetails";
  import type { VmHost } from "../../lib/api/generated/VmHost";
  import type { VmJobSummary } from "../../lib/api/generated/VmJobSummary";
  import { describe, describeOperationError } from "../../lib/errors";
  import { binaryBytes } from "../../lib/format";
  import { t } from "../../lib/i18n";
  import { Badge, Button, Dialog, Icon, Row, Section, Select, showToast } from "../../lib/ui";
  import Backups from "../../lib/vms/Backups.svelte";
  import Hardware from "../../lib/vms/Hardware.svelte";
  import { stateLabel } from "../../lib/vms/labels";
  import Snapshots from "../../lib/vms/Snapshots.svelte";
  import { source } from "../../lib/vms/source";
  import VmIconBadge from "../../lib/vms/VmIconBadge.svelte";
  import VmOsIcon from "../../lib/vms/VmOsIcon.svelte";
  import VmSettings from "../../lib/vms/VmSettings.svelte";
  import { formatUptime, primaryAddress, vmIconBadges } from "../../lib/vms/vmHelpers";
  import "../../lib/vms/vms.css";

  let {
    name,
    host,
    library,
    jobs,
    tab: initialTab = "overview",
    onback,
    ondeleted = onback,
    onopen,
    homes = [],
    onchanged,
  }: {
    name: string;
    host: VmHost;
    library: IsoLibrary | null;
    jobs: VmJobSummary[];
    tab?: string;
    onback?: () => void;
    ondeleted?: () => void;
    onopen: (name: string) => void;
    homes?: Home[];
    onchanged: () => void;
  } = $props();

  let details = $state<VmDetails | null>(null);
  let error = $state("");
  let tab = $state(untrack(() => initialTab));
  let consoleTransport = $state<"vnc" | "serial">("vnc");
  let logs = $state("");
  let cloneRequest = $state(0);

  // Live screen preview state (cached 4s on server; poll every 5s when visible)
  let previewSrc = $state("");
  let previewReady = $state(false);
  let previewSeq = 0;

  function refreshPreview() {
    if (!details || details.state !== "running" || tab !== "overview" || document.visibilityState !== "visible") return;
    const seq = ++previewSeq;
    const candidate = source.screenshotUrl(name, Date.now());
    const img = new Image();
    img.onload = () => {
      if (seq !== previewSeq) return;
      previewSrc = candidate;
      previewReady = true;
    };
    img.onerror = () => {
      // Reuse the last good frame on 409 / transient capture errors.
    };
    img.src = candidate;
  }

  $effect(() => {
    if (details?.state === "running" && tab === "overview") {
      untrack(refreshPreview);
      const timer = setInterval(refreshPreview, 5000);
      return () => clearInterval(timer);
    }
  });

  function openConsole(transport: "vnc" | "serial" = "vnc") {
    consoleTransport = transport;
    tab = "console";
  }

  // Power action state
  let busy = $state("");
  let menuOpen = $state(false);
  let menuWrap = $state<HTMLDivElement>();
  let forceOffOpen = $state(false);
  let copiedIp = $state(false);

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
    const timer = setInterval(() => document.visibilityState === "visible" && load(), 5000);
    function onDocClick(e: MouseEvent) {
      if (menuOpen && menuWrap && !menuWrap.contains(e.target as Node)) menuOpen = false;
    }
    function onKey(e: KeyboardEvent) {
      if (e.key === "Escape" && menuOpen) menuOpen = false;
    }
    document.addEventListener("click", onDocClick);
    document.addEventListener("keydown", onKey);
    return () => {
      clearInterval(timer);
      document.removeEventListener("click", onDocClick);
      document.removeEventListener("keydown", onKey);
    };
  });

  function loadLogs() {
    logs = t("loading");
    source
      .logs(name)
      .then((l) => (logs = l.logs || t("vm-logs-empty")))
      .catch((e) => (logs = describe(e)));
  }
  $effect(() => {
    if (tab === "logs") untrack(loadLogs);
  });

  async function runPower(action: string) {
    menuOpen = false;
    if (action === "force-off" && !forceOffOpen) {
      forceOffOpen = true;
      return;
    }
    forceOffOpen = false;
    busy = action;
    try {
      const op = await finished(await source.power(name, action));
      if (op.state === "completed") showToast("success", t(`vm-power-done-${action}`, { name }));
      else showToast("error", t("vm-power-failed", { name }), describeOperationError(op.error, op.result));
    } catch (e) {
      showToast("error", t("vm-power-failed", { name }), describe(e));
    } finally {
      busy = "";
      changed();
    }
  }

  async function copyIp(addr: string) {
    try {
      await navigator.clipboard.writeText(addr);
      copiedIp = true;
      showToast("success", t("vm-ip-copied"));
      setTimeout(() => (copiedIp = false), 1800);
    } catch {
      showToast("error", t("vm-ip-copy-failed"));
    }
  }

  const running = $derived(
    details?.state === "running" || details?.state === "paused" || details?.state === "shuttingDown",
  );
  const vcpuTotal = $derived(
    details ? details.config.cpu.sockets * details.config.cpu.cores * details.config.cpu.threads : 0,
  );
  const totalDiskBytes = $derived(
    details
      ? details.config.disks.reduce(
          (sum, d) => sum + (d.source.kind === "volume" ? d.source.sizeBytes : d.source.sizeBytes),
          0,
        )
      : 0,
  );
  const usedDiskBytes = $derived(
    details ? details.diskUsage.reduce((sum, u) => sum + u.usedBytes, 0) : 0,
  );
  const ip = $derived(details ? primaryAddress(details.addresses) : null);
  const netSummary = $derived.by(() => {
    const nic = details?.config.networks[0];
    if (!nic) return t("vm-hw-no-network");
    if (nic.mode.kind === "lan") return `LAN · ${nic.mode.interface}`;
    if (nic.mode.kind === "bridge") return `Bridge · ${nic.mode.bridge}`;
    return "NAT";
  });
  const passthroughNames = $derived(
    details
      ? [
          ...details.config.pci.map((p) => p.name),
          ...details.config.usb.map((u) => u.name),
        ]
      : [],
  );
  const isoAttached = $derived(Boolean(details?.config.cdroms.some((d) => !!d.iso)));
  const installing = $derived(Boolean(details?.state === "running" && details.config.cdroms[0]?.iso));
  const headerBadges = $derived(
    details
      ? vmIconBadges(passthroughNames, details.config.autostart, {
          firmware: details.config.firmware,
          tpm: details.config.tpm,
          installing,
          isoAttached,
        })
      : [],
  );

  const tabs = $derived([
    { value: "overview", label: t("vm-tab-overview") },
    { value: "console", label: t("vm-tab-console") },
    { value: "hardware", label: t("vm-tab-hardware") },
    {
      value: "snapshots",
      label: details ? `${t("vm-tab-snapshots")} (${details.snapshots.length})` : t("vm-tab-snapshots"),
    },
    { value: "backups", label: t("vm-tab-backups") },
    { value: "settings", label: t("vm-tab-settings") },
  ]);
</script>

{#if onback}
  <button type="button" class="mobile-back" onclick={onback}>
    <Icon name="chevron-left" size={16} />
    <span>{t("vms-title")}</span>
  </button>
{/if}

{#if error && !details}
  <Section><Row icon="triangle-alert" title={t("vm-unavailable")} subtitle={error} /></Section>
{:else if !details}
  <p class="loading">{t("loading")}</p>
{:else}
  <header class="insp-head">
    <div class="insp-id">
      <VmOsIcon os={details.config.os} name={details.config.name} description={details.config.description} size={42} />
      <div class="insp-title-block">
        <div class="insp-title-row">
          <h2>{name}</h2>
          <span
            class="state-dot {installing ? 'installing' : details.state}"
            role="img"
            aria-label={installing ? t("vm-state-installing") : stateLabel(details.state)}
            title={installing ? t("vm-state-installing") : stateLabel(details.state)}
          ></span>
          {#if details.state !== "running" && !details.config.template}
            <span class="state-text">{stateLabel(details.state)}</span>
          {/if}
          {#if details.config.template}
            <Badge tone="accent">{t("vm-template")}</Badge>
          {/if}
          {#if headerBadges.length}
            <span class="head-badges">
              {#each headerBadges as b (b.id)}
                <VmIconBadge icon={b.icon} label={t(b.labelKey, b.labelVars)} tone={b.tone} />
              {/each}
            </span>
          {/if}
        </div>
      </div>
    </div>

    <div class="insp-actions">
      {#if details.config.template}
        <Button
          variant="primary"
          icon="plus"
          onclick={() => {
            tab = "snapshots";
            cloneRequest++;
          }}
        >{t("vm-copies-new-vm")}</Button>
      {:else if details.state === "running"}
        <Button variant="primary" icon="monitor" onclick={() => openConsole("vnc")}>
          {t("vm-open-console")}
        </Button>
        <Button icon="refresh-cw" disabled={!!busy} onclick={() => runPower("reboot")}>
          {busy === "reboot" ? t("vm-working") : t("vm-action-reboot")}
        </Button>
        <Button icon="power" disabled={!!busy} onclick={() => runPower("shutdown")}>
          {busy === "shutdown" ? t("vm-working") : t("vm-action-shutdown")}
        </Button>
      {:else if details.state === "paused"}
        <Button variant="primary" icon="play" disabled={!!busy} onclick={() => runPower("resume")}>
          {busy === "resume" ? t("vm-working") : t("vm-action-resume")}
        </Button>
        <Button variant="destructive" icon="x" disabled={!!busy} onclick={() => runPower("force-off")}>
          {t("vm-action-force-off")}
        </Button>
      {:else if details.state === "shuttingDown"}
        <Button variant="destructive" icon="x" disabled={!!busy} onclick={() => runPower("force-off")}>
          {t("vm-action-force-off")}
        </Button>
      {:else if details.state === "stopped" || details.state === "crashed"}
        <Button variant="primary" icon="play" disabled={!!busy} onclick={() => runPower("start")}>
          {busy === "start" ? t("vm-working") : t("vm-action-start")}
        </Button>
      {/if}

      <div class="more-wrap" bind:this={menuWrap}>
        <button
          type="button"
          class="more-btn"
          aria-label={t("vm-more-actions")}
          aria-expanded={menuOpen}
          onclick={() => (menuOpen = !menuOpen)}
        >
          <Icon name="ellipsis" size={16} />
        </button>
        {#if menuOpen}
          <div class="more-menu" role="menu">
            {#if details.state === "running"}
              <button type="button" role="menuitem" disabled={!!busy} onclick={() => runPower("pause")}>
                <Icon name="pause" size={14} />{t("vm-action-pause")}
              </button>
              <button type="button" role="menuitem" class="danger" disabled={!!busy} onclick={() => runPower("force-off")}>
                <Icon name="x" size={14} />{t("vm-action-force-off")}
              </button>
            {/if}
            <button
              type="button"
              role="menuitem"
              onclick={() => {
                menuOpen = false;
                tab = "logs";
              }}
            >
              <Icon name="scroll-text" size={14} />{t("vm-tab-logs")}
            </button>
          </div>
        {/if}
      </div>
    </div>
  </header>

  <nav class="tab-bar wide" aria-label={t("vm-tabs")}>
    {#each tabs as item (item.value)}
      <button
        type="button"
        class="tab-btn"
        class:active={tab === item.value}
        aria-current={tab === item.value ? "page" : undefined}
        onclick={() => (tab = item.value)}
      >{item.label}</button>
    {/each}
  </nav>
  <div class="tabs-narrow">
    <Select
      label={t("vm-tabs")}
      bind:value={tab}
      options={[...tabs, { value: "logs", label: t("vm-tab-logs") }]}
    />
  </div>

  {#if details.attention}
    <p class="vm-note warning"><Icon name="triangle-alert" size={16} /><span>{details.attention}</span></p>
  {/if}
  {#if details.startProblem && !running}
    <p class="vm-note warning"><Icon name="triangle-alert" size={16} /><span>{details.startProblem}</span></p>
  {/if}

  {#if tab === "overview"}
    {#if running}
      {#await import("../../lib/vms/Graphs.svelte")}
        <p class="loading" role="status">{t("loading")}</p>
      {:then { default: Graphs }}
        <Graphs
          {name}
          {running}
          vcpus={vcpuTotal}
          balloon={details.config.memory.balloon}
        />
      {:catch}
        <LoadError />
      {/await}
    {:else if !details.config.template}
      <div class="stopped-banner">
        <div class="stopped-copy">
          <Icon name="power" size={16} />
          <span>{t("vm-overview-stopped")}</span>
        </div>
        {#if details.state === "stopped" || details.state === "crashed"}
          <Button variant="primary" icon="play" disabled={!!busy} onclick={() => runPower("start")}>
            {t("vm-action-start")}
          </Button>
        {/if}
      </div>
    {/if}

    <div class="overview-grid">
      {#if details.state === "running"}
        <!-- Live Screen Preview card -->
        <section class="info-card preview-card">
          <div class="preview-head">
            <h3 class="kicker">{t("vm-screen-preview")}</h3>
            <span class="preview-badge">{installing ? t("vm-state-installing") : t("vm-console-vnc")}</span>
          </div>
          <div class="preview-stage">
            {#if previewReady && previewSrc}
              <img src={previewSrc} alt={t("vm-screen-preview-alt", { name })} />
            {:else}
              <div class="preview-placeholder">
                <Icon name="monitor" size={24} />
                <span>{t("vm-screen-preview-empty")}</span>
              </div>
            {/if}
            <div class="preview-bar">
              <button type="button" class="pv-btn primary" onclick={() => openConsole("vnc")}>
                <Icon name="monitor" size={13} />{t("vm-console-vnc")}
              </button>
              <button type="button" class="pv-btn" onclick={() => openConsole("serial")}>
                <Icon name="scroll-text" size={13} />{t("vm-console-serial")}
              </button>
            </div>
          </div>
        </section>
      {/if}

      <!-- Compact Network & Protection card -->
      <section class="info-card">
        <h3 class="kicker">{t("vm-card-network")}</h3>
        <div class="kv-list">
          <div class="kv-row">
            <span class="kv-key"><Icon name="network" size={14} />{t("vm-ip-address")}</span>
            <span class="kv-val ip-val">
              {#if ip}
                <span class="mono-val">{ip}</span>
                <button type="button" class="copy-btn" onclick={() => copyIp(ip)}>
                  <Icon name={copiedIp ? "check" : "copy"} size={12} />
                  <span>{copiedIp ? t("vm-copied") : t("vm-copy")}</span>
                </button>
              {:else}
                <span class="kv-sub">{t("vm-no-address")}</span>
              {/if}
            </span>
          </div>

          <div class="kv-row">
            <span class="kv-key"><Icon name="globe" size={14} />{t("vm-hw-network")}</span>
            <span class="kv-val">
              <strong>{netSummary}</strong>
              {#if details.config.networks[0]}
                <span class="kv-sub">{details.config.networks[0].model}</span>
              {/if}
            </span>
          </div>

          <div class="kv-row">
            <span class="kv-key"><Icon name="usb" size={14} />{t("vm-card-passthrough")}</span>
            <button type="button" class="kv-link" onclick={() => (tab = "hardware")}>
              {#if passthroughNames.length}
                <span class="pt-summary">{passthroughNames.slice(0, 2).join(", ")}{passthroughNames.length > 2 ? ` +${passthroughNames.length - 2}` : ""}</span>
              {:else}
                <span class="kv-sub">{t("vm-none-short")}</span>
              {/if}
              <Icon name="chevron-right" size={14} />
            </button>
          </div>

          <div class="kv-row">
            <span class="kv-key"><Icon name="camera" size={14} />{t("vm-card-protection")}</span>
            <button type="button" class="kv-link" onclick={() => (tab = "snapshots")}>
              <span>{t("vm-snap-backup-count", { snapshots: details.snapshots.length, backups: details.backups.length })}</span>
              <Icon name="chevron-right" size={14} />
            </button>
          </div>
        </div>
      </section>

      <!-- Compact Compute & Storage card -->
      <section class="info-card" class:span-full={details.state === "running"}>
        <h3 class="kicker">{t("vm-card-compute")}</h3>
        <div class="kv-list" class:two-col={details.state === "running"}>
          <div class="kv-row">
            <span class="kv-key"><Icon name="cpu" size={14} />{t("vm-stat-cpu")}</span>
            <span class="kv-val">
              <strong>{vcpuTotal} vCPU</strong>
              <span class="kv-sub">{details.config.cpu.sockets}×{details.config.cpu.cores}×{details.config.cpu.threads}{details.config.cpu.pinning.length ? ` · ${t("vm-pinned-short", { count: details.config.cpu.pinning.length })}` : ""}</span>
            </span>
          </div>

          <div class="kv-row">
            <span class="kv-key"><Icon name="memory-stick" size={14} />{t("vm-stat-memory")}</span>
            <span class="kv-val">
              <strong>{binaryBytes(details.config.memory.maxBytes)}</strong>
              <span class="kv-sub">
                {details.config.memory.hugepages
                  ? t("vm-hw-hugepages")
                  : details.config.memory.balloon
                    ? t("vm-stat-balloon-on")
                    : t("vm-stat-balloon-fixed")}
              </span>
            </span>
          </div>

          <div class="kv-row">
            <span class="kv-key"><Icon name="hard-drive" size={14} />{t("vm-card-storage")}</span>
            <span class="kv-val">
              <strong>{usedDiskBytes > 0 ? `${binaryBytes(usedDiskBytes)} / ${binaryBytes(totalDiskBytes)}` : binaryBytes(totalDiskBytes)}</strong>
              <span class="kv-sub">{homeLabel(homes, details.config.pool)}</span>
            </span>
          </div>

          <div class="kv-row">
            <span class="kv-key"><Icon name="shield" size={14} />{t("vm-firmware")}</span>
            <span class="kv-val">
              <strong>{t(`vm-firmware-${details.config.firmware}`)}</strong>
              {#if details.config.tpm}<span class="kv-sub">TPM 2.0</span>{/if}
            </span>
          </div>

          {#if details.uptimeSeconds !== undefined}
            <div class="kv-row">
              <span class="kv-key"><Icon name="clock" size={14} />{t("vm-uptime")}</span>
              <span class="kv-val">
                <strong>{formatUptime(details.uptimeSeconds)}</strong>
              </span>
            </div>
          {/if}
        </div>
      </section>
    </div>
  {:else if tab === "console"}
    {#key `${details.state}:${consoleTransport}`}
      {#await import("../../lib/vms/Console.svelte")}
        <p class="loading" role="status">{t("loading")}</p>
      {:then { default: Console }}
        <Console {name} running={details.state === "running"} initialTransport={consoleTransport} />
      {:catch}
        <LoadError />
      {/await}
    {/key}
  {:else if tab === "hardware"}
    <Hardware {details} {host} {library} onchanged={changed} />
  {:else if tab === "snapshots"}
    <Snapshots {details} onchanged={changed} oncloned={onopen} {cloneRequest} />
  {:else if tab === "backups"}
    <Backups {details} {host} {jobs} onchanged={changed} />
  {:else if tab === "logs"}
    <div class="logs-bar">
      <div>
        <h3>{t("vm-logs-title")}</h3>
        <p class="vm-hint">{t("vm-logs-hint")}</p>
      </div>
      <div class="logs-actions">
        <Button icon="refresh-cw" onclick={loadLogs}>{t("vm-logs-refresh")}</Button>
        <Button variant="ghost" onclick={() => (tab = "overview")}>{t("vm-tab-overview")}</Button>
      </div>
    </div>
    <pre class="vm-pre">{logs}</pre>
  {:else if tab === "settings"}
    <VmSettings {details} onchanged={changed} ondeleted={() => { onchanged(); ondeleted?.(); }} />
  {/if}
{/if}

<Dialog bind:open={forceOffOpen} title={t("vm-force-off-title", { name })}>
  <p class="dlg-text">{t("vm-force-off-body")}</p>
  {#snippet actions()}
    <Button autofocus onclick={() => (forceOffOpen = false)}>{t("cancel")}</Button>
    <Button variant="destructive" onclick={() => runPower("force-off")}>{t("vm-action-force-off")}</Button>
  {/snippet}
</Dialog>

<style>
  .mobile-back {
    display: none;
    align-items: center;
    gap: var(--enz-space-2);
    align-self: flex-start;
    padding: 4px 10px 4px 4px;
    border: 0;
    border-radius: var(--enz-radius-full);
    background: transparent;
    color: var(--enz-accent);
    font: inherit;
    font-weight: var(--enz-weight-medium);
    cursor: pointer;
  }
  .mobile-back:hover {
    background: var(--enz-overlay-hover);
  }
  @media (max-width: 820px) {
    .mobile-back {
      display: inline-flex;
    }
  }

  .insp-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--enz-space-6);
    flex-wrap: wrap;
  }
  .insp-id {
    display: flex;
    align-items: center;
    gap: var(--enz-space-5);
    min-width: 0;
  }
  .insp-title-block {
    display: flex;
    flex-direction: column;
    min-width: 0;
  }
  .insp-title-row {
    display: flex;
    align-items: center;
    gap: var(--enz-space-3);
    flex-wrap: wrap;
  }
  h2 {
    margin: 0;
    font-size: var(--enz-text-large-title);
    font-weight: var(--enz-weight-extrabold);
    letter-spacing: -0.02em;
    overflow-wrap: anywhere;
  }
  .state-dot {
    width: 9px;
    height: 9px;
    border-radius: var(--enz-radius-full);
    flex: none;
    background: var(--enz-text-subtle);
  }
  .state-dot.running {
    background: var(--enz-success);
  }
  .state-dot.paused,
  .state-dot.installing {
    background: var(--enz-warning);
  }
  .state-dot.shuttingDown {
    background: var(--enz-accent);
  }
  .state-dot.crashed,
  .state-dot.unavailable {
    background: var(--enz-error);
  }
  .state-text {
    font-size: var(--enz-text-footnote);
    font-weight: var(--enz-weight-medium);
    color: var(--enz-text-muted);
  }
  .head-badges {
    display: inline-flex;
    align-items: center;
    gap: 5px;
  }

  .insp-actions {
    display: flex;
    align-items: center;
    gap: var(--enz-space-3);
    flex-wrap: wrap;
  }
  .more-wrap {
    position: relative;
  }
  .more-btn {
    display: inline-grid;
    place-items: center;
    width: var(--enz-control-height);
    height: var(--enz-control-height);
    border: 1px solid var(--enz-border-strong);
    border-radius: var(--enz-radius-full);
    background: var(--enz-button-bg);
    color: var(--enz-text);
    cursor: pointer;
  }
  .more-btn:hover {
    background: var(--enz-button-hover-bg);
  }
  .more-menu {
    position: absolute;
    top: calc(100% + 6px);
    right: 0;
    z-index: 30;
    min-width: 164px;
    padding: var(--enz-space-2);
    border: 1px solid var(--enz-border);
    border-radius: var(--enz-shape-popover);
    background: var(--enz-surface-elevated);
    box-shadow: var(--enz-elevation-3);
    display: flex;
    flex-direction: column;
    gap: 2px;
  }
  .more-menu button {
    display: flex;
    align-items: center;
    gap: var(--enz-space-3);
    padding: 7px 10px;
    border: 0;
    border-radius: var(--enz-shape-row);
    background: transparent;
    color: var(--enz-text);
    font: inherit;
    font-size: var(--enz-text-body);
    text-align: start;
    cursor: pointer;
  }
  .more-menu button:hover {
    background: var(--enz-overlay-hover);
  }
  .more-menu button.danger {
    color: var(--enz-destructive);
  }

  .tab-bar {
    display: flex;
    flex-shrink: 0;
    align-items: center;
    gap: var(--enz-space-2);
    border-bottom: 1px solid var(--enz-border);
    overflow-x: auto;
    overflow-y: hidden;
  }
  .tab-btn {
    position: relative;
    padding: var(--enz-space-4) var(--enz-space-5);
    border: 0;
    background: transparent;
    color: var(--enz-text-muted);
    font: inherit;
    font-size: var(--enz-text-body);
    font-weight: var(--enz-weight-medium);
    white-space: nowrap;
    cursor: pointer;
    transition: color var(--enz-motion-fast) ease;
  }
  .tab-btn:hover {
    color: var(--enz-text);
  }
  .tab-btn.active {
    color: var(--enz-accent);
    font-weight: var(--enz-weight-semibold);
  }
  .tab-btn.active::after {
    content: "";
    position: absolute;
    left: var(--enz-space-4);
    right: var(--enz-space-4);
    bottom: 0;
    height: 2px;
    border-radius: 2px 2px 0 0;
    background: var(--enz-accent);
  }
  .tabs-narrow {
    display: none;
  }
  @media (max-width: 600px) {
    .tab-bar.wide {
      display: none;
    }
    .tabs-narrow {
      display: block;
    }
  }

  .sec-block {
    display: flex;
    flex-direction: column;
    gap: var(--enz-space-4);
  }
  .kicker {
    margin: 0;
    font-size: var(--enz-text-label);
    font-weight: var(--enz-weight-bold);
    text-transform: uppercase;
    letter-spacing: 0.04em;
    color: var(--enz-text-muted);
  }

  .stopped-banner {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--enz-space-5);
    padding: var(--enz-space-6) var(--enz-space-8);
    border-radius: 12px;
    background: var(--enz-surface);
    border: 1px solid var(--enz-border);
    flex-wrap: wrap;
  }
  .stopped-copy {
    display: inline-flex;
    align-items: center;
    gap: var(--enz-space-3);
    color: var(--enz-text-muted);
    font-size: var(--enz-text-body);
  }

  .overview-grid {
    display: grid;
    grid-template-columns: repeat(2, minmax(0, 1fr));
    gap: var(--enz-space-6);
  }
  .info-card {
    background: var(--enz-surface);
    border: 1px solid var(--enz-border);
    border-radius: 14px;
    padding: var(--enz-space-7) var(--enz-space-8);
    display: flex;
    flex-direction: column;
    gap: var(--enz-space-4);
    min-width: 0;
  }
  .info-card.span-full {
    grid-column: 1 / -1;
  }
  .preview-card {
    gap: var(--enz-space-4);
  }
  .preview-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--enz-space-3);
  }
  .preview-badge {
    padding: 2px 8px;
    border-radius: var(--enz-radius-full);
    background: var(--enz-success-soft);
    color: var(--enz-tone-success-fg);
    font-size: var(--enz-text-label);
    font-weight: var(--enz-weight-semibold);
  }
  .preview-stage {
    position: relative;
    aspect-ratio: 16 / 10;
    border-radius: 10px;
    overflow: hidden;
    background: #111114;
    border: 1px solid color-mix(in srgb, var(--enz-border) 70%, transparent);
  }
  .preview-stage img {
    display: block;
    width: 100%;
    height: 100%;
    object-fit: cover;
  }
  .preview-placeholder {
    position: absolute;
    inset: 0;
    display: flex;
    flex-direction: column;
    align-items: center;
    justify-content: center;
    gap: var(--enz-space-2);
    color: #9e9ea6;
    font-size: var(--enz-text-footnote);
  }
  .preview-bar {
    position: absolute;
    right: 10px;
    bottom: 10px;
    display: flex;
    gap: 6px;
  }
  .pv-btn {
    display: inline-flex;
    align-items: center;
    gap: 5px;
    height: 28px;
    padding: 0 11px;
    border: 1px solid rgb(255 255 255 / 0.22);
    border-radius: var(--enz-radius-full);
    background: rgb(20 20 24 / 0.82);
    color: #f4f4f6;
    font: inherit;
    font-size: var(--enz-text-label);
    font-weight: var(--enz-weight-semibold);
    cursor: pointer;
    backdrop-filter: blur(6px);
  }
  .pv-btn:hover {
    background: rgb(36 36 42 / 0.92);
  }
  .pv-btn.primary {
    background: var(--enz-accent-filled);
    border-color: transparent;
    color: var(--enz-accent-filled-ink);
  }
  .pv-btn.primary:hover {
    background: var(--enz-accent-filled-hover);
  }
  .kv-list {
    display: flex;
    flex-direction: column;
  }
  .kv-list.two-col {
    display: grid;
    grid-template-columns: repeat(2, minmax(0, 1fr));
    column-gap: var(--enz-space-10);
  }
  .kv-list.two-col .kv-row {
    border-top: 1px solid color-mix(in srgb, var(--enz-border) 65%, transparent);
    padding: var(--enz-space-3) 0;
  }
  .kv-list.two-col .kv-row:nth-child(-n + 2) {
    border-top: 0;
    padding-top: 0;
  }
  .kv-row {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--enz-space-4);
    min-height: 38px;
    padding: var(--enz-space-3) 0;
    border-top: 1px solid color-mix(in srgb, var(--enz-border) 65%, transparent);
  }
  .kv-row:first-child {
    border-top: 0;
    padding-top: 0;
  }
  .kv-row:last-child {
    padding-bottom: 0;
  }
  .kv-key {
    display: inline-flex;
    align-items: center;
    gap: 7px;
    font-size: var(--enz-text-body);
    color: var(--enz-text-muted);
    white-space: nowrap;
    flex: none;
  }
  .kv-val {
    display: inline-flex;
    align-items: center;
    justify-content: flex-end;
    gap: var(--enz-space-3);
    min-width: 0;
    text-align: end;
    font-size: var(--enz-text-body);
    color: var(--enz-text);
    font-variant-numeric: tabular-nums;
  }
  .kv-val strong {
    font-weight: var(--enz-weight-semibold);
    white-space: nowrap;
  }
  .kv-sub {
    font-size: var(--enz-text-label);
    color: var(--enz-text-muted);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .mono-val {
    font-family: var(--enz-font-mono);
    font-size: var(--enz-text-footnote);
    font-weight: var(--enz-weight-medium);
    color: var(--enz-text);
    user-select: all;
  }
  .copy-btn {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    height: 24px;
    padding: 0 9px;
    border: 1px solid var(--enz-border-strong);
    border-radius: var(--enz-radius-full);
    background: var(--enz-button-bg);
    color: var(--enz-text);
    font: inherit;
    font-size: var(--enz-text-label);
    font-weight: var(--enz-weight-medium);
    cursor: pointer;
    flex: none;
  }
  .copy-btn:hover {
    background: var(--enz-button-hover-bg);
  }
  .kv-link {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    padding: 3px 6px;
    margin-inline-end: -6px;
    border: 0;
    border-radius: var(--enz-shape-row);
    background: transparent;
    color: var(--enz-text);
    font: inherit;
    font-size: var(--enz-text-body);
    font-weight: var(--enz-weight-medium);
    cursor: pointer;
    min-width: 0;
  }
  .kv-link:hover {
    background: var(--enz-overlay-hover);
  }
  .pt-summary {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    max-width: 220px;
  }

  .loading {
    color: var(--enz-text-muted);
  }
  .logs-bar {
    display: flex;
    justify-content: space-between;
    align-items: flex-end;
    gap: var(--enz-space-6);
    flex-wrap: wrap;
  }
  .logs-bar h3 {
    margin: 0 0 var(--enz-space-1);
    font-size: var(--enz-text-title3);
    font-weight: var(--enz-weight-semibold);
  }
  .logs-actions {
    display: flex;
    gap: var(--enz-space-3);
  }
  .dlg-text {
    margin: 0;
    color: var(--enz-text);
  }

  @media (max-width: 1080px) {
    .overview-grid {
      grid-template-columns: 1fr;
    }
    .kv-list.two-col {
      grid-template-columns: 1fr;
    }
    .kv-list.two-col .kv-row:nth-child(2) {
      border-top: 1px solid color-mix(in srgb, var(--enz-border) 65%, transparent);
      padding-top: var(--enz-space-3);
    }
  }
</style>
