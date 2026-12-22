<script lang="ts">
  import { untrack } from "svelte";
  import ContainerTools from "./ContainerTools.svelte";
  import { usage, totals } from "./usage";
  import WorkloadHomes, { homeLabel, type Home } from "../../lib/storage/WorkloadHomes.svelte";
  import Backups from "./Backups.svelte";
  import AdvancedDockerSettings from "./AdvancedDockerSettings.svelte";
  import CustomApps from "./CustomApps.svelte";
  import CustomDetail from "./CustomDetail.svelte";
  import { mainImage, pages, publisher, send, stateTone, type CustomApp, type Inventory, type Task } from "./custom";
  import { api, screenshotUrl, type HistoryReply } from "../../lib/api/client";
  import type { AppDetails } from "../../lib/api/generated/AppDetails";
  import type { AppsOverview } from "../../lib/api/generated/AppsOverview";
  import type { CatalogueApp } from "../../lib/api/generated/CatalogueApp";
  import type { InstalledApp } from "../../lib/api/generated/InstalledApp";
  import type { StorageOverview } from "../../lib/api/generated/StorageOverview";
  import AppTile from "../../lib/apps/AppTile.svelte";
  import {
    advancedConfigToDraft,
    emptyAdvancedDraft,
    extractAppSeries,
    featuredApp,
    filterCatalogue,
    filterInstalled,
    shownVersion,
    suggestShareForStorage,
    validateAdvancedDraft,
    type AdvancedDraft,
    type InstalledFilter,
  } from "../../lib/apps/apps";
  import { describeExpansion, describePermissions } from "../../lib/apps/permissions";
  import { describe, describeOperationError } from "../../lib/errors";
  import { binaryBytes, bytes } from "../../lib/format";
  import { t } from "../../lib/i18n";
  import ChangeDialog from "../../lib/storage/ChangeDialog.svelte";
  import {
    Badge,
    Button,
    Dialog,
    Icon,
    PageHeader,
    Row,
    SearchField,
    Section,
    SelectField,
    Sparkline,
    Switch,
    TextField,
    showToast,
  } from "../../lib/ui";

  let {
    mode = "installed",
    resetTick = 0,
    apps,
    storage,
    onchanged,
    loadDetails = api.appDetails,
    loadLogs = api.appLogs,
    loadHistory = api.appHistory,
    loadRestore = api.restoreStatus,
    showRestoreFailure,
    show,
    installId,
    manageId,
    onnavigate,
  }: {
    mode?: "installed" | "store";
    resetTick?: number;
    apps: AppsOverview;
    storage: StorageOverview;
    onchanged: (refresh?: boolean) => void;
    loadDetails?: (id: string) => Promise<AppDetails>;
    loadLogs?: (id: string) => Promise<{ logs: string }>;
    loadHistory?: (id: string, window?: string) => Promise<HistoryReply>;
    loadRestore?: () => Promise<{ phase: string; apps: Record<string, string> } | null>;
    showRestoreFailure?: string;
    /** Opens this catalogue app's details at once (screenshots). */
    show?: string;
    /** Opens this catalogue app's install dialog with Advanced expanded (screenshots). */
    installId?: string;
    /** Selects this installed app at once (screenshots). */
    manageId?: string;
    /** Goes to another page, such as Pools or App Store. */
    onnavigate?: (page: string) => void;
  } = $props();

  let homes = $state<Home[]>([]);
  let subview = $state<"list" | "backups">("list");

  // Apps people added themselves, shown in the same list.
  let inventory = $state<Inventory>();
  let customError = $state(false);
  let task = $state.raw<Task>();
  async function refreshCustom() {
    try {
      inventory = await send<Inventory>("list");
      customError = false;
    } catch {
      customError = true;
    }
  }
  $effect(() => {
    if (mode !== "installed") return;
    void untrack(refreshCustom);
    const timer = setInterval(() => { if (!document.hidden) void refreshCustom(); }, 5000);
    return () => clearInterval(timer);
  });
  function startTask(next: Task) {
    subview = "list";
    task = next;
    mobileDetailOpen = true;
  }
  async function endTask(id?: string) {
    if (!id) {
      if (task?.kind === "add") mobileDetailOpen = false;
      task = undefined;
      return;
    }
    task = undefined;
    await refreshCustom();
    selectApp(id);
  }
  let stopOpen = $state(false);
  let removeCustomOpen = $state(false);
  let keepCustomData = $state(true);
  let changing = $state(false);
  let changeError = $state("");
  async function changeCustom(action: "stop" | "remove") {
    if (!customApp || changing) return;
    const { id, revision, plan } = customApp;
    changing = true;
    changeError = "";
    try {
      await send(action, { id, revision, delete_data: action === "remove" && !keepCustomData });
      stopOpen = removeCustomOpen = false;
      showToast("success", t(action === "stop" ? "apps-stop-done" : "apps-removed", { name: plan.stack.name }));
    } catch (e) {
      changeError = describe(e);
    } finally {
      changing = false;
      await refreshCustom();
    }
  }
  let backgroundInstalls = $state<Record<string, string>>({});
  $effect(() => {
    const tracked = Object.entries(backgroundInstalls);
    const hasInstalling = apps.installed.some((a) => a.status === "installing");
    if (!hasInstalling && tracked.length === 0) return;
    const timer = setInterval(async () => {
      for (const [opId, appName] of Object.entries(backgroundInstalls)) {
        try {
          const op = await api.operation(opId);
          if (op.state === "completed") {
            const next = { ...backgroundInstalls };
            delete next[opId];
            backgroundInstalls = next;
            showToast("success", t("apps-installed-toast", { name: appName }));
          } else if (op.state === "failed" || op.state === "uncertain") {
            const next = { ...backgroundInstalls };
            delete next[opId];
            backgroundInstalls = next;
            showToast("error", describeOperationError(op.error, op.result));
          }
        } catch {
          // Retry on the next tick.
        }
      }
      onchanged();
    }, 3000);
    return () => clearInterval(timer);
  });
  $effect(() => {
    if (resetTick > 0) {
      subview = "list";
      task = undefined;
    }
  });
  $effect(() => {
    void mode;
    detailsOpen = false;
    installOpen = false;
    removeOpen = false;
    controlOpen = false;
    updateOpen = false;
  });

  const targets = $derived([
    ...homes.filter((h) => h.active).map((h) => ({ name: h.name, label: h.label })),
    ...storage.pools.filter((p) => p.kind !== "array").map((p) => ({ name: p.name, label: p.name })),
  ]);

  // Restoring apps from settings backup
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
    const shownFail = first && showRestoreFailure ? restoring.find(([id, s]) => id === showRestoreFailure && s !== "queued") : undefined;
    if (shownFail) {
      const name = apps.catalogue.find((a) => a.id === shownFail[0])?.name ?? shownFail[0];
      failedApp = { id: shownFail[0], name, ...failure(shownFail[1]) };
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
  const installedIds = $derived(new Set(apps.installed.map((a) => a.id)));
  const coming = $derived(restoring.filter(([id]) => !installedIds.has(id)));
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
    return {
      reason: t(`apps-restore-why-${reasons[code] ?? "other"}`),
      details: coded ? coded[2] : rest,
      pool: code === "pool-not-found",
    };
  }
  let failedApp = $state<{ id: string; name: string; reason: string; details: string; pool: boolean } | null>(null);
  let failedOpen = $state(false);
  let retryOpen = $state(false);

  // Installed workspace state (V1 Clean Tabbed Inspector)
  let installedQuery = $state("");
  let installedFilter = $state<InstalledFilter>("all");
  const statusTone = { running: "success", installing: "accent", starting: "accent", unhealthy: "error", stopped: "neutral" } as const;
  const entries = $derived(
    [
      ...apps.installed.map((app) => ({
        id: app.id,
        name: app.name,
        version: app.version,
        dataset: app.dataset,
        hasIcon: app.hasIcon,
        tone: statusTone[app.status as keyof typeof statusTone] ?? ("neutral" as const),
        status: t(`apps-status-${app.status}`),
        update: Boolean(app.update),
        custom: undefined as CustomApp | undefined,
      })),
      ...(inventory?.apps ?? []).map((app) => ({
        id: app.id,
        name: app.plan.stack.name,
        version: mainImage(app).reference,
        dataset: app.plan.stack.pool,
        hasIcon: false,
        tone: stateTone(app.state),
        status: t("ui-custom-state-" + app.state.code),
        update: false,
        custom: app,
      })),
    ].sort((a, b) => a.name.localeCompare(b.name)),
  );
  const filteredInstalled = $derived(filterInstalled(entries, installedQuery, installedFilter));
  let selectedId = $state<string | null>(untrack(() => manageId ?? entries[0]?.id ?? null));
  const focusId = $derived(filteredInstalled.find((a) => a.id === selectedId)?.id ?? filteredInstalled[0]?.id);
  let mobileDetailOpen = $state(untrack(() => Boolean(manageId)));
  let activeTab = $state<"overview" | "logs" | "settings" | "backups">("overview");

  $effect(() => {
    if (manageId && entries.some((a) => a.id === manageId)) {
      selectedId = manageId;
      mobileDetailOpen = true;
    } else if (!selectedId || !entries.some((a) => a.id === selectedId)) {
      selectedId = entries[0]?.id ?? null;
      if (!selectedId) mobileDetailOpen = false;
    }
  });

  const selected = $derived(apps.installed.find((a) => a.id === selectedId) ?? null);
  const customApp = $derived(inventory?.apps.find((a) => a.id === selectedId) ?? null);
  const customPages = $derived(customApp?.state.code === "running" ? pages(customApp.plan.stack) : []);

  function selectApp(id: string) {
    subview = "list";
    task = undefined;
    selectedId = id;
    mobileDetailOpen = true;
    activeTab = "overview";
  }

  function handleListKeydown(e: KeyboardEvent) {
    if (!filteredInstalled.length) return;
    const idx = filteredInstalled.findIndex((a) => a.id === selectedId);
    const count = filteredInstalled.length;
    let next: number;
    switch (e.key) {
      case "ArrowDown": next = (idx + 1) % count; break;
      case "ArrowUp": next = idx <= 0 ? count - 1 : idx - 1; break;
      case "Home": next = 0; break;
      case "End": next = count - 1; break;
      default: return;
    }
    e.preventDefault();
    selectedId = filteredInstalled[next].id;
    (e.currentTarget as HTMLElement).querySelectorAll<HTMLButtonElement>('[role="option"]')[next].focus();
  }

  let historyWindow = $state<"24h" | "7d" | "30d">("24h");
  let history = $state<HistoryReply>();
  let historyLoading = $state(false);
  let historyError = $state("");

  $effect(() => {
    if (mode !== "installed" || subview !== "list" || !selectedId || activeTab !== "overview") return;
    const id = selectedId;
    const win = historyWindow;
    let active = true;
    let timer: ReturnType<typeof setTimeout>;
    history = undefined;
    historyLoading = true;
    historyError = "";
    async function refresh() {
      try {
        const reply = await loadHistory(id, win);
        if (!active) return;
        history = reply;
        historyError = "";
      } catch (e) {
        if (active) historyError = describe(e);
      } finally {
        if (active) {
          historyLoading = false;
          timer = setTimeout(refresh, 60_000);
        }
      }
    }
    void refresh();
    return () => {
      active = false;
      clearTimeout(timer);
    };
  });

  const activeSeries = $derived(extractAppSeries(history?.samples ?? []));

  let logsText = $state("");
  let logsBox = $state<HTMLPreElement>();
  // The newest lines are at the end.
  $effect(() => {
    if (logsText && logsBox) logsBox.scrollTop = logsBox.scrollHeight;
  });
  let logsLoading = $state(false);
  let logsRequest = 0;
  async function refreshLogs(id: string) {
    const request = ++logsRequest;
    logsLoading = true;
    try {
      const reply = await loadLogs(id);
      if (request === logsRequest) logsText = reply.logs || t("apps-logs-empty");
    } catch (e) {
      if (request === logsRequest) logsText = describe(e);
    } finally {
      if (request === logsRequest) logsLoading = false;
    }
  }
  $effect(() => {
    if (mode !== "installed" || subview !== "list" || !selectedId || activeTab !== "logs") return;
    logsText = "";
    void refreshLogs(selectedId);
    return () => { logsRequest++; };
  });

  // Inline settings tab state for selected installed app
  let configureDetails = $state<AppDetails | null>(null);
  let configureShares = $state<Record<string, string>>({});
  let configureGpu = $state(false);
  let configureCoral = $state(false);
  let configureLan = $state("");
  let configureAdvancedOpen = $state(false);
  let configureDraft = $state<AdvancedDraft>(emptyAdvancedDraft());
  let configureConfirmOpen = $state(false);
  let configureError = $state("");
  let updatePolicy = $state<"off" | "notify" | "auto">("off");
  let policyOpen = $state(false);
  let movePool = $state("");
  let moveOpen = $state(false);

  const selectedPool = $derived(selected ? selected.dataset.split("/")[0] ?? "" : customApp?.plan.stack.pool ?? "");
  const moveTargets = $derived(targets.filter((target) => target.name !== selectedPool));
  const updatePolicyOptions = $derived([
    { value: "off", label: t("apps-auto-updates-off") },
    { value: "notify", label: t("apps-auto-updates-notify") },
    { value: "auto", label: t("apps-auto-updates-auto") },
  ]);

  $effect(() => {
    if (mode !== "installed" || !selected || activeTab !== "settings") return;
    const app = selected;
    let active = true;
    configureDetails = null;
    configureError = "";
    configureShares = Object.fromEntries(app.storage);
    configureGpu = app.gpu;
    configureCoral = app.coral ?? false;
    configureLan = app.lanAddress ?? "";
    configureDraft = advancedConfigToDraft(app.advanced);
    configureAdvancedOpen = Boolean(app.advanced && Object.keys(app.advanced).length > 0);
    updatePolicy = app.updatePolicy ?? "off";
    const otherPools = targets.filter((target) => target.name !== (app.dataset.split("/")[0] ?? ""));
    movePool = otherPools[0]?.name ?? "";
    loadDetails(app.id)
      .then((d) => {
        if (active) configureDetails = d;
      })
      .catch((e) => {
        if (active) configureError = describe(e);
      });
    return () => {
      active = false;
    };
  });

  const configureStorage = $derived(configureDetails?.permissions.storage.filter((s) => s.kind === "share") ?? []);
  const configureUsedPorts = $derived(
    apps.installed
      .filter((a) => a.id !== selected?.id)
      .map((a) => a.webPort)
      .filter((p): p is number => typeof p === "number"),
  );
  const configureLimits = $derived({
    lanPorts: configureDetails?.permissions.lanPorts,
    usedPorts: configureUsedPorts,
    hostNetworkAllowed: configureDetails?.permissions.hostNetwork,
    macvlanAllowed: configureDetails?.permissions.macvlan,
    vpnApps: configureDetails?.vpnApps,
    tr: t,
  });
  const configureValidation = $derived(validateAdvancedDraft(configureDraft, configureLimits));
  let imageCheckOpen = $state(false);
  /** The saved settings with the bare tag, which the server resolves again. */
  function imageCheckRequest() {
    if (!selected) return null;
    const saved = { ...advancedConfigToDraft(selected.advanced), imagePinned: "" };
    return {
      operation: "app-configure",
      params: {
        id: selected.id,
        storage: Object.fromEntries(selected.storage),
        gpu: selected.gpu,
        coral: selected.coral ?? false,
        lanAddress: selected.lanAddress ?? "",
        advanced: validateAdvancedDraft(saved, configureLimits).config,
      },
    };
  }
  function configureRequest() {
    if (
      !selected ||
      !configureDetails ||
      configureStorage.some((s) => !configureShares[s.key]) ||
      !configureValidation.valid
    ) {
      return null;
    }
    return {
      operation: "app-configure",
      params: {
        id: selected.id,
        storage: configureShares,
        gpu: configureGpu,
        coral: configureCoral,
        lanAddress: configureLan.trim(),
        advanced: configureValidation.config,
      },
    };
  }

  // Control / update / remove dialogs for selected installed app
  let controlOpen = $state(false);
  let action = $state("restart");
  let updateOpen = $state(false);
  let removeOpen = $state(false);
  let keepData = $state(true);

  function triggerControl(next: string) {
    action = next;
    controlOpen = true;
  }

  const labelled = (version: string) => {
    const shown = shownVersion(version);
    return shown && t("apps-version", { version: shown });
  };

  function displayDataset(dataset: string): string {
    const slash = dataset.indexOf("/");
    const head = slash >= 0 ? dataset.slice(0, slash) : dataset;
    const match = homes.find((h) => h.name === head);
    if (!match) return dataset;
    const poolName = match.label.split(" · ")[0] || match.label;
    return slash >= 0 ? `${poolName}${dataset.slice(slash)}` : poolName;
  }

  async function copyUrl(url: string) {
    try {
      await navigator.clipboard.writeText(url);
      showToast("success", t("copied"));
    } catch {
      showToast("info", url);
    }
  }

  // Store state (B2 Visual Store Showcase)
  let query = $state("");
  let category = $state("all");
  const categoryLabel = (c: string) => t(`apps-category-${c}`);
  const categories = $derived(
    [...new Set(apps.catalogue.flatMap((a) => a.categories))].sort((a, b) =>
      categoryLabel(a).localeCompare(categoryLabel(b)),
    ),
  );
  const shown = $derived(filterCatalogue(apps.catalogue, query, category, categoryLabel));
  const spotlight = $derived(
    !query.trim() && category === "all" ? featuredApp(apps.catalogue, installedIds) : null,
  );
  let brokenShots = $state<Record<string, boolean>>({});
  function markShotBroken(id: string) {
    if (!brokenShots[id]) brokenShots = { ...brokenShots, [id]: true };
  }

  // App details (Step 1) + Install with tidy Advanced settings (Step 2)
  let chosen = $state<CatalogueApp | null>(null);
  let details = $state<AppDetails | null>(null);
  let detailsError = $state("");
  let detailsOpen = $state(false);
  let installOpen = $state(false);
  let advancedOpen = $state(false);
  let pool = $state("");
  let shareChoice = $state<Record<string, string>>({});
  let createShares = $state<string[]>([]);
  let gpu = $state(false);
  let coral = $state(false);
  let lanAddress = $state("");
  let existingData = $state<"reuse" | "fresh">("reuse");
  let confirmFresh = $state(false);
  const hasExistingData = $derived(Boolean(details?.existingDataPools?.includes(pool)));
  let installDraft = $state<AdvancedDraft>(emptyAdvancedDraft());
  let viewing = $state<number | null>(null);
  let viewerOpen = $state(false);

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
  const sharesFor = (access: string, suggested?: string) => {
    const existing = storage.shares
      .filter((s) => access === "ro" || !s.readOnly)
      .map((s) => ({
        value: s.name,
        label: s.readOnly ? t("apps-share-read-only", { name: s.name }) : s.name,
      }));
    if (suggested && !storage.shares.some((s) => s.name.toLowerCase() === suggested.toLowerCase())) {
      return [
        { value: suggested, label: t("apps-create-share-option", { name: suggested }) },
        ...existing,
      ];
    }
    return existing;
  };

  const usedPorts = $derived(
    apps.installed.map((a) => a.webPort).filter((p): p is number => typeof p === "number"),
  );
  const installValidation = $derived(
    validateAdvancedDraft(installDraft, {
      lanPorts: details?.permissions.lanPorts,
      usedPorts,
      hostNetworkAllowed: details?.permissions.hostNetwork,
      macvlanAllowed: details?.permissions.macvlan,
      vpnApps: details?.vpnApps,
      tr: t,
    }),
  );

  function startInstall(expandAdvanced = false) {
    pool = targets[0]?.name ?? "";
    const toCreate = new Set<string>();
    const choices: Record<string, string> = {};
    for (const s of shareStorage) {
      const match = suggestShareForStorage(s, storage.shares);
      choices[s.key] = match.value;
      if (match.create) toCreate.add(match.create);
    }
    shareChoice = choices;
    createShares = [...toCreate];
    gpu = details?.permissions.gpu === "required" && !!details?.gpuAvailable;
    coral = details?.permissions.coral === "required" && !!details?.coralAvailable;
    lanAddress = "";
    existingData = "reuse";
    confirmFresh = false;
    installDraft = emptyAdvancedDraft();
    if (expandAdvanced) {
      installDraft.envRows = [{ key: "TZ", value: "Europe/Dublin" }];
    }
    advancedOpen = expandAdvanced;
    detailsOpen = false;
    installOpen = true;
  }

  function installRequest() {
    if (!chosen || !pool || shareStorage.some((s) => !shareChoice[s.key]) || !installValidation.valid) return null;
    if (hasExistingData && existingData === "fresh" && !confirmFresh) return null;
    const lan = lanAddress.trim();
    const existingNames = new Set(storage.shares.map((s) => s.name.toLowerCase()));
    const neededCreates = new Set<string>();
    for (const name of Object.values(shareChoice)) {
      if (name && !existingNames.has(name.toLowerCase())) neededCreates.add(name);
    }
    for (const m of installValidation.config.extraMounts ?? []) {
      if (m.sourceKind === "share" && m.source && !existingNames.has(m.source.toLowerCase())) {
        neededCreates.add(m.source);
      }
    }
    const adv = installValidation.config;
    return {
      operation: "app-install",
      params: {
        id: chosen.id,
        pool,
        storage: shareChoice,
        ...(neededCreates.size ? { createShares: [...neededCreates] } : {}),
        gpu,
        coral,
        ...(lan ? { lanAddress: lan } : {}),
        ...(hasExistingData ? { existingData } : {}),
        ...(Object.keys(adv).length ? { advanced: adv } : {}),
      },
    };
  }

  $effect(() => {
    const app = untrack(() => apps.catalogue.find((a) => a.id === show));
    if (app) untrack(() => openApp(app));
  });

  $effect(() => {
    const app = untrack(() => apps.catalogue.find((a) => a.id === installId));
    if (app) {
      untrack(async () => {
        chosen = app;
        details = await loadDetails(app.id).catch(() => null);
        startInstall(true);
      });
    }
  });

  const filters = $derived(
    [
      { id: "all", key: "vms-filter-all" },
      { id: "running", key: "vms-filter-running" },
      { id: "updates", key: "apps-filter-updates" },
      { id: "issues", key: "apps-filter-issues" },
      { id: "custom", key: "apps-filter-custom" },
    ]
      .map(({ id, key }) => ({ id: id as InstalledFilter, key, count: filterInstalled(entries, "", id as InstalledFilter).length }))
      .filter(({ id, count }) => count > 0 || id === "all" || id === "running" || id === installedFilter),
  );
</script>

{#snippet tabBar()}
  <div class="tab-bar" role="tablist" aria-label={t("apps-details-label")}>
    {#each [
      { id: "overview", label: t("vm-tab-overview") },
      { id: "logs", label: t("apps-logs") },
      { id: "settings", label: t("apps-settings") },
      { id: "backups", label: t("app-backups") },
    ] as tab (tab.id)}
      <button
        type="button"
        role="tab"
        class="tab-btn"
        class:active={activeTab === tab.id}
        aria-selected={activeTab === tab.id}
        onclick={() => (activeTab = tab.id as "overview" | "logs" | "settings" | "backups")}
      >
        {tab.label}
      </button>
    {/each}
  </div>
{/snippet}

{#snippet usageSection(stopped: boolean)}
  <div class="inspector-section">
    <div class="section-head">
      <h3>{t("apps-usage")}</h3>
      <div class="window-pills" role="group" aria-label={t("overview-range-label")}>
        {#each ["24h", "7d", "30d"] as w (w)}
          <button
            type="button"
            class="win-pill"
            class:active={historyWindow === w}
            aria-pressed={historyWindow === w}
            onclick={() => (historyWindow = w as "24h" | "7d" | "30d")}
          >
            {w}
          </button>
        {/each}
      </div>
    </div>
    {#if historyError}
      <p class="meta">{historyError}</p>
    {:else}
      <div class="metrics-grid">
        <div class="metric-card">
          <div class="metric-top">
            <span class="metric-label"><Icon name="cpu" size={16} /> {t("vm-stat-cpu")}</span>
            <strong class="metric-value">
              {stopped
                ? "—"
                : activeSeries?.latestCpu !== null && activeSeries?.latestCpu !== undefined
                  ? `${activeSeries.latestCpu.toFixed(1)}%`
                  : historyLoading
                    ? "…"
                    : "—"}
            </strong>
          </div>
          <div class="metric-spark">
            {#if activeSeries && activeSeries.cpu.length > 1}
              <Sparkline values={activeSeries.cpu} max={Math.max(100, activeSeries.peakCpu ?? 100)} label={t("apps-usage-history", { name: t("vm-stat-cpu") })} />
            {:else}
              <span class="spark-empty">{historyLoading ? t("loading") : t("apps-usage-empty")}</span>
            {/if}
          </div>
          <div class="metric-foot">
            <span>{historyWindow}</span>
            {#if activeSeries?.peakCpu !== null && activeSeries?.peakCpu !== undefined}
              <span>{t("vm-stat-peak", { value: `${activeSeries.peakCpu.toFixed(1)}%` })}</span>
            {/if}
          </div>
        </div>

        <div class="metric-card">
          <div class="metric-top">
            <span class="metric-label"><Icon name="memory-stick" size={16} /> {t("overview-tab-memory")}</span>
            <strong class="metric-value">
              {stopped
                ? "—"
                : activeSeries?.latestRam !== null && activeSeries?.latestRam !== undefined
                  ? binaryBytes(activeSeries.latestRam)
                  : historyLoading
                    ? "…"
                    : "—"}
            </strong>
          </div>
          <div class="metric-spark">
            {#if activeSeries && activeSeries.ram.length > 1}
              <Sparkline
                values={activeSeries.ram}
                max={Math.max(activeSeries.ramLimit ?? 0, activeSeries.peakRam ?? 1, 1)}
                label={t("apps-usage-history", { name: t("overview-tab-memory") })}
              />
            {:else}
              <span class="spark-empty">{historyLoading ? t("loading") : t("apps-usage-empty")}</span>
            {/if}
          </div>
          <div class="metric-foot">
            <span>{activeSeries?.ramLimit ? t("apps-usage-limit", { size: binaryBytes(activeSeries.ramLimit) }) : historyWindow}</span>
            {#if activeSeries?.peakRam !== null && activeSeries?.peakRam !== undefined}
              <span>{t("vm-stat-peak", { value: binaryBytes(activeSeries.peakRam) })}</span>
            {/if}
          </div>
        </div>

        <div class="metric-card">
          <div class="metric-top">
            <span class="metric-label"><Icon name="network" size={16} /> {t("stat-network")}</span>
            <strong class="metric-value">
              {stopped
                ? "—"
                : activeSeries?.latestNet !== null && activeSeries?.latestNet !== undefined
                  ? bytes(activeSeries.latestNet)
                  : historyLoading
                    ? "…"
                    : "—"}
            </strong>
          </div>
          <div class="metric-spark">
            {#if activeSeries && activeSeries.net.length > 1}
              <Sparkline values={activeSeries.net} max={Math.max(activeSeries.peakNet ?? 1, 1)} label={t("apps-usage-history", { name: t("stat-network") })} />
            {:else}
              <span class="spark-empty">{historyLoading ? t("loading") : t("apps-usage-empty")}</span>
            {/if}
          </div>
          <div class="metric-foot">
            <span>{t("apps-usage-network")}</span>
            {#if activeSeries?.peakNet !== null && activeSeries?.peakNet !== undefined}
              <span>{t("vm-stat-peak", { value: bytes(activeSeries.peakNet) })}</span>
            {/if}
          </div>
        </div>

        <div class="metric-card">
          <div class="metric-top">
            <span class="metric-label"><Icon name="hard-drive" size={16} /> {t("overview-tab-disk")}</span>
            <strong class="metric-value">
              {activeSeries?.latestDisk !== null && activeSeries?.latestDisk !== undefined
                ? bytes(activeSeries.latestDisk)
                : historyLoading
                  ? "…"
                  : "—"}
            </strong>
          </div>
          <div class="metric-spark">
            {#if activeSeries && activeSeries.disk.length > 1}
              <Sparkline values={activeSeries.disk} max={Math.max(activeSeries.peakDisk ?? 1, 1)} label={t("apps-usage-history", { name: t("overview-tab-disk") })} />
            {:else}
              <span class="spark-empty">{historyLoading ? t("loading") : t("apps-usage-empty")}</span>
            {/if}
          </div>
          <div class="metric-foot">
            <span>{t("apps-usage-disk")}</span>
            {#if activeSeries?.peakDisk !== null && activeSeries?.peakDisk !== undefined}
              <span>{t("vm-stat-peak", { value: bytes(activeSeries.peakDisk) })}</span>
            {/if}
          </div>
        </div>
      </div>
    {/if}
  </div>
{/snippet}

{#snippet logsSection(id: string)}
  <div class="inspector-section">
    <div class="section-head">
      <h3>{t("apps-logs")}</h3>
      <Button icon="refresh-cw" onclick={() => refreshLogs(id)} disabled={logsLoading}>{t("vm-logs-refresh")}</Button>
    </div>
    <pre class="logs" bind:this={logsBox}>{logsLoading && !logsText ? t("loading") : logsText}</pre>
  </div>
{/snippet}

{#snippet backupsSection(source: string)}
  {#key source}
    <Backups
      {source}
      {homes}
      catalogue={apps.catalogue}
      {onnavigate}
      {onchanged}
      onreview={(recovered) => startTask({ kind: "add", recovered })}
    />
  {/key}
{/snippet}

{#snippet customPart(part: "problem" | "facts" | "settings")}
  {#if customApp}
    {@const app = customApp}
    <CustomDetail
      {app}
      {homes}
      {part}
      onreview={(change) => startTask({ kind: "review", app, ...change })}
      onreplace={() => startTask({ kind: "replace", app })}
      onlogs={() => (activeTab = "logs")}
    />
  {/if}
{/snippet}

{#if mode === "store"}
  <PageHeader title={t("apps-store")} description={t("apps-store-description")}>
    {#snippet actions()}
      <Button icon="package" onclick={() => onnavigate?.("apps")}>
        {t("apps-installed", { count: apps.installed.length })}
      </Button>
    {/snippet}
  </PageHeader>

  <WorkloadHomes onchange={(next) => (homes = next)} />
  {#key homes.filter((h) => h.active).map((h) => h.name).join()}
    {#if apps.catalogueProblem}
      <Section><Row icon="triangle-alert" title={t("apps-catalogue-problem")} subtitle={apps.catalogueProblem} /></Section>
    {/if}
    {#if !targets.length && !homes.length}
      <Section><Row icon="database" title={t("apps-need-pool")} subtitle={t("apps-need-pool-hint")} /></Section>
    {/if}

    <div class="store-controls">
      <div class="store-search"><SearchField bind:value={query} placeholder={t("apps-search")} /></div>
      <div class="chips" role="group" aria-label={t("apps-categories")}>
        {#each ["all", ...categories] as c (c)}
          <button
            type="button"
            class="chip"
            class:on={category === c}
            aria-pressed={category === c}
            onclick={() => (category = c)}
          >
            {c === "all" ? t("apps-category-all") : categoryLabel(c)}
          </button>
        {/each}
      </div>
    </div>

    {#if spotlight}
      <div class="spotlight">
        <div class="spotlight-copy">
          <span class="spotlight-eyebrow">{t("apps-featured")}</span>
          <div class="spotlight-title">
            <AppTile id={spotlight.id} name={spotlight.name} hasIcon={spotlight.hasIcon} size={48} />
            <div>
              <h2>{spotlight.name}</h2>
              <p class="meta">{[labelled(spotlight.version), spotlight.license].filter(Boolean).join(" · ")}</p>
            </div>
          </div>
          <p class="spotlight-summary">{spotlight.summary}</p>
          <div class="badges">
            {#if installedIds.has(spotlight.id)}<Badge tone="success">{t("apps-badge-installed")}</Badge>{/if}
            {#if spotlight.permissions.ai}<Badge>{t("apps-badge-ai")}</Badge>{/if}
            {#if spotlight.permissions.gpu === "optional" || spotlight.permissions.gpu === "required"}<Badge>GPU</Badge>{/if}
            {#each spotlight.categories as c (c)}<span class="category">{categoryLabel(c)}</span>{/each}
          </div>
          <div class="spotlight-actions">
            <Button variant="primary" onclick={() => openApp(spotlight)}>
              {installedIds.has(spotlight.id) ? t("apps-manage") : t("apps-view-install")}
            </Button>
          </div>
        </div>
        <button type="button" class="spotlight-media" onclick={() => openApp(spotlight)} aria-label={spotlight.name}>
          {#if (spotlight.screenshots ?? 0) > 0 && !brokenShots[spotlight.id]}
            <img src={screenshotUrl(spotlight.id, 0)} alt="" onerror={() => markShotBroken(spotlight.id)} />
          {:else}
            <div class="shot-fallback">
              <AppTile id={spotlight.id} name={spotlight.name} hasIcon={spotlight.hasIcon} size={56} />
            </div>
          {/if}
        </button>
      </div>
    {/if}

    <div class="store-grid">
      {#each shown as app (app.id)}
        <button type="button" class="store-card" onclick={() => openApp(app)}>
          <div class="store-thumb">
            {#if (app.screenshots ?? 0) > 0 && !brokenShots[app.id]}
              <img src={screenshotUrl(app.id, 0)} alt="" loading="lazy" onerror={() => markShotBroken(app.id)} />
            {:else}
              <div class="shot-fallback">
                <AppTile id={app.id} name={app.name} hasIcon={app.hasIcon} size={44} />
              </div>
            {/if}
            <div class="thumb-icon">
              <AppTile id={app.id} name={app.name} hasIcon={app.hasIcon} size={36} />
            </div>
          </div>
          <div class="store-body">
            <div class="store-head">
              <span class="name">{app.name}</span>
              {#if installedIds.has(app.id)}<Badge tone="success">{t("apps-badge-installed")}</Badge>{/if}
            </div>
            <span class="summary">{app.summary}</span>
            <span class="badges">
              {#if app.permissions.ai}<Badge>{t("apps-badge-ai")}</Badge>{/if}
              {#if app.permissions.gpu === "required"}<Badge>{t("apps-badge-gpu-required")}</Badge>{/if}
              {#each app.categories as c (c)}<span class="category">{categoryLabel(c)}</span>{/each}
            </span>
          </div>
        </button>
      {/each}
    </div>
    {#if shown.length === 0 && apps.catalogue.length > 0}
      <Section><Row icon="search" title={t("apps-no-match")} /></Section>
    {/if}
  {/key}
{:else}
  <!-- INSTALLED APPS: V1 Clean Tabbed Inspector (Master-Detail Split Workspace) -->
  {#if subview !== "list"}
    <div class="subview-wrap">
      <div class="subview-bar">
        <Button icon="chevron-left" onclick={() => (subview = "list")}>{t("apps-back")}</Button>
      </div>
      <WorkloadHomes onchange={(next) => (homes = next)} />
        <Backups
          {homes}
          catalogue={apps.catalogue}
          {onnavigate}
          {onchanged}
          onreview={(recovered) => startTask({ kind: "add", recovered })}
        />
    </div>
  {:else}
    <div class="split-workspace" class:mobile-detail={mobileDetailOpen}>
      <aside class="master-pane" aria-label={t("apps-installed-label")}>
        <div class="master-header">
          <div class="master-title-row">
            <div>
              <h1 class="workspace-title">{t("apps-title")}</h1>
              <p class="workspace-sub">{inventory?.apps.length
                ? t("apps-installed-count-custom", { count: entries.length, custom: inventory.apps.length })
                : t("apps-installed-count", { count: entries.length })}</p>
            </div>
            <Button variant="primary" icon="sparkles" onclick={() => onnavigate?.("app-store")}>
              {t("apps-store")}
            </Button>
          </div>
          <div class="master-links">
            <Button icon="plus" disabled={!inventory} onclick={() => startTask({ kind: "add" })}>{t("ui-custom-apps-add-container")}</Button>
            <Button icon="archive" onclick={() => { task = undefined; subview = "backups"; }}>{t("app-backups")}</Button>
          </div>
          <SearchField bind:value={installedQuery} placeholder={t("apps-filter")} />
          <div class="filter-pills" role="group" aria-label={t("apps-filter-status")}>
            {#each filters as pill (pill.id)}
              <button
                type="button"
                class="filter-pill"
                class:active={installedFilter === pill.id}
                aria-pressed={installedFilter === pill.id}
                onclick={() => (installedFilter = pill.id)}
              >
                {t(pill.key, { count: pill.count })}
              </button>
            {/each}
          </div>
        </div>

        <div class="master-scroll">
          {#if coming.length}
            <div class="restore-group">
              <div class="group-label">{t("apps-restore-section")}</div>
              {#each coming as [id, state] (id)}
                {@const known = fromCatalogue(id)}
                {@const name = known?.name ?? id}
                {#if state === "queued"}
                  <div class="app-row restoring">
                    <AppTile {id} {name} hasIcon={known?.hasIcon ?? false} size={32} />
                    <div class="row-copy">
                      <span class="row-name">{name}</span>
                      <span class="row-meta">{t("apps-restore-queued")}</span>
                    </div>
                    <Badge tone="warning">{t("apps-badge-restoring")}</Badge>
                  </div>
                {:else}
                  {@const why = failure(state)}
                  <button
                    type="button"
                    class="app-row"
                    onclick={() => {
                      failedApp = { id, name, ...why };
                      failedOpen = true;
                    }}
                  >
                    <AppTile {id} {name} hasIcon={known?.hasIcon ?? false} size={32} />
                    <div class="row-copy">
                      <span class="row-name">{name}</span>
                      <span class="row-meta">{why.reason}</span>
                    </div>
                    <Badge tone="error">{t("apps-badge-restore-failed")}</Badge>
                  </button>
                {/if}
              {/each}
            </div>
          {/if}

          {#if customError}
            <div class="custom-error" role="alert">
              <Icon name="triangle-alert" size={16} />
              <div>
                <strong>{t("custom-app-list-failed")}</strong>
                <span>{t("custom-app-list-failed-hint")}</span>
                <Button onclick={refreshCustom}>{t("startup-retry")}</Button>
              </div>
            </div>
          {/if}

          {#if entries.length === 0 && coming.length === 0}
            <div class="empty-rail">
              <Icon name="package" size={28} />
              <p class="empty-title">{t("apps-none-installed")}</p>
              <p class="meta">{t("apps-none-installed-hint")}</p>
              <Button variant="primary" icon="sparkles" onclick={() => onnavigate?.("app-store")}>
                {t("apps-browse-store")}
              </Button>
            </div>
          {:else if filteredInstalled.length === 0}
            <div class="empty-rail">
              <p class="meta">{t("apps-filter-none")}</p>
            </div>
          {:else}
            <div
              class="app-list"
              role="listbox"
              aria-label={t("apps-installed-label")}
              tabindex="-1"
              onkeydown={handleListKeydown}
            >
              {#each filteredInstalled as app (app.id)}
                {@const isSelected = !task && app.id === selectedId}
                {@const liveUsage = app.tone === "neutral" ? "" : totals($usage, app.id)}
                <button
                  type="button"
                  role="option"
                  aria-selected={isSelected}
                  tabindex={app.id === focusId ? 0 : -1}
                  class="app-row"
                  class:selected={isSelected}
                  onclick={() => selectApp(app.id)}
                >
                  <AppTile id={app.id} name={app.name} hasIcon={app.hasIcon} size={36} />
                  <div class="row-copy">
                    <div class="row-top">
                      <span class="row-name">{app.name}</span>
                      <span class="status-dot dot-{app.tone}" aria-hidden="true"></span>
                    </div>
                    <span class="row-meta">
                      {[shownVersion(app.version), liveUsage].filter(Boolean).join(" · ")}
                    </span>
                    <div class="row-badges">
                      <Badge tone={app.tone}>{app.status}</Badge>
                      {#if app.update}<Badge tone="accent">{t("apps-badge-update")}</Badge>{/if}
                      {#if app.custom}<Badge>{t("ui-custom-apps-custom-supplied-by-you")}</Badge>{/if}
                      {#if app.custom?.plan.full}<Badge tone="warning">{t("custom-app-full")}</Badge>{/if}
                    </div>
                  </div>
                </button>
              {/each}
            </div>
          {/if}
        </div>
      </aside>

      <section class="detail-pane" aria-label={t("apps-details-label")}>
        {#if task && inventory}
          {#key task}<CustomApps {homes} {inventory} {task} onclose={endTask} />{/key}
        {:else if customApp}
          {@const app = customApp}
          <div class="mobile-back">
            <Button icon="chevron-left" onclick={() => (mobileDetailOpen = false)}>{t("overview-apps-all")}</Button>
          </div>

          <WorkloadHomes pausedPool={selectedPool} onchange={(next) => (homes = next)} />
          <header class="detail-header">
            <div class="detail-identity">
              <AppTile id={app.id} name={app.plan.stack.name} size={48} />
              <div class="detail-heading">
                <div class="detail-title-row">
                  <h2>{app.plan.stack.name}</h2>
                  <Badge tone={stateTone(app.state)}>{t("ui-custom-state-" + app.state.code)}</Badge>
                  <Badge>{t("ui-custom-apps-custom-supplied-by-you")}</Badge>
                  {#if app.plan.full}<Badge tone="warning">{t("custom-app-full")}</Badge>{/if}
                </div>
                <p class="meta">{[labelled(mainImage(app).reference), publisher(mainImage(app))].filter(Boolean).join(" · ")}</p>
              </div>
            </div>
            <div class="detail-actions">
              {#if customPages.length}
                <Button variant="primary" icon="external-link" onclick={() => window.open(customPages[0].url, "_blank", "noopener,noreferrer")}>
                  {t("apps-open")}
                </Button>
              {/if}
              {#if app.desired}
                <Button icon="power" onclick={() => { changeError = ""; stopOpen = true; }}>{t("apps-stop")}</Button>
              {:else}
                <Button icon="play" onclick={() => startTask({ kind: "review", app })}>{t("apps-start")}</Button>
              {/if}
              <Button variant="destructive" icon="trash-2" onclick={() => { changeError = ""; keepCustomData = true; removeCustomOpen = true; }}>
                {t("apps-remove")}
              </Button>
            </div>
          </header>
          {@render customPart("problem")}
          {@render tabBar()}
          <div class="detail-body">
            {#if activeTab === "overview"}
              {#if app.state.code === "running"}{@render usageSection(false)}{/if}
              {@render customPart("facts")}
            {:else if activeTab === "logs"}
              {@render logsSection(app.id)}
              {#if app.state.code === "running"}<ContainerTools id={app.id} />{/if}
            {:else if activeTab === "settings"}
              {@render customPart("settings")}
            {:else}
              {@render backupsSection("custom:" + app.id)}
            {/if}
          </div>
        {:else if selected}
          <div class="mobile-back">
            <Button icon="chevron-left" onclick={() => (mobileDetailOpen = false)}>{t("overview-apps-all")}</Button>
          </div>

          <WorkloadHomes pausedPool={selectedPool} onchange={(next) => (homes = next)} />
          <header class="detail-header">
            <div class="detail-identity">
              <AppTile id={selected.id} name={selected.name} hasIcon={selected.hasIcon} size={48} />
              <div class="detail-heading">
                <div class="detail-title-row">
                  <h2>{selected.name}</h2>
                  <Badge tone={statusTone[selected.status as keyof typeof statusTone] ?? "neutral"}>
                    {t(`apps-status-${selected.status}`)}
                  </Badge>
                </div>
                <p class="meta">{[labelled(selected.version), displayDataset(selected.dataset)].filter(Boolean).join(" · ")}</p>
              </div>
            </div>
            <div class="detail-actions">
              {#if selected.webUrl && selected.status === "running"}
                {@const url = selected.webUrl}
                <Button variant="primary" icon="external-link" onclick={() => window.open(url, "_blank", "noopener,noreferrer")}>
                  {t("apps-open")}
                </Button>
              {/if}
              {#if selected.status === "installing"}
                <span class="meta" role="status">{t("apps-installing-hint")}</span>
              {:else}
                {#if selected.status === "stopped"}
                  <Button icon="power" onclick={() => triggerControl("start")}>{t("apps-start")}</Button>
                {:else}
                  <Button icon="refresh-cw" onclick={() => triggerControl("restart")}>{t("apps-restart")}</Button>
                  <Button icon="power" onclick={() => triggerControl("stop")}>{t("apps-stop")}</Button>
                {/if}
                <Button variant="destructive" icon="trash-2" onclick={() => { keepData = true; removeOpen = true; }}>
                  {t("apps-remove")}
                </Button>
              {/if}
            </div>
          </header>

          {#if selected.update}
            <div class="update-banner">
              <div class="update-copy">
                <strong>{shownVersion(selected.update) ? t("apps-update-to", { version: shownVersion(selected.update) }) : t("apps-badge-update")}</strong>
                <span class="meta">{t("apps-update-snapshot")}</span>
                {#if selected.updateExpansions.length}
                  <ul class="expansion-list">
                    {#each selected.updateExpansions as x, i (i)}
                      <li>{describeExpansion(x)}</li>
                    {/each}
                  </ul>
                {/if}
              </div>
              <Button variant="primary" icon="download" onclick={() => (updateOpen = true)}>
                {t("apps-update")}
              </Button>
            </div>
          {/if}

          {@render tabBar()}

          <div class="detail-body">
            {#if activeTab === "overview"}
              {@render usageSection(selected.status === "stopped")}

              <!-- Web & Network -->
              <div class="inspector-section">
                <h3>{t("apps-web-ports")}</h3>
                <div class="kv-card">
                  {#if selected.webUrl}
                    <div class="kv-row">
                      <span class="kv-key">{t("plan-app-web")}</span>
                      <span class="kv-val">
                        <a href={selected.webUrl} target="_blank" rel="noopener noreferrer">{selected.webUrl}</a>
                        <button type="button" class="copy-btn" onclick={() => copyUrl(selected.webUrl!)}>{t("copy")}</button>
                      </span>
                    </div>
                  {/if}
                  {#if selected.plainUrl}
                    <div class="kv-row">
                      <span class="kv-key">{t("apps-direct-port")}</span>
                      <span class="kv-val mono">{selected.plainUrl}{selected.webPort && !selected.plainUrl.includes(`:${selected.webPort}`) ? ` (:${selected.webPort})` : ""}</span>
                    </div>
                  {/if}
                  {#if selected.lanAddress}
                    <div class="kv-row">
                      <span class="kv-key">{t("apps-lan-address")}</span>
                      <span class="kv-val mono">{selected.lanAddress}</span>
                    </div>
                  {/if}
                </div>
                <ContainerTools id={selected.id} />
              </div>

              <!-- Folders & Hardware -->
              <div class="inspector-section">
                <h3>{t("apps-folders-hardware")}</h3>
                <div class="kv-card">
                  <div class="kv-row">
                    <span class="kv-key">{t("ui-custom-apps-app-data")}</span>
                    <span class="kv-val mono">{displayDataset(selected.dataset)}</span>
                  </div>
                  {#each selected.storage as [key, value] (key)}
                    <div class="kv-row">
                      <span class="kv-key">{key}</span>
                      <span class="kv-val mono">{value}</span>
                    </div>
                  {/each}
                  <div class="kv-row">
                    <span class="kv-key">{t("vm-tab-hardware")}</span>
                    <span class="kv-val">
                      {#if selected.gpu}<Badge tone="accent">{t("apps-gpu-used")}</Badge>{/if}
                      {#if selected.coral}<Badge tone="accent">Coral TPU</Badge>{/if}
                      {#if !selected.gpu && !selected.coral}<span class="meta">{t("apps-hardware-none")}</span>{/if}
                    </span>
                  </div>
                </div>
              </div>
            {:else if activeTab === "logs"}
              {@render logsSection(selected.id)}
            {:else if activeTab === "settings"}
              <div class="inspector-section">
                <h3>{t("apps-settings")}</h3>
                {#if configureError}
                  <p class="error" role="alert">{configureError}</p>
                {:else if !configureDetails}
                  <p class="meta">{t("loading")}</p>
                {:else}
                  <div class="form">
                    <p class="meta">{t("apps-settings-hint", { dataset: selected.dataset })}</p>
                    {#each configureStorage as s (s.key)}
                      {@const options = sharesFor(s.access)}
                      <SelectField
                        label={s.label}
                        bind:value={configureShares[s.key]}
                        {options}
                        hint={t(s.access === "rw" ? "apps-share-rw" : "apps-share-ro")}
                      />
                    {/each}
                    {#if configureDetails.permissions.gpu === "optional"}
                      <div class="line">
                        <span>{t("apps-gpu")}<span class="hint">{configureDetails.gpuAvailable ? t("apps-gpu-hint") : t("apps-gpu-none")}</span></span>
                        <Switch label={t("apps-gpu")} bind:checked={configureGpu} disabled={!configureDetails.gpuAvailable} />
                      </div>
                    {/if}
                    {#if configureDetails.permissions.coral === "optional"}
                      <div class="line">
                        <span>{t("apps-coral")}</span>
                        <Switch label={t("apps-coral")} bind:checked={configureCoral} disabled={!configureDetails.coralAvailable && !configureCoral} />
                      </div>
                    {/if}
                    {#if configureDetails.permissions.macvlan}
                      <TextField label={t("apps-macvlan-address")} bind:value={configureLan} hint={t("apps-macvlan-hint")} />
                    {/if}

                    <div class="advanced-box">
                      <button
                        type="button"
                        class="advanced-toggle"
                        aria-expanded={configureAdvancedOpen}
                        onclick={() => (configureAdvancedOpen = !configureAdvancedOpen)}
                      >
                        <span>
                          <strong>{t("apps-advanced-title")}</strong>
                          <span class="hint">{t("apps-advanced-subtitle")}</span>
                        </span>
                        <Icon name={configureAdvancedOpen ? "chevron-down" : "chevron-right"} size={16} />
                      </button>
                      {#if configureAdvancedOpen}
                        <div class="advanced-body">
                          <AdvancedDockerSettings
                            bind:draft={configureDraft}
                            details={configureDetails}
                            shares={storage.shares}
                            validation={configureValidation}
                            oncheckimage={() => (imageCheckOpen = true)}
                          />
                        </div>
                      {/if}
                    </div>

                    <div>
                      <Button variant="primary" disabled={!configureValidation.valid} onclick={() => (configureConfirmOpen = true)}>
                        {t("apps-settings-confirm")}
                      </Button>
                    </div>
                  </div>
                {/if}
              </div>

              <div class="inspector-section">
                <h3>{t("apps-auto-updates")}</h3>
                <div class="form">
                  <SelectField
                    label={t("apps-auto-updates")}
                    bind:value={updatePolicy}
                    options={updatePolicyOptions}
                    hint={t("apps-auto-updates-hint")}
                  />
                  <div>
                    <Button
                      disabled={updatePolicy === (selected.updatePolicy ?? "off")}
                      onclick={() => (policyOpen = true)}
                    >
                      {t("apps-auto-updates-save")}
                    </Button>
                  </div>
                </div>
              </div>

              {#if moveTargets.length > 0}
                <div class="inspector-section">
                  <h3>{t("apps-move-heading")}</h3>
                  <div class="form">
                    <SelectField
                      label={t("apps-move-target")}
                      bind:value={movePool}
                      options={moveTargets.map((target) => ({ value: target.name, label: target.label }))}
                      hint={t("apps-move-hint")}
                    />
                    <div>
                      <Button disabled={!movePool} onclick={() => (moveOpen = true)}>
                        {t("apps-move-button")}
                      </Button>
                    </div>
                  </div>
                </div>
              {/if}
            {:else if activeTab === "backups"}
              {@render backupsSection("app:" + selected.id)}
            {/if}
          </div>
        {:else}
          <div class="empty-detail">
            <Icon name="package" size={32} />
            <p class="empty-title">{t("apps-none-selected")}</p>
            <p class="meta">{t(entries.length ? "apps-choose-app-hint" : "custom-app-missing")}</p>
          </div>
        {/if}
      </section>
    </div>
  {/if}
{/if}

<!-- Step 1: App Page Dialog (Improved Current Vertical Concept) -->
<Dialog bind:open={detailsOpen} title={chosen?.name ?? ""} wide>
  {#snippet heading()}
    {#if chosen}
      <div class="head">
        <AppTile id={chosen.id} name={chosen.name} hasIcon={chosen.hasIcon} size={48} />
        <div>
          <h2>{chosen.name}</h2>
          <p class="meta">{[chosen.summary, labelled(chosen.version)].filter(Boolean).join(" · ")}</p>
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
              <button
                type="button"
                class="shot"
                onclick={() => {
                  viewing = i;
                  viewerOpen = true;
                }}
                aria-label={t("apps-screenshot-n", { n: i + 1, name: chosen.name })}
              >
                <img src={screenshotUrl(chosen.id, i)} alt="" loading="lazy" />
              </button>
            {/each}
          </div>
        {/if}
        <p>{details.description}</p>
        <h3>{t("apps-it-may")}</h3>
        <ul>{#each describePermissions(details.permissions) as line, i (i)}<li>{line}</li>{/each}</ul>
        {#if chosen.manualMigrations}<p class="info">{t("apps-manual-migrations")}</p>{/if}
        <p class="meta">
          <a href={details.homepage} target="_blank" rel="noopener noreferrer">{t("apps-homepage")}</a> · {t("apps-licence", { licence: chosen.license })}
        </p>
        {#if !targets.length && !homes.length && !installedIds.has(chosen.id)}
          <p class="meta">{t("apps-need-pool-hint")}</p>
        {/if}
      {:else}
        <p class="meta">{t("loading")}</p>
      {/if}
    </div>
  {/if}
  {#snippet actions()}
    <Button onclick={() => (detailsOpen = false)}>{t("close")}</Button>
    {#if chosen && installedIds.has(chosen.id)}
      <Button
        variant="primary"
        autofocus
        onclick={() => {
          detailsOpen = false;
          if (chosen) selectApp(chosen.id);
          onnavigate?.("apps");
        }}
      >
        {t("apps-manage")}
      </Button>
    {:else if chosen}
      {#if !targets.length && homes.length}
        <Button onclick={() => { detailsOpen = false; window.scrollTo(0, 0); }}>{t("workload-use")}</Button>
      {:else if !targets.length}
        <Button variant="primary" autofocus onclick={() => { detailsOpen = false; onnavigate?.("pools"); }}>{t("apps-create-pool")}</Button>
      {:else}
        <Button variant="primary" autofocus disabled={!details} onclick={() => startInstall(false)}>{t("apps-install")}</Button>
      {/if}
    {/if}
  {/snippet}
</Dialog>

<!-- Step 2: Install Dialog with Tidy Aligned Advanced Settings -->
<ChangeDialog
  bind:open={installOpen}
  datasetName={displayDataset}
  size="lg"
  title={t("apps-install-title", { name: chosen?.name ?? "" })}
  reviewTitle={t("apps-install-review", { name: chosen?.name ?? "" })}
  confirm={t("apps-install")}
  done={t("apps-installed-toast", { name: chosen?.name ?? "" })}
  backgroundOnSteps={["app-pull", "app-start", "app-health"]}
  backgroundNotice={t("apps-install-started", { name: chosen?.name ?? "" })}
  request={installRequest}
  ondone={(op) => {
    if (op.state === "running") {
      backgroundInstalls = { ...backgroundInstalls, [op.id]: chosen?.name ?? op.id };
    }
    if (chosen) selectApp(chosen.id);
    onchanged();
    onnavigate?.("apps");
  }}
>
  {#snippet form()}
    <div class="install-form">
      <div class="aligned-grid">
        {#if targets.length > 1}
          <label class="field-label" for="install-pool">
            <span>{t("apps-pool")}</span>
            <span class="hint">{t("apps-pool-hint")}</span>
          </label>
          <div class="field-control">
            <select id="install-pool" class="grid-input" bind:value={pool}>
              {#each targets as p (p.name)}
                <option value={p.name}>{p.label}</option>
              {/each}
            </select>
          </div>
        {:else if targets.length === 1}
          <div class="field-label">
            <span>{t("apps-pool")}</span>
            <span class="hint">{t("apps-pool-hint")}</span>
          </div>
          <div class="field-control">
            <span class="pool-summary mono">{targets[0].label}</span>
          </div>
        {/if}

        {#if hasExistingData}
          <label class="field-label" for="install-existing-data">
            <span>{t("apps-existing-data-label")}</span>
            <span class="hint">{t("apps-existing-data-hint")}</span>
          </label>
          <div class="field-control">
            <select id="install-existing-data" class="grid-input" bind:value={existingData} onchange={() => (confirmFresh = false)}>
              <option value="reuse">{t("apps-existing-data-reuse")}</option>
              <option value="fresh">{t("apps-existing-data-fresh")}</option>
            </select>
            {#if existingData === "fresh"}
              <label class="existing-confirm">
                <input type="checkbox" bind:checked={confirmFresh} />
                <span>{t("apps-existing-data-fresh-confirm")}</span>
              </label>
            {/if}
          </div>
        {/if}

        {#each shareStorage as s (s.key)}
          {@const options = sharesFor(s.access, s.suggestedShare)}
          <label class="field-label" for="install-share-{s.key}">
            <span>{s.label}</span>
            <span class="hint">{t(s.access === "rw" ? "apps-share-rw" : "apps-share-ro")}</span>
          </label>
          <div class="field-control">
            {#if options.length}
              <select id="install-share-{s.key}" class="grid-input" bind:value={shareChoice[s.key]}>
                {#each options as opt (opt.value)}
                  <option value={opt.value}>{opt.label}</option>
                {/each}
              </select>
            {:else}
              <p class="error">{t("apps-share-missing", { label: s.label })}</p>
            {/if}
          </div>
        {/each}

        {#if details && details.permissions.gpu === "optional"}
          <div class="field-label">
            <span>{t("apps-gpu")}</span>
            <span class="hint">{details.gpuAvailable ? t("apps-gpu-hint") : t("apps-gpu-none")}</span>
          </div>
          <div class="field-control switch-cell">
            <Switch label={t("apps-gpu")} bind:checked={gpu} disabled={!details.gpuAvailable} />
          </div>
        {/if}

        {#if details && details.permissions.coral === "optional"}
          <div class="field-label">
            <span>{t("apps-coral")}</span>
            <span class="hint">{details.coralAvailable ? t("apps-coral-hint") : t("apps-coral-none")}</span>
          </div>
          <div class="field-control switch-cell">
            <Switch label={t("apps-coral")} bind:checked={coral} disabled={!details.coralAvailable} />
          </div>
        {/if}

        {#if details && details.permissions.macvlan}
          <label class="field-label" for="install-lan">
            <span>{t("apps-macvlan-address")}</span>
            <span class="hint">{t("apps-macvlan-hint")}</span>
          </label>
          <div class="field-control">
            <input id="install-lan" class="grid-input" type="text" bind:value={lanAddress} placeholder="192.168.1.50" />
          </div>
        {/if}
      </div>

      <div class="advanced-box">
        <button
          type="button"
          class="advanced-toggle"
          aria-expanded={advancedOpen}
          onclick={() => (advancedOpen = !advancedOpen)}
        >
          <span>
            <strong>{t("apps-advanced-title")}</strong>
            <span class="hint">{t("apps-advanced-subtitle")}</span>
          </span>
          <Icon name={advancedOpen ? "chevron-down" : "chevron-right"} size={16} />
        </button>

        {#if advancedOpen}
          <div class="advanced-body">
            <AdvancedDockerSettings
              bind:draft={installDraft}
              {details}
              shares={storage.shares}
              validation={installValidation}
              bind:createShares
              allowCreateShares={true}
            />
          </div>
        {/if}
      </div>
    </div>
  {/snippet}
</ChangeDialog>

<!-- Restore failure dialogs -->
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
      }}>{t("apps-restore-retry-ask")}</Button>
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
  title={t(`apps-${action}-title`, { name: selected?.name ?? "" })}
  confirm={t(`apps-${action}`)}
  done={t(`apps-${action}-done`, { name: selected?.name ?? "" })}
  request={() => (selected ? { operation: "app-control", params: { id: selected.id, action } } : null)}
  ondone={() => onchanged()}
/>

<ChangeDialog
  bind:open={updateOpen}
  datasetName={displayDataset}
  title={t("apps-update-title", { name: selected?.name ?? "" })}
  confirm={t("apps-update")}
  confirmFor={(op) => ((op.plan.expansions as unknown[] | undefined)?.length ? t("apps-update-allow") : undefined)}
  done={t("apps-updated", { name: selected?.name ?? "" })}
  request={() =>
    selected
      ? { operation: "app-update", params: { id: selected.id, acceptPermissions: selected.updateExpansions.length > 0 } }
      : null}
  ondone={() => onchanged(true)}
/>

<ChangeDialog
  bind:open={removeOpen}
  datasetName={displayDataset}
  title={t("apps-remove-title", { name: selected?.name ?? "" })}
  confirm={t("apps-remove")}
  destructive
  done={t("apps-removed", { name: selected?.name ?? "" })}
  request={() => (selected ? { operation: "app-remove", params: { id: selected.id, keepData } } : null)}
  ondone={() => onchanged()}
>
  {#snippet form()}
    <div class="line">
      <span>{t("apps-keep-data")}<span class="hint">{t(keepData ? "apps-keep-data-hint" : "apps-delete-data-hint", { dataset: selected ? displayDataset(selected.dataset) : "" })}</span></span>
      <Switch label={t("apps-keep-data")} bind:checked={keepData} />
    </div>
  {/snippet}
</ChangeDialog>

<Dialog bind:open={stopOpen} title={t("apps-stop-title", { name: customApp?.plan.stack.name ?? "" })} dismissible={!changing}>
  <p>{t("custom-app-stop-hint")}</p>
  {#if changeError}<p class="error" role="alert">{changeError}</p>{/if}
  {#snippet actions()}
    <Button autofocus disabled={changing} onclick={() => (stopOpen = false)}>{t("cancel")}</Button>
    <Button variant="primary" disabled={changing} onclick={() => changeCustom("stop")}>{t("apps-stop")}</Button>
  {/snippet}
</Dialog>

<Dialog bind:open={removeCustomOpen} title={t("apps-remove-title", { name: customApp?.plan.stack.name ?? "" })} dismissible={!changing}>
  <p>{t("ui-custom-apps-stop-and-remove-the-containers-and")}</p>
  {#if customApp?.plan.full}
    <p>{t("ui-custom-apps-full-access-data-stays-on-the")}</p>
  {:else if customApp}
    <div class="line">
      <span>{t("apps-keep-data")}<span class="hint">{keepCustomData ? t("custom-app-keep-data-hint", { pool: homeLabel(homes, customApp.plan.stack.pool) }) : t("custom-app-delete-data-hint")}</span></span>
      <Switch label={t("apps-keep-data")} bind:checked={keepCustomData} disabled={changing} />
    </div>
  {/if}
  {#if changeError}<p class="error" role="alert">{changeError}</p>{/if}
  {#snippet actions()}
    <Button autofocus disabled={changing} onclick={() => (removeCustomOpen = false)}>{t("cancel")}</Button>
    <Button variant="destructive" disabled={changing} onclick={() => changeCustom("remove")}>{t("apps-remove")}</Button>
  {/snippet}
</Dialog>

<ChangeDialog
  bind:open={configureConfirmOpen}
  title={t("apps-settings-title", { name: selected?.name ?? "" })}
  confirm={t("apps-settings-confirm")}
  done={t("apps-settings-done", { name: selected?.name ?? "" })}
  request={configureRequest}
  ondone={() => onchanged()}
/>

<ChangeDialog
  bind:open={imageCheckOpen}
  title={t("apps-adv-image-check")}
  confirm={t("apps-settings-confirm")}
  done={t("apps-settings-done", { name: selected?.name ?? "" })}
  nothingToChange={t("apps-adv-image-newest")}
  request={imageCheckRequest}
  ondone={() => onchanged()}
/>

<ChangeDialog
  bind:open={policyOpen}
  title={t("apps-auto-updates-title", { name: selected?.name ?? "" })}
  confirm={t("apps-auto-updates-save")}
  done={t("apps-auto-updates-done", { name: selected?.name ?? "" })}
  request={() => (selected ? { operation: "app-update-policy", params: { id: selected.id, policy: updatePolicy } } : null)}
  ondone={() => onchanged()}
/>

<ChangeDialog
  bind:open={moveOpen}
  datasetName={displayDataset}
  title={t("apps-move-title", { name: selected?.name ?? "" })}
  confirm={t("apps-move-confirm")}
  done={t("apps-move-done", { name: selected?.name ?? "" })}
  request={() => (selected && movePool ? { operation: "app-move", params: { id: selected.id, pool: movePool } } : null)}
  ondone={() => onchanged(true)}
/>

<Dialog bind:open={viewerOpen} title={t("apps-screenshots")} wide>
  {#if chosen && viewing !== null}
    <img
      class="large"
      src={screenshotUrl(chosen.id, viewing)}
      alt={t("apps-screenshot-n", { n: viewing + 1, name: chosen.name })}
    />
  {/if}
  {#snippet actions()}
    {#if details && viewing !== null && details.screenshots > 1}
      {@const count = details.screenshots}
      <Button icon="chevron-left" onclick={() => (viewing = ((viewing ?? 0) + count - 1) % count)}>
        {t("apps-screenshot-previous")}
      </Button>
      <Button icon="chevron-right" onclick={() => (viewing = ((viewing ?? 0) + 1) % count)}>
        {t("apps-screenshot-next")}
      </Button>
    {/if}
    <Button autofocus onclick={() => (viewerOpen = false)}>{t("close")}</Button>
  {/snippet}
</Dialog>

<style>
  /* --- Installed Apps: V1 Clean Tabbed Inspector (Master-Detail Split Workspace) --- */
  .split-workspace {
    display: grid;
    grid-template-columns: 340px minmax(0, 1fr);
    flex: 1;
    min-height: 0;
    height: 100%;
    overflow: hidden;
  }
  .master-pane {
    display: flex;
    flex-direction: column;
    min-height: 0;
    border-inline-end: var(--enz-stroke-hairline) solid var(--enz-border);
    background: var(--enz-surface-alt, var(--enz-surface));
  }
  .master-header {
    display: flex;
    flex-direction: column;
    gap: var(--enz-space-4);
    padding: var(--enz-space-7) var(--enz-space-6) var(--enz-space-5);
    border-bottom: var(--enz-stroke-hairline) solid var(--enz-border);
  }
  .master-title-row {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--enz-space-3);
  }
  .workspace-title {
    margin: 0;
    font-size: var(--enz-text-title2);
    font-weight: var(--enz-weight-semibold);
  }
  .workspace-sub {
    margin: 2px 0 0;
    font-size: var(--enz-text-label);
    color: var(--enz-text-muted);
  }
  .master-links {
    display: flex;
    gap: var(--enz-space-2);
  }
  .filter-pills {
    display: flex;
    flex-wrap: wrap;
    gap: var(--enz-space-2);
  }
  .filter-pill {
    border: 0;
    background: transparent;
    color: var(--enz-text-muted);
    border-radius: var(--enz-shape-badge);
    padding: 4px 10px;
    font: inherit;
    font-size: var(--enz-text-footnote);
    cursor: pointer;
  }
  .filter-pill:hover {
    background: var(--enz-surface-hover);
    color: var(--enz-text);
  }
  .filter-pill.active {
    background: var(--enz-sidebar-selected-bg);
    color: var(--enz-sidebar-selected-ink);
    font-weight: var(--enz-weight-semibold);
  }
  .master-scroll {
    flex: 1;
    overflow-y: auto;
    padding: var(--enz-space-4);
  }
  .app-list {
    display: flex;
    flex-direction: column;
    gap: var(--enz-space-2);
    outline: none;
  }
  .app-row {
    display: flex;
    align-items: flex-start;
    gap: var(--enz-space-4);
    width: 100%;
    padding: var(--enz-space-4);
    border: var(--enz-stroke-hairline) solid transparent;
    border-radius: var(--enz-shape-card);
    background: transparent;
    color: var(--enz-text);
    font: inherit;
    text-align: start;
    cursor: pointer;
  }
  .app-row:hover {
    background: var(--enz-surface-hover);
  }
  .app-row.selected {
    background: var(--enz-surface);
    border-color: var(--enz-border);
    box-shadow: var(--enz-elevation-1);
  }
  .row-copy {
    display: flex;
    flex-direction: column;
    gap: 3px;
    min-width: 0;
    flex: 1;
  }
  .row-top {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--enz-space-2);
  }
  .row-name {
    font-weight: var(--enz-weight-semibold);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .row-meta {
    font-size: var(--enz-text-footnote);
    color: var(--enz-text-muted);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .row-badges {
    display: flex;
    flex-wrap: wrap;
    gap: var(--enz-space-2);
    margin-top: 2px;
  }
  .status-dot {
    width: 8px;
    height: 8px;
    border-radius: 50%;
    flex: none;
    background: var(--enz-text-muted);
  }
  .dot-success { background: var(--enz-success, #22c55e); }
  .dot-error { background: var(--enz-error, #ef4444); }
  .dot-accent { background: var(--enz-accent); }
  .master-pane .row-badges :global(.badge.neutral) { background: var(--enz-overlay-hover); }
  .custom-error {
    display: flex;
    gap: var(--enz-space-4);
    margin-bottom: var(--enz-space-4);
    padding: var(--enz-space-5);
    border-radius: var(--enz-shape-card);
    background: var(--enz-danger-soft);
  }
  .custom-error > div { display: flex; flex-direction: column; align-items: flex-start; gap: var(--enz-space-2); }
  .restore-group {
    margin-bottom: var(--enz-space-5);
  }
  .group-label {
    font-size: var(--enz-text-footnote);
    font-weight: var(--enz-weight-semibold);
    color: var(--enz-text-muted);
    padding: 0 var(--enz-space-3) var(--enz-space-2);
  }
  .empty-rail,
  .empty-detail {
    display: flex;
    flex-direction: column;
    align-items: center;
    justify-content: center;
    text-align: center;
    gap: var(--enz-space-3);
    padding: var(--enz-space-12) var(--enz-space-6);
    color: var(--enz-text-muted);
  }
  .empty-title {
    margin: 0;
    color: var(--enz-text);
    font-weight: var(--enz-weight-semibold);
  }

  /* Detail Inspector */
  .detail-pane {
    display: flex;
    flex-direction: column;
    min-width: 0;
    min-height: 0;
    overflow-y: auto;
    padding: var(--enz-space-8) var(--enz-space-10) var(--enz-space-13);
    gap: var(--enz-space-6);
  }
  .mobile-back {
    display: none;
  }
  .detail-header {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: space-between;
    gap: var(--enz-space-5);
  }
  .detail-identity {
    display: flex;
    align-items: center;
    gap: var(--enz-space-5);
    min-width: 0;
  }
  .detail-heading {
    min-width: 0;
  }
  .detail-title-row {
    display: flex;
    align-items: center;
    gap: var(--enz-space-3);
    flex-wrap: wrap;
  }
  .detail-title-row h2 {
    margin: 0;
    font-size: var(--enz-text-title2);
    font-weight: var(--enz-weight-semibold);
  }
  .detail-actions {
    display: flex;
    flex-wrap: wrap;
    gap: var(--enz-space-3);
  }
  .update-banner {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--enz-space-5);
    padding: var(--enz-space-5) var(--enz-space-6);
    border-radius: var(--enz-shape-card);
    background: var(--enz-sidebar-selected-bg);
    color: var(--enz-text);
  }
  .update-copy {
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  .expansion-list {
    margin: 4px 0 0;
    padding-inline-start: 18px;
    font-size: var(--enz-text-footnote);
  }
  .tab-bar {
    display: flex;
    gap: var(--enz-space-6);
    border-bottom: var(--enz-stroke-hairline) solid var(--enz-border);
  }
  .tab-btn {
    border: 0;
    border-bottom: 2px solid transparent;
    background: transparent;
    color: var(--enz-text-muted);
    padding: var(--enz-space-3) 2px var(--enz-space-4);
    font: inherit;
    font-weight: var(--enz-weight-medium, 500);
    cursor: pointer;
    margin-bottom: -1px;
  }
  .tab-btn:hover {
    color: var(--enz-text);
  }
  .tab-btn.active {
    color: var(--enz-accent);
    border-bottom-color: var(--enz-accent);
    font-weight: var(--enz-weight-semibold);
  }
  .detail-body {
    display: flex;
    flex-direction: column;
    gap: var(--enz-space-8);
    max-width: 920px;
  }
  .detail-pane :global(.inspector-section) {
    display: flex;
    flex-direction: column;
    gap: var(--enz-space-4);
  }
  .section-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--enz-space-4);
  }
  .window-pills {
    display: flex;
    gap: 4px;
    background: var(--enz-surface);
    padding: 3px;
    border-radius: var(--enz-shape-badge);
    border: var(--enz-stroke-hairline) solid var(--enz-border);
  }
  .win-pill {
    border: 0;
    background: transparent;
    color: var(--enz-text-muted);
    font: inherit;
    font-size: var(--enz-text-footnote);
    padding: 2px 10px;
    border-radius: var(--enz-shape-badge);
    cursor: pointer;
  }
  .win-pill.active {
    background: var(--enz-sidebar-selected-bg);
    color: var(--enz-sidebar-selected-ink);
    font-weight: var(--enz-weight-semibold);
  }
  .metrics-grid {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(200px, 1fr));
    gap: var(--enz-space-4);
  }
  .metric-card {
    display: flex;
    flex-direction: column;
    gap: var(--enz-space-3);
    padding: var(--enz-space-5);
    border-radius: var(--enz-shape-card);
    background: var(--enz-surface);
    border: var(--enz-stroke-hairline) solid var(--enz-border);
  }
  .metric-top {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--enz-space-2);
  }
  .metric-label {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    font-size: var(--enz-text-label);
    color: var(--enz-text-muted);
  }
  .metric-value {
    font-size: var(--enz-text-body);
    font-weight: var(--enz-weight-semibold);
    font-variant-numeric: tabular-nums;
  }
  .metric-spark {
    min-height: 36px;
    display: flex;
    align-items: center;
  }
  .spark-empty {
    font-size: var(--enz-text-footnote);
    color: var(--enz-text-muted);
  }
  .metric-foot {
    display: flex;
    justify-content: space-between;
    font-size: var(--enz-text-footnote);
    color: var(--enz-text-muted);
    font-variant-numeric: tabular-nums;
  }
  .detail-pane :global(.kv-card) {
    display: flex;
    flex-direction: column;
    border-radius: var(--enz-shape-card);
    background: var(--enz-surface);
    border: var(--enz-stroke-hairline) solid var(--enz-border);
    overflow: hidden;
  }
  .detail-pane :global(.kv-row) {
    display: grid;
    grid-template-columns: 150px minmax(0, 1fr);
    align-items: center;
    gap: var(--enz-space-4);
    padding: var(--enz-space-4) var(--enz-space-5);
    border-bottom: var(--enz-stroke-hairline) solid var(--enz-border);
  }
  .detail-pane :global(.kv-row:last-child) {
    border-bottom: 0;
  }
  .detail-pane :global(.kv-key) {
    font-size: var(--enz-text-label);
    color: var(--enz-text-muted);
  }
  .detail-pane :global(.kv-val) {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: var(--enz-space-3);
    min-width: 0;
    overflow-wrap: anywhere;
  }
  .detail-pane :global(.kv-val a) {
    color: var(--enz-accent);
    text-decoration: none;
  }
  .detail-pane :global(.kv-val a:hover) {
    text-decoration: underline;
  }
  .copy-btn {
    border: var(--enz-stroke-hairline) solid var(--enz-border);
    background: transparent;
    color: var(--enz-text-muted);
    border-radius: var(--enz-shape-badge);
    padding: 2px 8px;
    font: inherit;
    font-size: var(--enz-text-footnote);
    cursor: pointer;
  }
  .copy-btn:hover {
    background: var(--enz-surface-hover);
    color: var(--enz-text);
  }
  .subview-wrap {
    padding: var(--enz-space-6) var(--enz-space-10) var(--enz-space-13);
    display: flex;
    flex-direction: column;
    gap: var(--enz-space-6);
    overflow-y: auto;
    flex: 1;
  }
  .subview-bar {
    display: flex;
  }

  /* --- App Store: B2 Visual Store Showcase --- */
  .store-controls {
    display: flex;
    flex-direction: column;
    gap: var(--enz-space-5);
  }
  .store-search {
    max-width: 440px;
  }
  .chips {
    display: flex;
    flex-wrap: wrap;
    gap: var(--enz-space-3);
  }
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
  .chip.on {
    border-color: transparent;
    background: var(--enz-sidebar-selected-bg);
    color: var(--enz-sidebar-selected-ink);
    font-weight: var(--enz-weight-semibold);
  }
  .spotlight {
    display: grid;
    grid-template-columns: minmax(0, 1fr) minmax(280px, 440px);
    gap: var(--enz-space-7);
    align-items: center;
    padding: var(--enz-space-7);
    border-radius: var(--enz-shape-dialog);
    background: var(--enz-surface);
    border: var(--enz-stroke-hairline) solid var(--enz-border);
  }
  .spotlight-copy {
    display: flex;
    flex-direction: column;
    gap: var(--enz-space-4);
  }
  .spotlight-eyebrow {
    font-size: var(--enz-text-footnote);
    font-weight: var(--enz-weight-semibold);
    text-transform: uppercase;
    letter-spacing: 0.04em;
    color: var(--enz-accent);
  }
  .spotlight-title {
    display: flex;
    align-items: center;
    gap: var(--enz-space-4);
  }
  .spotlight-title h2 {
    margin: 0;
    font-size: var(--enz-text-title2);
    font-weight: var(--enz-weight-semibold);
  }
  .spotlight-summary {
    margin: 0;
    color: var(--enz-text-muted);
    line-height: 1.5;
  }
  .spotlight-actions {
    display: flex;
    gap: var(--enz-space-3);
    margin-top: var(--enz-space-2);
  }
  .spotlight-media {
    padding: 0;
    border: var(--enz-stroke-hairline) solid var(--enz-border);
    border-radius: var(--enz-shape-card);
    overflow: hidden;
    aspect-ratio: 16 / 9;
    background: var(--enz-surface-alt, var(--enz-surface));
    cursor: pointer;
  }
  .spotlight-media img {
    display: block;
    width: 100%;
    height: 100%;
    object-fit: cover;
  }
  .store-grid {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(260px, 1fr));
    gap: var(--enz-space-6);
  }
  .store-card {
    display: flex;
    flex-direction: column;
    padding: 0;
    border: var(--enz-stroke-hairline) solid var(--enz-border);
    border-radius: var(--enz-shape-card);
    background: var(--enz-surface);
    color: inherit;
    font: inherit;
    text-align: start;
    overflow: hidden;
    cursor: pointer;
    transition: background var(--enz-motion-fast, 120ms) ease;
  }
  .store-card:hover {
    background: var(--enz-surface-hover);
  }
  .store-card:focus-visible {
    outline: var(--enz-stroke-focus-ring) solid var(--enz-focus-ring);
  }
  .store-thumb {
    position: relative;
    aspect-ratio: 16 / 9;
    width: 100%;
    background: linear-gradient(135deg, var(--enz-surface-alt, var(--enz-overlay-hover)), var(--enz-sidebar-selected-bg));
    overflow: hidden;
  }
  .store-thumb img {
    display: block;
    width: 100%;
    height: 100%;
    object-fit: cover;
  }
  .shot-fallback {
    display: grid;
    place-items: center;
    width: 100%;
    height: 100%;
  }
  .thumb-icon {
    position: absolute;
    left: var(--enz-space-4);
    bottom: var(--enz-space-3);
    border-radius: 10px;
    box-shadow: var(--enz-elevation-2);
  }
  .store-body {
    display: flex;
    flex-direction: column;
    gap: var(--enz-space-2);
    padding: var(--enz-space-5);
    flex: 1;
  }
  .store-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--enz-space-2);
  }
  .name { font-weight: var(--enz-weight-semibold); }
  .summary { color: var(--enz-text-muted); font-size: var(--enz-text-label); line-height: 1.4; }
  .badges { display: flex; flex-wrap: wrap; gap: var(--enz-space-2); margin-top: auto; padding-top: var(--enz-space-2); }
  .category { font-size: var(--enz-text-label); color: var(--enz-text-muted); line-height: 20px; }

  /* --- Tidy Aligned Install & Advanced Settings Form --- */
  .install-form {
    display: flex;
    flex-direction: column;
    gap: var(--enz-space-6);
    color: var(--enz-text);
  }
  .aligned-grid {
    display: grid;
    grid-template-columns: 200px minmax(0, 1fr);
    gap: var(--enz-space-5) var(--enz-space-6);
    align-items: start;
  }
  .field-label {
    display: flex;
    flex-direction: column;
    gap: 2px;
    padding-top: 7px;
    font-size: var(--enz-text-label);
    font-weight: var(--enz-weight-medium, 500);
    color: var(--enz-text);
  }
  .field-control {
    display: flex;
    flex-direction: column;
    gap: var(--enz-space-2);
    min-width: 0;
  }
  .switch-cell {
    padding-top: 6px;
    align-items: flex-start;
  }
  .grid-input {
    width: 100%;
    box-sizing: border-box;
    height: 36px;
    padding: 0 var(--enz-space-4);
    border: var(--enz-stroke-hairline) solid var(--enz-field-border, var(--enz-border));
    border-radius: var(--enz-shape-field, 8px);
    background: var(--enz-field-bg, var(--enz-surface));
    color: var(--enz-text);
    font: inherit;
    font-size: var(--enz-text-label);
  }
  .grid-input:focus {
    outline: var(--enz-stroke-focus-ring) solid var(--enz-focus-ring);
    outline-offset: -1px;
  }
  .grid-input.invalid {
    border-color: var(--enz-error);
  }
  .field-error {
    margin: 0;
    font-size: var(--enz-text-footnote);
    color: var(--enz-error);
  }
  .advanced-box {
    border: var(--enz-stroke-hairline) solid var(--enz-border);
    border-radius: var(--enz-shape-card);
    overflow: hidden;
    background: var(--enz-surface);
  }
  .advanced-toggle {
    display: flex;
    align-items: center;
    justify-content: space-between;
    width: 100%;
    padding: var(--enz-space-4) var(--enz-space-5);
    border: 0;
    background: transparent;
    color: var(--enz-text);
    font: inherit;
    text-align: start;
    cursor: pointer;
  }
  .advanced-toggle:hover {
    background: var(--enz-surface-hover);
  }
  .advanced-toggle > span {
    display: flex;
    flex-direction: column;
    gap: 2px;
  }
  .advanced-body {
    padding: var(--enz-space-5);
    border-top: var(--enz-stroke-hairline) solid var(--enz-border);
  }
  .env-col {
    display: flex;
    flex-direction: column;
    gap: var(--enz-space-3);
  }
  .env-row {
    display: grid;
    grid-template-columns: minmax(0, 1fr) minmax(0, 1.3fr) 32px;
    gap: var(--enz-space-2);
    align-items: center;
  }
  .env-remove {
    display: inline-grid;
    place-items: center;
    width: 32px;
    height: 32px;
    border: var(--enz-stroke-hairline) solid var(--enz-border);
    border-radius: var(--enz-shape-field, 8px);
    background: transparent;
    color: var(--enz-text-muted);
    cursor: pointer;
  }
  .env-remove:hover {
    color: var(--enz-error);
    background: var(--enz-surface-hover);
  }

  /* Shared dialog / detail styles */
  .mono { font-family: var(--enz-font-mono); }
  .shots { display: flex; gap: var(--enz-space-4); overflow-x: auto; scroll-snap-type: x mandatory; padding-bottom: var(--enz-space-2); }
  .shot { flex: none; padding: 0; border: 0; border-radius: var(--enz-shape-card); overflow: hidden; background: var(--enz-surface-alt); cursor: zoom-in; scroll-snap-align: start; }
  .shot:only-child { flex: 1; }
  .shot img { display: block; height: 220px; width: auto; max-width: 520px; object-fit: cover; }
  .shot:only-child img { width: 100%; max-width: none; height: auto; max-height: 360px; object-fit: contain; }
  .large { display: block; width: 100%; height: auto; max-height: 70vh; object-fit: contain; border-radius: var(--enz-shape-card); }
  .details { display: flex; flex-direction: column; gap: var(--enz-space-5); color: var(--enz-text); }
  .details p { margin: 0; }
  .head { display: flex; gap: var(--enz-space-5); align-items: center; }
  .head h2 { margin: 0 0 var(--enz-space-1); font-size: var(--enz-text-title3); font-weight: var(--enz-weight-semibold); }
  .head .meta { margin: 0; }
  .meta { color: var(--enz-text-muted); font-size: var(--enz-text-label); margin: 0; }
  h3 { margin: 0; font-size: var(--enz-text-footnote); font-weight: var(--enz-weight-semibold); color: var(--enz-text-muted); text-transform: uppercase; letter-spacing: 0.03em; }
  ul { margin: 0; padding-inline-start: var(--enz-space-8); display: flex; flex-direction: column; gap: var(--enz-space-2); }
  .info { margin: 0; padding: var(--enz-space-4) var(--enz-space-5); border-radius: var(--enz-shape-row); background: var(--enz-overlay-hover); color: var(--enz-text); }
  .details a { color: var(--enz-accent); }
  .form { display: flex; flex-direction: column; gap: var(--enz-space-6); color: var(--enz-text); }
  .line { display: flex; align-items: center; justify-content: space-between; gap: var(--enz-space-6); color: var(--enz-text); }
  .line > span { display: flex; flex-direction: column; gap: var(--enz-space-1); }
  .hint { font-size: var(--enz-text-footnote); color: var(--enz-text-muted); font-weight: 400; }
  .error { margin: 0; color: var(--enz-error); }
  .hint-line { margin: var(--enz-space-3) 0 0; color: var(--enz-text-muted); }
  .technical { margin-top: var(--enz-space-5); color: var(--enz-text-muted); }
  .technical summary { cursor: pointer; }
  .technical p { margin: var(--enz-space-3) 0 0; font-family: var(--enz-font-mono); font-size: var(--enz-text-label); overflow-wrap: anywhere; white-space: pre-wrap; }
  .logs { margin: 0; max-height: 55vh; overflow: auto; padding: var(--enz-space-5); border-radius: var(--enz-shape-row); background: var(--enz-surface); border: var(--enz-stroke-hairline) solid var(--enz-border); color: var(--enz-text); font-size: var(--enz-text-label); white-space: pre-wrap; word-break: break-all; }

  @media (max-width: 860px) {
    .split-workspace {
      grid-template-columns: 1fr;
    }
    .split-workspace:not(.mobile-detail) .detail-pane {
      display: none;
    }
    .split-workspace.mobile-detail .master-pane {
      display: none;
    }
    .mobile-back {
      display: flex;
    }
    .detail-pane {
      padding: var(--enz-space-5) var(--enz-space-5) var(--enz-space-11);
    }
    .spotlight {
      grid-template-columns: 1fr;
    }
    .aligned-grid {
      grid-template-columns: 1fr;
      gap: var(--enz-space-2);
    }
    .field-label {
      padding-top: var(--enz-space-3);
    }
    .detail-pane :global(.kv-row) {
      grid-template-columns: 1fr;
      gap: 4px;
    }
  }
  .existing-confirm { display: flex; align-items: center; gap: 8px; margin-top: 8px; font-size: var(--enz-text-footnote); color: var(--enz-error); }
</style>
