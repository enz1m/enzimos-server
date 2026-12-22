<script lang="ts">
  // Virtual machines: full-height master-detail workspace with a calm VM list,
  // anchored host headroom, tabbed per-VM inspector, library & templates view,
  // and a single-dialog New VM modal.
  import { onMount, untrack } from "svelte";
  import type { IsoLibrary } from "../../lib/api/generated/IsoLibrary";
  import type { VmHost } from "../../lib/api/generated/VmHost";
  import type { VmsOverview } from "../../lib/api/generated/VmsOverview";
  import { describe } from "../../lib/errors";
  import { binaryBytes } from "../../lib/format";
  import { t } from "../../lib/i18n";
  import ChangeDialog from "../../lib/storage/ChangeDialog.svelte";
  import WorkloadHomes, { homeLabel, type Home } from "../../lib/storage/WorkloadHomes.svelte";
  import { Button, Icon, Meter, Row, SearchField, Section } from "../../lib/ui";
  import CreateVmModal from "../../lib/vms/CreateVmModal.svelte";
  import { sizeLabel, stateLabel } from "../../lib/vms/labels";
  import { source } from "../../lib/vms/source";
  import VmIconBadge from "../../lib/vms/VmIconBadge.svelte";
  import VmOsIcon from "../../lib/vms/VmOsIcon.svelte";
  import {
    canCreateVm,
    computeHostHeadroom,
    filterVms,
    isActiveState,
    isStoppedState,
    primaryAddress,
    vmIconBadges,
    type VmFilter,
  } from "../../lib/vms/vmHelpers";
  import "../../lib/vms/vms.css";
  import Library from "./Library.svelte";
  import VmDetail from "./VmDetail.svelte";

  let {
    open,
    screen,
    onnavigate,
  }: {
    /** A VM to open at once (`vm:NAME` pages). */
    open?: string;
    /** `create`, `library` or a VM tab, for screenshots and deep links. */
    screen?: string;
    onnavigate?: (page: string) => void;
  } = $props();

  const initial = untrack(() => ({ open, screen }));
  const isCreateScreen = initial.screen === "create" || initial.screen?.startsWith("create-");
  const isLibraryScreen = initial.screen === "library";
  const initialTab =
    !isCreateScreen && !isLibraryScreen && initial.screen ? initial.screen : "overview";

  let homes = $state<Home[]>([]);
  let overview = $state<VmsOverview | null>(null);
  let host = $state<VmHost | null>(null);
  let library = $state<IsoLibrary | null>(null);
  let error = $state("");

  let query = $state("");
  let filter = $state<VmFilter>("all");
  let selectedName = $state<string | null>(initial.open ?? null);
  let rightView = $state<"vm" | "library">(isLibraryScreen ? "library" : "vm");
  let mobileDetail = $state(Boolean(initial.open || isLibraryScreen));
  let createOpen = $state(Boolean(isCreateScreen));
  let activeTab = $state(initialTab);

  let importPool = $state("");
  let importOpen = $state(false);

  async function refresh() {
    try {
      [overview, host, library] = await Promise.all([
        source.overview(),
        source.host(),
        source.library(),
      ]);
      error = "";
    } catch (e) {
      error = describe(e);
    }
  }

  async function refreshLibrary() {
    try {
      library = await source.library();
    } catch {
      // The next refresh tries again.
    }
  }

  $effect(() => {
    selectedName = open ?? null;
    if (open) {
      rightView = "vm";
      mobileDetail = true;
    }
  });

  onMount(() => {
    refresh();
    const timer = setInterval(() => {
      if (document.visibilityState === "visible") {
        source
          .overview()
          .then((o) => (overview = o))
          .catch(() => {});
      }
    }, 5000);
    return () => clearInterval(timer);
  });

  const allVms = $derived(overview?.vms.filter((v) => !v.template) ?? []);
  const templates = $derived(overview?.vms.filter((v) => v.template) ?? []);
  const runningCount = $derived(allVms.filter((v) => isActiveState(v.state)).length);
  const installingCount = $derived(allVms.filter((v) => Boolean(v.installing)).length);
  const stoppedCount = $derived(allVms.filter((v) => isStoppedState(v.state)).length);
  const visibleVms = $derived(filterVms(overview?.vms ?? [], query, filter));
  const activeJobs = $derived(
    overview?.jobs.filter((j) => j.state === "running" || j.state === "queued") ?? [],
  );
  const headroom = $derived(overview && host ? computeHostHeadroom(overview.vms, host) : null);

  const selectedVm = $derived(
    overview?.vms.find((v) => v.name === selectedName) ??
      visibleVms[0] ??
      allVms[0] ??
      null,
  );

  const canCreate = $derived(
    canCreateVm(Boolean(overview?.kvm), host?.pools.length ?? 0),
  );
  const needsPool = $derived(Boolean(host && !host.pools.length && !homes.length));

  function selectVm(name: string) {
    selectedName = name;
    rightView = "vm";
    activeTab = "overview";
    mobileDetail = true;
    onnavigate?.(`vm:${name}`);
  }

  function openLibrary() {
    rightView = "library";
    mobileDetail = true;
  }

  function handleListKeydown(event: KeyboardEvent, index: number) {
    if (visibleVms.length === 0) return;
    let next = -1;
    if (event.key === "ArrowDown") next = (index + 1) % visibleVms.length;
    else if (event.key === "ArrowUp") next = (index - 1 + visibleVms.length) % visibleVms.length;
    else if (event.key === "Home") next = 0;
    else if (event.key === "End") next = visibleVms.length - 1;
    if (next < 0) return;
    event.preventDefault();
    selectedName = visibleVms[next].name;
    rightView = "vm";
    onnavigate?.(`vm:${visibleVms[next].name}`);
    const list = (event.currentTarget as HTMLElement).parentElement;
    (list?.children[next] as HTMLElement | undefined)?.focus();
  }
</script>

{#if error && !overview}
  <div class="state-wrap">
    <Section><Row icon="triangle-alert" title={t("vms-unavailable")} subtitle={error} /></Section>
  </div>
{:else if !overview || !host}
  <div class="state-wrap">
    <p class="loading">{t("loading")}</p>
  </div>
{:else}
  <div class="workspace-wrap">
    <div class="homes-bar">
      <WorkloadHomes onchange={(next) => { homes = next; refresh(); }} />
    </div>
    <div class="split" class:mobile-detail={mobileDetail}>
    <!-- ── Left Master List ───────────────────────────────────────── -->
    <aside class="list-pane" aria-label={t("vms-title")}>
      <div class="list-head">
        <h1>{t("vms-title")}</h1>
        <div class="list-actions">
          <button
            type="button"
            class="lib-btn"
            class:active={rightView === "library"}
            title={t("vms-library-tooltip")}
            aria-label={t("vms-library")}
            aria-pressed={rightView === "library"}
            onclick={openLibrary}
          >
            <Icon name="archive" size={15} />
          </button>
          <span title={needsPool ? t("vms-need-pool") : undefined}>
            <Button
              variant="primary"
              icon="plus"
              disabled={!canCreate}
              onclick={() => (createOpen = true)}
            >{t("vms-new")}</Button>
          </span>
        </div>
      </div>

      <div class="list-controls">
        <SearchField bind:value={query} placeholder={t("vms-filter-placeholder")} />
        <div class="filter-pills" role="tablist" aria-label={t("vms-filter-label")}>
          <button
            type="button"
            role="tab"
            aria-selected={filter === "all"}
            class="fpill"
            class:active={filter === "all"}
            onclick={() => (filter = "all")}
          >{t("vms-filter-all", { count: allVms.length })}</button>
          <button
            type="button"
            role="tab"
            aria-selected={filter === "running"}
            class="fpill"
            class:active={filter === "running"}
            onclick={() => (filter = "running")}
          >{t("vms-filter-running", { count: runningCount })}</button>
          {#if installingCount > 0}
            <button
              type="button"
              role="tab"
              aria-selected={filter === "installing"}
              class="fpill"
              class:active={filter === "installing"}
              onclick={() => (filter = "installing")}
            >{t("vms-filter-installing", { count: installingCount })}</button>
          {/if}
          <button
            type="button"
            role="tab"
            aria-selected={filter === "stopped"}
            class="fpill"
            class:active={filter === "stopped"}
            onclick={() => (filter = "stopped")}
          >{t("vms-filter-stopped", { count: stoppedCount })}</button>
        </div>
      </div>

      {#if !overview.kvm}
        <div class="pane-notice">
          <p class="vm-note warning">
            <Icon name="triangle-alert" size={15} />
            <span><strong>{t("vms-no-kvm")}</strong><br />{overview.kvmProblem}</span>
          </p>
        </div>
      {/if}

      {#if activeJobs.length}
        <div class="pane-notice">
          {#each activeJobs as job (job.id)}
            <div class="job-pill">
              <div class="job-top">
                <Icon name="refresh-cw" size={13} />
                <span>{t(`vm-job-${job.kind}`, { vm: job.vm })}</span>
              </div>
              <Meter label={t(`vm-job-${job.kind}`, { vm: job.vm })} value={job.permille} max={1000} />
            </div>
          {/each}
        </div>
      {/if}

      <div class="vm-list" role={visibleVms.length > 0 ? "listbox" : undefined} aria-label={visibleVms.length > 0 ? t("vms-machines-heading") : undefined}>
        {#if visibleVms.length === 0}
          <div class="list-empty">
            <p>{allVms.length === 0 ? t("vms-none") : t("vms-no-matches")}</p>
            {#if allVms.length === 0 && needsPool}
              <p class="list-empty-hint">{t("vms-need-pool")}</p>
              <Button variant="primary" onclick={() => onnavigate?.("pools")}>{t("apps-create-pool")}</Button>
            {/if}
          </div>
        {:else}
          {#each visibleVms as vm, i (vm.name)}
            {@const isSelected = rightView === "vm" && selectedVm?.name === vm.name}
            {@const ip = primaryAddress(vm.addresses)}
            {@const badges = vmIconBadges(vm.passthrough, vm.autostart, {
              installing: vm.installing,
              isoAttached: vm.isoAttached,
            })}
            {@const active = isActiveState(vm.state)}
            <div
              role="option"
              tabindex="0"
              aria-selected={isSelected}
              class="vm-card"
              class:selected={isSelected}
              onclick={() => selectVm(vm.name)}
              onkeydown={(e) => {
                if ((e.target as HTMLElement | null)?.closest("button, a, input")) return;
                if (e.key === "Enter" || e.key === " ") {
                  e.preventDefault();
                  selectVm(vm.name);
                } else {
                  handleListKeydown(e, i);
                }
              }}
            >
              <div class="card-top">
                <VmOsIcon os={vm.os} name={vm.name} description={vm.description} size={34} />
                <div class="card-head-text">
                  <div class="name-row">
                    <span class="item-name">{vm.name}</span>
                    <span class="top-right">
                      {#if badges.length}
                        <span class="card-badges">
                          {#each badges as b (b.id)}
                            <VmIconBadge icon={b.icon} label={t(b.labelKey, b.labelVars)} tone={b.tone} align="end" />
                          {/each}
                        </span>
                      {/if}
                      <span
                        class="status-dot {vm.installing ? 'installing' : vm.state}"
                        role="img"
                        aria-label={vm.installing ? t("vm-state-installing") : stateLabel(vm.state)}
                        title={vm.installing ? t("vm-state-installing") : stateLabel(vm.state)}
                      ></span>
                    </span>
                  </div>
                  <div class="spec-row">
                    <span class="spec-item">
                      <Icon name="cpu" size={12} />
                      {active && vm.cpuPercent !== undefined ? `${vm.cpuPercent.toFixed(1)}%` : `${vm.vcpus} vCPU`}
                    </span>
                    <span class="spec-item">
                      <Icon name="memory-stick" size={12} />
                      {active && vm.memoryUsedBytes !== undefined
                        ? `${binaryBytes(vm.memoryUsedBytes)} / ${binaryBytes(vm.memoryBytes)}`
                        : binaryBytes(vm.memoryBytes)}
                    </span>
                    {#if ip}
                      <span class="spec-item spec-ip"><Icon name="network" size={12} /><span>{ip}</span></span>
                    {:else}
                      <span class="spec-item"><Icon name="hard-drive" size={12} />{homeLabel(homes, vm.pool)}</span>
                    {/if}
                  </div>
                </div>
              </div>
            </div>
          {/each}
        {/if}
      </div>

      {#if headroom}
        <div class="headroom-wrap">
          <div class="headroom-card">
            <div class="hr-row">
              <span class="hr-label">{t("vms-host-vcpus")}</span>
              <strong class="hr-val">{headroom.activeVcpus} / {headroom.totalThreads}</strong>
            </div>
            <div class="hr-track"><div class="hr-fill cpu" style="width:{headroom.vcpuPercent}%"></div></div>
            <div class="hr-row ram">
              <span class="hr-label">{t("vms-host-ram")}</span>
              <strong class="hr-val">{binaryBytes(headroom.allocatedRamBytes)} / {binaryBytes(headroom.totalRamBytes)}</strong>
            </div>
            <div class="hr-track"><div class="hr-fill ram" style="width:{headroom.ramPercent}%"></div></div>
          </div>
        </div>
      {/if}
    </aside>

    <!-- ── Right Inspector Pane ───────────────────────────────────── -->
    <main class="inspector">
      {#each overview.foreign as found (found.pool)}
        <Section>
          <Row
            icon="hard-drive-download"
            title={t("vms-foreign-title", { pool: found.pool, count: found.vms.length })}
            subtitle={t("vms-foreign-hint", { vms: found.vms.join(", ") || "—", reason: found.reason })}
          >
            {#snippet aside()}
              <Button onclick={() => { importPool = found.pool; importOpen = true; }}>
                {t("vms-foreign-import")}
              </Button>
            {/snippet}
          </Row>
        </Section>
      {/each}

      {#if rightView === "library"}
        <button type="button" class="mobile-back" onclick={() => (mobileDetail = false)}>
          <Icon name="chevron-left" size={16} />
          <span>{t("vms-title")}</span>
        </button>
        <header class="lib-head">
          <h2>{t("vms-library-heading")}</h2>
          <Button variant="primary" icon="plus" disabled={!canCreate} onclick={() => (createOpen = true)}>
            {t("vms-new")}
          </Button>
        </header>
        <Library {library} pools={host.pools} {homes} onchanged={refreshLibrary} />
        {#if templates.length}
          <Section title={t("vms-templates")} description={t("vms-templates-hint")}>
            {#each templates as tpl (tpl.name)}
              <Row
                icon="layers"
                title={tpl.name}
                subtitle={[t(`vm-os-${tpl.os}`), sizeLabel(tpl.vcpus, tpl.memoryBytes), binaryBytes(tpl.diskBytes)].join(" · ")}
                onclick={() => selectVm(tpl.name)}
              />
            {/each}
          </Section>
        {/if}
      {:else if selectedVm}
        {#key selectedVm.name}
          <VmDetail {homes}
            name={selectedVm.name}
            tab={activeTab}
            {host}
            {library}
            jobs={overview.jobs}
            onback={() => (mobileDetail = false)}
            ondeleted={() => { mobileDetail = false; onnavigate?.("vms"); }}
            onopen={(nextName) => selectVm(nextName)}
            onchanged={refresh}
          />
        {/key}
      {:else}
        <div class="empty-card">
          <div class="empty-icon"><Icon name="monitor" size={24} /></div>
          <h2>{t("vms-none")}</h2>
          <p>{host.pools.length ? t("vms-none-hint") : homes.length ? t("workload-paused") : t("vms-need-pool")}</p>
          <div class="empty-actions">
            {#if needsPool}
              <Button variant="primary" size="lg" onclick={() => onnavigate?.("pools")}>
                {t("apps-create-pool")}
              </Button>
            {:else}
              <Button variant="primary" size="lg" icon="plus" disabled={!canCreate} onclick={() => (createOpen = true)}>
                {t("vms-new")}
              </Button>
            {/if}
            <Button size="lg" icon="archive" onclick={openLibrary}>{t("vms-library")}</Button>
          </div>
        </div>
      {/if}
    </main>
    </div>
  </div>

  <CreateVmModal
    bind:open={createOpen}
    {homes}
    {host}
    {library}
    taken={overview.vms.map((v) => v.name)}
    {templates}
    initialMode={initial.screen === "create-advanced" ? "import" : "iso"}
    initialAdvanced={initial.screen === "create-advanced"}
    oncreated={(name) => {
      refresh();
      selectVm(name);
    }}
    onlibrary={openLibrary}
  />
{/if}

<ChangeDialog
  bind:open={importOpen}
  title={t("vms-foreign-import-title", { pool: importPool })}
  confirm={t("vms-foreign-import")}
  done={t("vms-foreign-imported")}
  request={() => ({ operation: "vm-import", params: { pool: importPool } })}
  ondone={() => refresh()}
/>

<style>
  .state-wrap {
    padding: var(--enz-space-10);
  }
  .loading {
    color: var(--enz-text-muted);
  }

  /* ── Split Master-Detail Workspace ────────────────────────────────── */
  .workspace-wrap {
    display: flex;
    flex-direction: column;
    flex: 1;
    min-width: 0;
    max-width: 100%;
    min-height: 0;
    height: 100%;
  }
  .homes-bar:empty {
    display: none;
  }
  .homes-bar:not(:empty) {
    padding: var(--enz-space-5) var(--enz-space-7) 0;
    flex: none;
  }
  .split {
    display: grid;
    grid-template-columns: 348px minmax(0, 1fr);
    flex: 1;
    min-height: 0;
  }

  .list-pane {
    display: flex;
    flex-direction: column;
    min-width: 0;
    max-width: 100%;
    min-height: 0;
    border-right: 1px solid var(--enz-border);
    background: var(--enz-background);
  }

  .list-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--enz-space-4);
    padding: var(--enz-space-8) var(--enz-space-7) var(--enz-space-5);
    flex: none;
  }
  .list-head h1 {
    margin: 0;
    font-size: var(--enz-text-title);
    font-weight: var(--enz-weight-extrabold);
    letter-spacing: -0.02em;
  }
  .list-actions {
    display: flex;
    align-items: center;
    gap: var(--enz-space-2);
    flex: none;
  }
  .lib-btn {
    display: inline-grid;
    place-items: center;
    width: var(--enz-control-height);
    height: var(--enz-control-height);
    border: 1px solid var(--enz-border-strong);
    border-radius: var(--enz-radius-full);
    background: var(--enz-button-bg);
    color: var(--enz-text-muted);
    cursor: pointer;
    transition:
      background var(--enz-motion-fast) ease,
      color var(--enz-motion-fast) ease,
      border-color var(--enz-motion-fast) ease;
  }
  .lib-btn:hover {
    background: var(--enz-button-hover-bg);
    color: var(--enz-text);
  }
  .lib-btn.active {
    background: var(--enz-accent-soft);
    border-color: color-mix(in srgb, var(--enz-accent) 45%, transparent);
    color: var(--enz-accent-ink-on-soft);
  }
  .lib-btn:focus-visible {
    outline: var(--enz-stroke-focus-ring) solid var(--enz-focus-ring);
  }

  .list-controls {
    display: flex;
    flex-direction: column;
    gap: var(--enz-space-4);
    padding: 0 var(--enz-space-7) var(--enz-space-5);
    flex: none;
  }

  .filter-pills {
    display: flex;
    align-items: center;
    gap: 4px;
    flex-wrap: wrap;
  }
  .fpill {
    padding: 4px 10px;
    border: 0;
    border-radius: var(--enz-radius-full);
    background: transparent;
    color: var(--enz-text-muted);
    font: inherit;
    font-size: var(--enz-text-label);
    font-weight: var(--enz-weight-medium);
    cursor: pointer;
    transition:
      background var(--enz-motion-fast) ease,
      color var(--enz-motion-fast) ease;
  }
  .fpill:hover {
    background: var(--enz-overlay-hover);
    color: var(--enz-text);
  }
  .fpill.active {
    background: var(--enz-accent-soft);
    color: var(--enz-accent-ink-on-soft);
    font-weight: var(--enz-weight-semibold);
  }

  .pane-notice {
    padding: 0 var(--enz-space-7) var(--enz-space-4);
    display: flex;
    flex-direction: column;
    gap: var(--enz-space-3);
    flex: none;
  }
  .job-pill {
    padding: var(--enz-space-4) var(--enz-space-5);
    border-radius: 10px;
    background: var(--enz-surface);
    border: 1px solid var(--enz-border);
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .job-top {
    display: flex;
    align-items: center;
    gap: 6px;
    font-size: var(--enz-text-label);
    font-weight: var(--enz-weight-medium);
    color: var(--enz-text);
  }

  .vm-list {
    flex: 1;
    min-height: 0;
    overflow-y: auto;
    padding: var(--enz-space-1) var(--enz-space-7) var(--enz-space-6);
    display: flex;
    flex-direction: column;
    gap: var(--enz-space-4);
  }

  .list-empty {
    padding: var(--enz-space-9) var(--enz-space-4);
    text-align: center;
    color: var(--enz-text-muted);
    font-size: var(--enz-text-footnote);
  }

  .vm-card {
    background: var(--enz-surface);
    border: 1px solid var(--enz-border);
    border-radius: 12px;
    padding: var(--enz-space-5) var(--enz-space-6);
    cursor: pointer;
    transition:
      border-color var(--enz-motion-fast) ease,
      background var(--enz-motion-fast) ease,
      box-shadow var(--enz-motion-fast) ease;
  }
  .vm-card:hover {
    border-color: var(--enz-border-strong);
  }
  .vm-card.selected {
    border-color: var(--enz-accent);
    box-shadow: 0 0 0 1px color-mix(in srgb, var(--enz-accent) 45%, transparent);
  }
  .vm-card:focus-visible {
    outline: var(--enz-stroke-focus-ring) solid var(--enz-focus-ring);
    outline-offset: 1px;
  }

  .card-top {
    display: flex;
    align-items: center;
    gap: var(--enz-space-5);
    min-width: 0;
  }
  .card-head-text {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
    gap: 5px;
  }
  .name-row {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--enz-space-3);
    min-width: 0;
  }
  .item-name {
    font-size: 13.5px;
    font-weight: var(--enz-weight-semibold);
    color: var(--enz-text);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .top-right {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    flex: none;
  }
  .card-badges {
    display: inline-flex;
    align-items: center;
    gap: 4px;
  }
  .status-dot {
    width: 8px;
    height: 8px;
    border-radius: var(--enz-radius-full);
    flex: none;
    background: var(--enz-text-subtle);
  }
  .status-dot.running {
    background: var(--enz-success);
  }
  .status-dot.paused,
  .status-dot.installing {
    background: var(--enz-warning);
  }
  .status-dot.shuttingDown {
    background: var(--enz-accent);
  }
  .status-dot.crashed,
  .status-dot.unavailable {
    background: var(--enz-error);
  }

  .spec-row {
    display: flex;
    align-items: center;
    gap: var(--enz-space-4);
    font-size: var(--enz-text-label);
    color: var(--enz-text-muted);
    font-variant-numeric: tabular-nums;
    min-width: 0;
  }
  .spec-item {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    white-space: nowrap;
    flex: none;
  }
  .spec-ip {
    flex: 1;
    min-width: 0;
  }
  .spec-ip span {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  /* ── Anchored Host Headroom Footer ────────────────────────────────── */
  .headroom-wrap {
    padding: var(--enz-space-4) var(--enz-space-7) var(--enz-space-7);
    flex: none;
  }
  .headroom-card {
    background: var(--enz-surface);
    border: 1px solid var(--enz-border);
    border-radius: 12px;
    padding: var(--enz-space-5) var(--enz-space-6);
    display: flex;
    flex-direction: column;
    gap: 5px;
  }
  .hr-row {
    display: flex;
    align-items: baseline;
    justify-content: space-between;
    gap: var(--enz-space-3);
    font-size: var(--enz-text-label);
    font-variant-numeric: tabular-nums;
  }
  .hr-row.ram {
    margin-top: 4px;
  }
  .hr-label {
    color: var(--enz-text-muted);
  }
  .hr-val {
    color: var(--enz-text);
    font-weight: var(--enz-weight-semibold);
  }
  .hr-track {
    height: 4px;
    border-radius: var(--enz-radius-full);
    background: var(--enz-meter-track);
    overflow: hidden;
  }
  .hr-fill {
    height: 100%;
    border-radius: var(--enz-radius-full);
  }
  .hr-fill.cpu {
    background: var(--enz-accent);
  }
  .hr-fill.ram {
    background: #7c3aed;
  }

  /* ── Right Inspector Pane ─────────────────────────────────────────── */
  .inspector {
    flex: 1;
    min-width: 0;
    overflow-y: auto;
    padding: var(--enz-space-9) var(--enz-space-11) var(--enz-space-12);
    display: flex;
    flex-direction: column;
    gap: var(--enz-space-7);
    background: var(--enz-background);
  }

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

  .lib-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--enz-space-5);
    flex-wrap: wrap;
  }
  .lib-head h2 {
    margin: 0;
    font-size: var(--enz-text-large-title);
    font-weight: var(--enz-weight-extrabold);
    letter-spacing: -0.02em;
  }

  .empty-card {
    margin: auto;
    max-width: 440px;
    background: var(--enz-surface);
    border: 1px solid var(--enz-border);
    border-radius: 16px;
    padding: var(--enz-space-11) var(--enz-space-10);
    text-align: center;
    display: flex;
    flex-direction: column;
    align-items: center;
    gap: var(--enz-space-4);
  }
  .empty-icon {
    width: 48px;
    height: 48px;
    border-radius: 14px;
    background: var(--enz-accent-soft);
    color: var(--enz-accent-ink-on-soft);
    display: grid;
    place-items: center;
  }
  .empty-card h2 {
    margin: 0;
    font-size: var(--enz-text-title3);
    font-weight: var(--enz-weight-bold);
  }
  .empty-card p {
    margin: 0;
    color: var(--enz-text-muted);
    font-size: var(--enz-text-body);
  }
  .empty-actions {
    display: flex;
    gap: var(--enz-space-3);
    margin-top: var(--enz-space-3);
    flex-wrap: wrap;
    justify-content: center;
  }

  @media (max-width: 1080px) {
    .split {
      grid-template-columns: 308px minmax(0, 1fr);
    }
    .inspector {
      padding: var(--enz-space-8);
    }
  }

  @media (max-width: 820px) {
    .split {
      grid-template-columns: minmax(0, 1fr);
    }
    .list-head {
      flex-wrap: wrap;
      padding: var(--enz-space-6) var(--enz-space-5) var(--enz-space-4);
    }
    .list-controls,
    .pane-notice {
      padding-left: var(--enz-space-5);
      padding-right: var(--enz-space-5);
    }
    .list-pane :global(.vm-card),
    .list-pane :global(.host-resources) {
      min-width: 0;
      max-width: 100%;
    }
    .split:not(.mobile-detail) .inspector {
      display: none;
    }
    .split.mobile-detail .list-pane {
      display: none;
    }
    .list-pane {
      border-right: 0;
    }
    .mobile-back {
      display: inline-flex;
    }
    .inspector {
      padding: var(--enz-space-6) var(--enz-space-6) var(--enz-space-12);
    }
  }
</style>
