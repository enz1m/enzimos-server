<script lang="ts">
  import ContainerTools from "./ContainerTools.svelte";
  import { usage, totals } from "./usage";
  import WorkloadHomes, {type Home} from "../../lib/storage/WorkloadHomes.svelte";
  let homes = $state<Home[]>([]);
  import Backups from "./Backups.svelte";
  import type { Stack } from "./import";
  let recovered = $state<{ stack: Stack; secrets: Record<string, Record<string,string>> }>();
  import CustomApps from "./CustomApps.svelte";
  import { untrack } from "svelte";
  import { api, screenshotUrl } from "../../lib/api/client";
  import type { AppDetails } from "../../lib/api/generated/AppDetails";
  import type { AppsOverview } from "../../lib/api/generated/AppsOverview";
  import type { CatalogueApp } from "../../lib/api/generated/CatalogueApp";
  import type { InstalledApp } from "../../lib/api/generated/InstalledApp";
  import type { StorageOverview } from "../../lib/api/generated/StorageOverview";
  import AppTile from "../../lib/apps/AppTile.svelte";
  import { describeExpansion, describePermissions } from "../../lib/apps/permissions";
  import { describe } from "../../lib/errors";
  import { t } from "../../lib/i18n";
  import ChangeDialog from "../../lib/storage/ChangeDialog.svelte";
  import { Badge, Button, Dialog, PageHeader, Row, SearchField, Section, Segmented, SelectField, Switch, TextField } from "../../lib/ui";

  let {
    apps,
    storage,
    onchanged,
    loadDetails = api.appDetails,
    loadLogs = api.appLogs,
    loadRestore = api.restoreStatus,
    showRestoreFailure,
    show,
    manageId,
    onnavigate,
  }: {
    apps: AppsOverview;
    storage: StorageOverview;
    onchanged: (refresh?: boolean) => void;
    loadDetails?: (id: string) => Promise<AppDetails>;
    loadLogs?: (id: string) => Promise<{ logs: string }>;
    /** Opens this catalogue app's details at once (screenshots). */
    show?: string;
    /** Opens this installed app's dialog at once (screenshots). */
    manageId?: string;
    /** Goes to another page, such as Pools. */
    onnavigate?: (page: string) => void;
    loadRestore?: () => Promise<{ phase: string; apps: Record<string, string> } | null>;
    /** Opens this restored app's failure at once (screenshots). */
    showRestoreFailure?: string;
  } = $props();

  const targets = $derived([
    ...homes.filter(h => h.active).map(h => ({name:h.name, label:h.label})),
    ...storage.pools.filter(p => p.kind !== "array").map(p => ({name:p.name, label:p.name})),
  ]);

  // Apps a restored settings backup is still bringing back, or couldn't.
  let restoring = $state<[string, string][]>([]);
  let restoreTimer: ReturnType<typeof setTimeout> | undefined;
  let restoreStopped = false;
  async function pollRestore() {
    clearTimeout(restoreTimer);
    const status = await loadRestore().catch(() => null);
    if (restoreStopped) return;
    const wasWaiting = restoring.some(([, s]) => s === "queued");
    const first = restoring.length === 0;
    restoring = Object.entries(status?.apps ?? {}).filter(([, s]) => s !== "running");
    if (first && restoring.length) view = "installed";
    const shown = first && showRestoreFailure ? restoring.find(([id, s]) => id === showRestoreFailure && s !== "queued") : undefined;
    if (shown) {
      const name = apps.catalogue.find((a) => a.id === shown[0])?.name ?? shown[0];
      failedApp = { id: shown[0], name, ...failure(shown[1]) };
      failedOpen = true;
    }
    const waiting = restoring.some(([, s]) => s === "queued");
    if (wasWaiting && !waiting) untrack(() => onchanged(true));
    if (waiting) restoreTimer = setTimeout(pollRestore, 10000);
  }
  $effect(() => {
    restoreStopped = false;
    untrack(() => pollRestore());
    return () => {
      restoreStopped = true;
      clearTimeout(restoreTimer);
    };
  });
  const fromCatalogue = (id: string) => apps.catalogue.find((a) => a.id === id);
  // A restored app shows here until it is in the list, also once installed
  // by hand after a failure.
  const coming = $derived(restoring.filter(([id]) => !installedIds.has(id)));
  // `failed: CODE: details`: the code picks a short reason; the details
  // are for whoever looks into it.
  const reasons: Record<string, string> = {
    "command-failed": "download",
    "pool-not-found": "pool",
    policy: "policy",
    "not-found": "gone",
    "port-taken": "port",
    "no-gpu": "gpu",
  };
  function failure(state: string) {
    const rest = state.replace(/^failed: /, "");
    const coded = /^([a-z-]+): ([\s\S]*)$/.exec(rest);
    const code = coded ? coded[1] : "";
    return { reason: t(`apps-restore-why-${reasons[code] ?? "other"}`), details: coded ? coded[2] : rest, pool: code === "pool-not-found" };
  }
  let failedApp = $state<{ id: string; name: string; reason: string; details: string; pool: boolean } | null>(null);
  let failedOpen = $state(false);
  let retryOpen = $state(false);

  // Opens on the installed apps when there are any; chosen once.
  let view = $state(untrack(() => (apps.installed.length ? "installed" : "store")));
  let query = $state("");
  let category = $state("all");
  const installedIds = $derived(new Set(apps.installed.map((a) => a.id)));
  const categoryLabel = (c: string) => t(`apps-category-${c}`);
  const categories = $derived(
    [...new Set(apps.catalogue.flatMap((a) => a.categories))].sort((a, b) => categoryLabel(a).localeCompare(categoryLabel(b))),
  );
  const matches = (a: CatalogueApp) =>
    (category === "all" || a.categories.includes(category)) &&
    (!query.trim() || `${a.name} ${a.summary} ${a.categories.map(categoryLabel).join(" ")}`.toLowerCase().includes(query.trim().toLowerCase()));
  const shown = $derived(apps.catalogue.filter(matches));
  const statusTone = { running: "success", starting: "accent", unhealthy: "error", stopped: "neutral" } as const;

  // Details and install.
  let chosen = $state<CatalogueApp | null>(null);
  let details = $state<AppDetails | null>(null);
  let detailsError = $state("");
  let detailsOpen = $state(false);
  let installOpen = $state(false);
  let pool = $state("");
  let shareChoice = $state<Record<string, string>>({});
  let gpu = $state(false);
  let coral = $state(false);
  let lanAddress = $state("");

  async function openApp(app: CatalogueApp) {
    chosen = app;
    details = null;
    detailsError = "";
    detailsOpen = true;
    try {
      details = await loadDetails(app.id);
    } catch (e) {
      detailsError = describe(e);
    }
  }
  const shareStorage = $derived(details?.permissions.storage.filter((s) => s.kind === "share") ?? []);
  const sharesFor = (access: string) =>
    storage.shares.filter((s) => access === "ro" || !s.readOnly).map((s) => ({ value: s.name, label: s.readOnly ? t("apps-share-read-only", { name: s.name }) : s.name }));
  function startInstall() {
    pool = targets[0]?.name ?? "";
    shareChoice = Object.fromEntries(shareStorage.map((s) => [s.key, sharesFor(s.access)[0]?.value ?? ""]));
    gpu = details?.permissions.gpu === "required" && !!details?.gpuAvailable;
    coral = details?.permissions.coral === "required" && !!details?.coralAvailable;
    lanAddress = "";
    detailsOpen = false;
    installOpen = true;
  }
  function installRequest() {
    if (!chosen || !pool || shareStorage.some((s) => !shareChoice[s.key])) return null;
    const lan = lanAddress.trim();
    return {
      operation: "app-install",
      params: { id: chosen.id, pool, storage: shareChoice, gpu, coral, ...(lan ? { lanAddress: lan } : {}) },
    };
  }

  $effect(() => {
    const app = untrack(() => apps.catalogue.find((a) => a.id === show));
    if (app) untrack(() => openApp(app));
  });

  $effect(() => {
    const app = untrack(() => apps.installed.find((a) => a.id === manageId));
    if (app) untrack(() => manage(app));
  });

  // Installed apps.
  let managed = $state<InstalledApp | null>(null);
  let manageOpen = $state(false);
  let controlOpen = $state(false);
  let action = $state("restart");
  let updateOpen = $state(false);
  let removeOpen = $state(false);
  let keepData = $state(true);
  let logsOpen = $state(false);
  let logs = $state("");
  // Settings of an installed app: its shares and GPU use.
  let configureOpen = $state(false);
  let configureDetails = $state<AppDetails | null>(null);
  let configureShares = $state<Record<string, string>>({});
  let configureCoral=$state(false);
  let configureLan=$state("");
  let configureGpu = $state(false);
  async function startConfigure() {
    if (!managed) return;
    const app = managed;
    manageOpen = false;
    configureDetails = null;
    configureShares = Object.fromEntries(app.storage);
    configureGpu = app.gpu;
    configureCoral=app.coral??false;
    configureLan=app.lanAddress??"";
    configureOpen = true;
    try {
      configureDetails = await loadDetails(app.id);
    } catch (e) {
      configureOpen = false;
      logs = describe(e);
    }
  }
  const configureStorage = $derived(configureDetails?.permissions.storage.filter((s) => s.kind === "share") ?? []);
  function configureRequest() {
    if (!managed || !configureDetails || configureStorage.some((s) => !configureShares[s.key])) return null;
    return { operation: "app-configure", params: { id: managed.id, storage: configureShares, gpu: configureGpu, coral:configureCoral, lanAddress:configureLan.trim() } };
  }
  // A screenshot shown large.
  let viewing = $state<number | null>(null);
  let viewerOpen = $state(false);
  function manage(app: InstalledApp) {
    managed = app;
    manageOpen = true;
  }
  function control(next: string) {
    action = next;
    manageOpen = false;
    controlOpen = true;
  }
  async function showLogs() {
    if (!managed) return;
    logs = t("loading");
    manageOpen = false;
    logsOpen = true;
    try {
      logs = (await loadLogs(managed.id)).logs || t("apps-logs-empty");
    } catch (e) {
      logs = describe(e);
    }
  }
</script>

<PageHeader title={t("apps-title")} description={t("apps-description")}>
  {#snippet actions()}
    <Segmented
      label={t("apps-title")}
      bind:value={view}
      options={[
        { value: "store", label: t("apps-store") },
        { value: "backups", label: t("app-backups") },
        { value: "custom", label: t("ops-custom") },
        { value: "installed", label: t("apps-installed", { count: apps.installed.length }) },
      ]}
    />
  {/snippet}
</PageHeader>


<WorkloadHomes onchange={(next) => homes = next} />
{#key homes.filter(h => h.active).map(h => h.name).join()}
{#if view === "backups"}
  <Backups {homes} catalogue={apps.catalogue} {onnavigate} {onchanged} onreview={(definition) => { recovered = definition; view = "custom"; }} />
{:else if view === "custom"}
  <CustomApps {homes} {recovered} onconsume={() => (recovered = undefined)} />
{:else if view === "store"}
  {#if apps.catalogueProblem}
    <Section><Row icon="triangle-alert" title={t("apps-catalogue-problem")} subtitle={apps.catalogueProblem} /></Section>
  {/if}
  <div class="filters">
    <div class="search"><SearchField bind:value={query} placeholder={t("apps-search")} /></div>
    <div class="chips" role="group" aria-label={t("apps-categories")}>
      {#each ["all", ...categories] as c (c)}
        <button type="button" class="chip" class:on={category === c} aria-pressed={category === c} onclick={() => (category = c)}>
          {c === "all" ? t("apps-category-all") : categoryLabel(c)}
        </button>
      {/each}
    </div>
  </div>
  {#if !targets.length && !homes.length}
    <Section><Row icon="database" title={t("apps-need-pool")} subtitle={t("apps-need-pool-hint")} /></Section>
  {/if}
  <div class="grid">
    {#each shown as app (app.id)}
      <button type="button" class="card" onclick={() => openApp(app)}>
        <AppTile id={app.id} name={app.name} hasIcon={app.hasIcon} size={48} />
        <span class="text">
          <span class="name">{app.name}</span>
          <span class="summary">{app.summary}</span>
          <span class="badges">
            {#if installedIds.has(app.id)}<Badge tone="success">{t("apps-badge-installed")}</Badge>{/if}
            {#if app.permissions.ai}<Badge>{t("apps-badge-ai")}</Badge>{/if}
            {#if app.permissions.gpu === "required"}<Badge>{t("apps-badge-gpu-required")}</Badge>{/if}
            {#each app.categories as c (c)}<span class="category">{categoryLabel(c)}</span>{/each}
          </span>
        </span>
      </button>
    {/each}
  </div>
  {#if shown.length === 0 && apps.catalogue.length > 0}
    <Section><Row icon="search" title={t("apps-no-match")} /></Section>
  {/if}
{:else}
  {#if coming.length}
    <Section title={t("apps-restore-section")}>
    {#each coming as [id, state] (id)}
      {@const known = fromCatalogue(id)}
      {@const name = known?.name ?? id}
      {#if state === "queued"}
        <Row title={name} subtitle={t("apps-restore-queued")} chevron={false}>
          {#snippet leading()}<AppTile {id} {name} hasIcon={known?.hasIcon ?? false} size={32} />{/snippet}
          {#snippet trailing()}<Badge tone="warning">{t("apps-badge-restoring")}</Badge>{/snippet}
        </Row>
      {:else}
        {@const why = failure(state)}
        <Row
          title={name}
          subtitle={t("apps-restore-failed", { reason: why.reason })}
          onclick={() => {
            failedApp = { id, name, ...why };
            failedOpen = true;
          }}
        >
          {#snippet leading()}<AppTile {id} {name} hasIcon={known?.hasIcon ?? false} size={32} />{/snippet}
          {#snippet trailing()}<Badge tone="error">{t("apps-badge-restore-failed")}</Badge>{/snippet}
        </Row>
      {/if}
    {/each}
    </Section>
  {/if}
  <Section>
    {#if apps.installed.length === 0 && coming.length === 0}
      <Row icon="package" title={t("apps-none-installed")} subtitle={t("apps-none-installed-hint")} />
    {/if}
    {#each apps.installed as app (app.id)}
      <Row title={app.name} subtitle={[app.version,totals($usage,app.id)].filter(Boolean).join(" · ")} onclick={() => manage(app)}>
        {#snippet leading()}<AppTile id={app.id} name={app.name} hasIcon={app.hasIcon} size={32} />{/snippet}
        {#snippet trailing()}
          {#if app.update}<Badge tone="accent">{t("apps-badge-update")}</Badge>{/if}
          <Badge tone={statusTone[app.status as keyof typeof statusTone] ?? "neutral"}>{t(`apps-status-${app.status}`)}</Badge>
        {/snippet}
        {#snippet aside()}
          {#if app.webUrl && app.status === "running"}
            {@const url = app.webUrl}
            <Button icon="external-link" onclick={() => window.open(url, "_blank", "noopener,noreferrer")}>{t("apps-open")}</Button>
          {/if}
        {/snippet}
      </Row>
    {/each}
  </Section>
{/if}

<Dialog bind:open={detailsOpen} title={chosen?.name ?? ""} wide>
  {#snippet heading()}
    {#if chosen}
      <div class="head">
        <AppTile id={chosen.id} name={chosen.name} hasIcon={chosen.hasIcon} size={48} />
        <div>
          <h2>{chosen.name}</h2>
          <p class="meta">{chosen.summary} · {t("apps-version", { version: chosen.version })}</p>
        </div>
      </div>
    {/if}
  {/snippet}
  {#if chosen}
    <div class="details">
      {#if detailsError}
        <p class="error" role="alert">{detailsError}</p>
      {:else if details}
        {#if details.screenshots > 0}
          <div class="shots" role="group" aria-label={t("apps-screenshots")}>
            {#each Array.from({ length: details.screenshots }, (_, i) => i) as i (i)}
              <button type="button" class="shot" onclick={() => { viewing = i; viewerOpen = true; }} aria-label={t("apps-screenshot-n", { n: i + 1, name: chosen.name })}>
                <img src={screenshotUrl(chosen.id, i)} alt="" loading="lazy" />
              </button>
            {/each}
          </div>
        {/if}
        <p>{details.description}</p>
        <h3>{t("apps-it-may")}</h3>
        <ul>{#each describePermissions(details.permissions) as line, i (i)}<li>{line}</li>{/each}</ul>
        {#if chosen.manualMigrations}<p class="info">{t("apps-manual-migrations")}</p>{/if}
        <p class="meta"><a href={details.homepage} target="_blank" rel="noopener noreferrer">{t("apps-homepage")}</a> · {t("apps-licence", { licence: chosen.license })}</p>
        {#if !targets.length && !homes.length && !installedIds.has(chosen.id)}<p class="meta">{t("apps-need-pool-hint")}</p>{/if}
      {:else}
        <p class="meta">{t("loading")}</p>
      {/if}
    </div>
  {/if}
  {#snippet actions()}
    <Button onclick={() => (detailsOpen = false)}>{t("close")}</Button>
    {#if chosen && installedIds.has(chosen.id)}
      {@const app = apps.installed.find((a) => a.id === chosen?.id)}
      {#if app}<Button variant="primary" autofocus onclick={() => { detailsOpen = false; manage(app); }}>{t("apps-manage")}</Button>{/if}
    {:else if chosen}
      {#if !targets.length && homes.length}
        <Button onclick={() => { detailsOpen = false; window.scrollTo(0,0); }}>{t("workload-use")}</Button>
      {:else if !targets.length}
        <Button variant="primary" autofocus onclick={() => { detailsOpen = false; onnavigate?.("pools"); }}>{t("apps-create-pool")}</Button>
      {:else}
        <Button variant="primary" autofocus disabled={!details} onclick={startInstall}>{t("apps-install")}</Button>
      {/if}
    {/if}
  {/snippet}
</Dialog>

<ChangeDialog
  bind:open={installOpen}
  title={t("apps-install-title", { name: chosen?.name ?? "" })}
  reviewTitle={t("apps-install-review", { name: chosen?.name ?? "" })}
  confirm={t("apps-install")}
  done={t("apps-installed-toast", { name: chosen?.name ?? "" })}
  request={installRequest}
  ondone={() => onchanged()}
>
  {#snippet form()}
    <div class="form">
      <SelectField label={t("apps-pool")} bind:value={pool} options={targets.map((p) => ({ value: p.name, label: p.label }))} hint={t("apps-pool-hint")} />
      {#each shareStorage as s (s.key)}
        {@const options = sharesFor(s.access)}
        {#if options.length}
          <SelectField label={s.label} bind:value={shareChoice[s.key]} {options} hint={t(s.access === "rw" ? "apps-share-rw" : "apps-share-ro")} />
        {:else}
          <p class="error">{t("apps-share-missing", { label: s.label })}</p>
        {/if}
      {/each}
      {#if details && details.permissions.gpu === "optional"}
        <div class="line">
          <span>{t("apps-gpu")}<span class="hint">{details.gpuAvailable ? t("apps-gpu-hint") : t("apps-gpu-none")}</span></span>
          <Switch label={t("apps-gpu")} bind:checked={gpu} disabled={!details.gpuAvailable} />
        </div>
      {/if}
      {#if details && details.permissions.coral === "optional"}
        <div class="line">
          <span>{t("apps-coral")}<span class="hint">{details.coralAvailable ? t("apps-coral-hint") : t("apps-coral-none")}</span></span>
          <Switch label={t("apps-coral")} bind:checked={coral} disabled={!details.coralAvailable} />
        </div>
      {/if}
      {#if details && details.permissions.macvlan}
        <TextField label={t("apps-macvlan-address")} bind:value={lanAddress} placeholder="192.168.1.50" hint={t("apps-macvlan-hint")} />
      {/if}
    </div>
  {/snippet}
</ChangeDialog>

<Dialog bind:open={manageOpen} title={managed?.name ?? ""}>
  {#if managed}
    <div class="manage">
      <ContainerTools id={managed.id}/>
      <p class="meta">{t("apps-manage-meta", { version: managed.version, dataset: managed.dataset })}</p>
      {#if managed.update}
        <Row icon="download" title={t("apps-update-to", { version: managed.update })} subtitle={t("apps-update-snapshot")}>
          {#snippet trailing()}<Button variant="primary" onclick={() => { manageOpen = false; updateOpen = true; }}>{t("apps-update")}</Button>{/snippet}
        </Row>
        {#if managed.updateExpansions.length}
          <div class="info">
            <span>{t("apps-update-expands")}</span>
            <ul>{#each managed.updateExpansions as x, i (i)}<li>{describeExpansion(x)}</li>{/each}</ul>
          </div>
        {/if}
      {/if}
      <div class="buttons">
        {#if managed.status === "stopped"}
          <Button icon="power" onclick={() => control("start")}>{t("apps-start")}</Button>
        {:else}
          <Button icon="refresh-cw" onclick={() => control("restart")}>{t("apps-restart")}</Button>
          <Button icon="power" onclick={() => control("stop")}>{t("apps-stop")}</Button>
        {/if}
        <Button icon="sliders-horizontal" onclick={startConfigure}>{t("apps-settings")}</Button>
        <Button icon="scroll-text" onclick={showLogs}>{t("apps-logs")}</Button>
        <Button variant="destructive" icon="trash-2" onclick={() => { keepData = true; manageOpen = false; removeOpen = true; }}>{t("apps-remove")}</Button>
      </div>
    </div>
  {/if}
  {#snippet actions()}<Button autofocus onclick={() => (manageOpen = false)}>{t("close")}</Button>{/snippet}
</Dialog>

<Dialog bind:open={failedOpen} title={t("apps-restore-failed-title", { name: failedApp?.name ?? "" })}>
  {#if failedApp}
    <p>{t("apps-restore-failed-because", { name: failedApp.name, reason: failedApp.reason })}</p>
    <p class="hint-line">{t("apps-restore-kept")}{#if failedApp.pool} {t("apps-restore-kept-pool")}{/if}</p>
    <details class="technical">
      <summary>{t("apps-restore-details")}</summary>
      <p>{failedApp.details}</p>
    </details>
  {/if}
  {#snippet actions()}
    <Button onclick={() => (failedOpen = false)}>{t("close")}</Button>
    <Button
      variant="primary"
      autofocus
      onclick={() => {
        failedOpen = false;
        retryOpen = true;
      }}>{t("apps-restore-retry-ask")}</Button
    >
  {/snippet}
</Dialog>
<ChangeDialog
  bind:open={retryOpen}
  title={t("apps-restore-retry-title", { name: failedApp?.name ?? "" })}
  confirm={t("apps-restore-retry")}
  done={t("apps-restore-retry-done", { name: failedApp?.name ?? "" })}
  request={() => (failedApp ? { operation: "app-restore-retry", params: { id: failedApp.id } } : null)}
  ondone={() => {
    pollRestore();
    onchanged(true);
  }}
/>
<ChangeDialog
  bind:open={controlOpen}
  title={t(`apps-${action}-title`, { name: managed?.name ?? "" })}
  confirm={t(`apps-${action}`)}
  done={t(`apps-${action}-done`, { name: managed?.name ?? "" })}
  request={() => (managed ? { operation: "app-control", params: { id: managed.id, action } } : null)}
  ondone={() => onchanged()}
/>
<ChangeDialog
  bind:open={updateOpen}
  title={t("apps-update-title", { name: managed?.name ?? "" })}
  confirm={t("apps-update")}
  confirmFor={(op) => ((op.plan.expansions as unknown[] | undefined)?.length ? t("apps-update-allow") : undefined)}
  done={t("apps-updated", { name: managed?.name ?? "" })}
  request={() => (managed ? { operation: "app-update", params: { id: managed.id, acceptPermissions: managed.updateExpansions.length > 0 } } : null)}
  ondone={() => onchanged(true)}
/>
<ChangeDialog
  bind:open={removeOpen}
  title={t("apps-remove-title", { name: managed?.name ?? "" })}
  confirm={t("apps-remove")}
  destructive
  done={t("apps-removed", { name: managed?.name ?? "" })}
  request={() => (managed ? { operation: "app-remove", params: { id: managed.id, keepData } } : null)}
  ondone={() => onchanged()}
>
  {#snippet form()}
    <div class="line">
      <span>{t("apps-keep-data")}<span class="hint">{t("apps-keep-data-hint", { dataset: managed?.dataset ?? "" })}</span></span>
      <Switch label={t("apps-keep-data")} bind:checked={keepData} />
    </div>
  {/snippet}
</ChangeDialog>

<ChangeDialog
  bind:open={configureOpen}
  title={t("apps-settings-title", { name: managed?.name ?? "" })}
  confirm={t("apps-settings-confirm")}
  done={t("apps-settings-done", { name: managed?.name ?? "" })}
  request={configureRequest}
  ondone={() => onchanged()}
>
  {#snippet form()}
    <div class="form">
      {#if !configureDetails}
        <p class="meta">{t("loading")}</p>
      {:else}
        <p class="meta">{t("apps-settings-hint", { dataset: managed?.dataset ?? "" })}</p>
        {#each configureStorage as s (s.key)}
          {@const options = sharesFor(s.access)}
          <SelectField label={s.label} bind:value={configureShares[s.key]} {options} hint={t(s.access === "rw" ? "apps-share-rw" : "apps-share-ro")} />
        {/each}
        {#if configureDetails.permissions.gpu === "optional"}
          <div class="line">
            <span>{t("apps-gpu")}<span class="hint">{configureDetails.gpuAvailable ? t("apps-gpu-hint") : t("apps-gpu-none")}</span></span>
            <Switch label={t("apps-gpu")} bind:checked={configureGpu} disabled={!configureDetails.gpuAvailable} />
          </div>
        {/if}
        {#if configureDetails.permissions.coral === "optional"}
          <div class="line"><span>{t("apps-coral")}</span><Switch label={t("apps-coral")} bind:checked={configureCoral} disabled={!configureDetails.coralAvailable && !configureCoral} /></div>
        {/if}
        {#if configureDetails.permissions.macvlan}
          <TextField label={t("apps-macvlan-address")} bind:value={configureLan} hint={t("apps-macvlan-hint")} />
        {/if}
        {#if configureStorage.length === 0 && configureDetails.permissions.gpu !== "optional" && configureDetails.permissions.coral !== "optional" && !configureDetails.permissions.macvlan}
          <p class="meta">{t("apps-settings-none")}</p>
        {/if}
      {/if}
    </div>
  {/snippet}
</ChangeDialog>

<Dialog bind:open={viewerOpen} title={t("apps-screenshots")} wide>
  {#if chosen && viewing !== null}
    <img class="large" src={screenshotUrl(chosen.id, viewing)} alt={t("apps-screenshot-n", { n: viewing + 1, name: chosen.name })} />
  {/if}
  {#snippet actions()}
    {#if details && viewing !== null && details.screenshots > 1}
      {@const count = details.screenshots}
      <Button icon="chevron-left" onclick={() => (viewing = ((viewing ?? 0) + count - 1) % count)}>{t("apps-screenshot-previous")}</Button>
      <Button icon="chevron-right" onclick={() => (viewing = ((viewing ?? 0) + 1) % count)}>{t("apps-screenshot-next")}</Button>
    {/if}
    <Button autofocus onclick={() => (viewerOpen = false)}>{t("close")}</Button>
  {/snippet}
</Dialog>

<Dialog bind:open={logsOpen} title={t("apps-logs-title", { name: managed?.name ?? "" })} wide>
  <pre class="logs">{logs}</pre>
  {#snippet actions()}<Button onclick={() => (logsOpen = false)}>{t("close")}</Button>{/snippet}
</Dialog>

{/key}
<style>
  .filters { display: flex; flex-direction: column; gap: var(--enz-space-5); }
  .search { max-width: 420px; }
  .chips { display: flex; flex-wrap: wrap; gap: var(--enz-space-3); }
  .chip {
    height: 30px;
    padding: 0 var(--enz-space-6);
    border: var(--enz-stroke-hairline) solid var(--enz-border);
    border-radius: var(--enz-shape-badge);
    background: var(--enz-surface);
    color: var(--enz-text);
    font: inherit;
    font-size: var(--enz-text-label);
    cursor: pointer;
  }
  .chip:hover { background: var(--enz-surface-hover); }
  .chip.on { border-color: transparent; background: var(--enz-sidebar-selected-bg); color: var(--enz-sidebar-selected-ink); font-weight: var(--enz-weight-semibold); }
  .category { font-size: var(--enz-text-label); color: var(--enz-text-muted); line-height: 20px; }
  .shots { display: flex; gap: var(--enz-space-4); overflow-x: auto; scroll-snap-type: x mandatory; padding-bottom: var(--enz-space-2); }
  .shot { flex: none; padding: 0; border: 0; border-radius: var(--enz-shape-card); overflow: hidden; background: var(--enz-surface-alt); cursor: zoom-in; scroll-snap-align: start; }
  .shot:only-child { flex: 1; }
  .shot img { display: block; height: 220px; width: auto; max-width: 520px; object-fit: cover; }
  .shot:only-child img { width: 100%; max-width: none; height: auto; max-height: 360px; object-fit: contain; }
  .large { display: block; width: 100%; height: auto; max-height: 70vh; object-fit: contain; border-radius: var(--enz-shape-card); }
  .grid { display: grid; grid-template-columns: repeat(auto-fill, minmax(260px, 1fr)); gap: var(--enz-space-6); }
  .card {
    display: flex;
    gap: var(--enz-space-5);
    align-items: flex-start;
    padding: var(--enz-space-6);
    border: 0;
    border-radius: var(--enz-shape-card);
    background: var(--enz-surface);
    color: inherit;
    font: inherit;
    text-align: start;
    cursor: pointer;
  }
  .card:hover { background: var(--enz-surface-hover); }
  .card:focus-visible { outline: var(--enz-stroke-focus-ring) solid var(--enz-focus-ring); }
  .text { display: flex; flex-direction: column; gap: var(--enz-space-2); min-width: 0; }
  .name { font-weight: var(--enz-weight-semibold); }
  .summary { color: var(--enz-text-muted); font-size: var(--enz-text-label); }
  .badges { display: flex; flex-wrap: wrap; gap: var(--enz-space-2); margin-top: var(--enz-space-1); }
  .details { display: flex; flex-direction: column; gap: var(--enz-space-5); color: var(--enz-text); }
  .details p { margin: 0; }
  .head { display: flex; gap: var(--enz-space-5); align-items: center; }
  .head h2 { margin: 0 0 var(--enz-space-1); font-size: var(--enz-text-title3); font-weight: var(--enz-weight-semibold); }
  .head .meta { margin: 0; }
  .meta { color: var(--enz-text-muted); font-size: var(--enz-text-label); }
  h3 { margin: 0; font-size: var(--enz-text-footnote); font-weight: var(--enz-weight-semibold); color: var(--enz-text-muted); }
  ul { margin: 0; padding-inline-start: var(--enz-space-8); display: flex; flex-direction: column; gap: var(--enz-space-2); }
  .info { margin: 0; padding: var(--enz-space-4) var(--enz-space-5); border-radius: var(--enz-shape-row); background: var(--enz-overlay-hover); color: var(--enz-text); }
  .info ul { margin: var(--enz-space-2) 0 0; }
  .details a { color: var(--enz-accent); }
  .form { display: flex; flex-direction: column; gap: var(--enz-space-6); color: var(--enz-text); }
  .line { display: flex; align-items: center; justify-content: space-between; gap: var(--enz-space-6); color: var(--enz-text); }
  .line > span { display: flex; flex-direction: column; gap: var(--enz-space-1); }
  .hint { font-size: var(--enz-text-footnote); color: var(--enz-text-muted); }
  .error { margin: 0; color: var(--enz-error); }
  .hint-line { margin: var(--enz-space-3) 0 0; color: var(--enz-text-muted); }
  .technical { margin-top: var(--enz-space-5); color: var(--enz-text-muted); }
  .technical summary { cursor: pointer; }
  .technical p { margin: var(--enz-space-3) 0 0; font-family: var(--enz-font-mono); font-size: var(--enz-text-label); overflow-wrap: anywhere; white-space: pre-wrap; }
  .manage { display: flex; flex-direction: column; gap: var(--enz-space-5); color: var(--enz-text); }
  .manage p { margin: 0; }
  .manage :global(.row) { padding-inline: 0; }
  .buttons { display: flex; flex-wrap: wrap; gap: var(--enz-space-3); }
  .logs { margin: 0; max-height: 60vh; overflow: auto; padding: var(--enz-space-5); border-radius: var(--enz-shape-row); background: var(--enz-surface); color: var(--enz-text); font-size: var(--enz-text-label); white-space: pre-wrap; word-break: break-all; }
</style>
