<script lang="ts">
  import { untrack } from "svelte";
  import ContainerTools from "./ContainerTools.svelte";
  import FirstLogin from "./FirstLogin.svelte";
  import { usage, totals } from "./usage";
  import Choice from "../../lib/backups/Choice.svelte";
  import { appPoolOrder, equivalent, homeOptions, protection, level } from "../../lib/storage/homes";
  import WorkloadHomes, { deletedPool, homeLabel, type Home } from "../../lib/storage/WorkloadHomes.svelte";
  import Backups from "./Backups.svelte";
  import AdvancedDockerSettings from "./AdvancedDockerSettings.svelte";
  import CustomApps from "./CustomApps.svelte";
  import CustomDetail from "./CustomDetail.svelte";
  import KeptData from "./KeptData.svelte";
  import { mainImage, pages, publisher, send, stateTone, type CustomApp, type Inventory, type Task } from "./custom";
  import { api, screenshotUrl, type HistoryReply } from "../../lib/api/client";
  import type { AppDetails } from "../../lib/api/generated/AppDetails";
  import type { AppsOverview } from "../../lib/api/generated/AppsOverview";
  import type { CatalogueApp } from "../../lib/api/generated/CatalogueApp";
  import type { InstalledApp } from "../../lib/api/generated/InstalledApp";
  import type { StorageOverview } from "../../lib/api/generated/StorageOverview";
  import AppPicture from "../../lib/apps/AppPicture.svelte";
  import AppTile from "../../lib/apps/AppTile.svelte";
  import {
    advancedConfigToDraft,
    emptyAdvancedDraft,
    extractAppSeries,
    featuredApp,
    filterCatalogue,
    filterInstalled,
    sameAppVersion,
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
  import { Badge, Button, Dialog, Icon, PageHeader, Question, Row, SearchField, Section, Segmented, SelectField, Sparkline, SplitView, Switch, TextField, showToast } from "../../lib/ui";
  import { pollVisible } from "../../lib/poll";

  let {
    mode = "installed",
    server,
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
    openInstalled,
    onnavigate,
  }: {
    mode?: "installed" | "store";
    server: string;
    resetTick?: number;
    apps: AppsOverview;
    storage: StorageOverview;
    onchanged: (refresh?: boolean) => void;
    loadDetails?: (id: string) => Promise<AppDetails>;
    loadLogs?: (id: string) => Promise<{ logs: string }>;
    loadHistory?: (id: string, window?: string) => Promise<HistoryReply>;
    loadRestore?: () => Promise<{ phase: string; apps: Record<string, string> } | null>;
    showRestoreFailure?: string;
    show?: string;
    installId?: string;
    manageId?: string;
    openInstalled?: { id: string };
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
    return pollVisible(refreshCustom, 5000);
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
  let keptOpen = $state(false);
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
    return pollVisible(async () => {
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
        }
      }
      onchanged();
    }, 3000);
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

  let details = $state<AppDetails | null>(null);
  let pool = $state("");
  const byPreference = $derived(appPoolOrder(homes, storage, apps.defaultPool));
  function defaultHint(pools: string[], selected: string) {
    const first = homeOptions(homes, pools, [apps.defaultPool ?? ""])[0];
    if (!first) return "";
    if (apps.defaultPoolAway) return t("apps-default-fallback", { pool: apps.defaultPoolAway, chosen: first.label });
    return selected === first.value ? "" : t("apps-default-hint", { pool: first.label });
  }
  const customPools = $derived((inventory?.pools ?? [])
    .filter(name => !storage.pools.some(p => p.name === name && p.locked))
    .sort(byPreference));
  const missing = $derived(apps.unavailablePool);
  const poolNotice = $derived(missing
    ? t(storage.pools.some(p => p.name === missing && p.locked && p.lockReason !== "missing-member")
      ? "apps-pool-locked" : "apps-pool-away", { pool: homeLabel(homes, missing) })
    : t("apps-need-pool"));
  const availablePools = $derived([
    ...homes.filter(h => h.active && h.available).map(h => h.name),
    ...storage.pools.filter(p => p.kind !== "array" && !p.locked).map(p => p.name),
  ].sort(byPreference));
  const targets = $derived(homeOptions(homes, availablePools, [...(details?.existingDataPools ?? []), pool]));
  const selectedHome = $derived(homes.find(h => h.name === pool));
  const poolChoices = $derived(targets.filter((o, i) => targets.findIndex(p => samePool(p.value, o.value)) === i));
  const levels = $derived(targets.flatMap(o => homes.filter(h => h.name === o.value && h.pool === selectedHome?.pool)));
  function protectionHint(home: Home) {
    const kind = home.protection;
    const hint = kind === "fastMirror" ? t("folder-preset-superFast")
      : kind === "fast" ? t("smart-fast-help")
      : kind && home.label.includes(" · Mirror · ") ? t("folder-preset-" + kind) : "";
    const free = home.free == null ? "" : t("smart-return-free", { space: bytes(home.free) });
    return [hint, free].filter(Boolean).join(" · ");
  }
  function samePool(a: string, b: string) {
    const home = homes.find(h => h.name === a);
    return home ? homes.some(h => h.name === b && h.pool === home.pool) : a === b;
  }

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
    "pool-locked": "locked",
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
      kept: code === "pool-not-found" ? "pool" : code === "pool-locked" ? "locked" : "",
    };
  }
  let failedApp = $state<{ id: string; name: string; reason: string; details: string; kept: string } | null>(null);
  let failedOpen = $state(false);
  let retryOpen = $state(false);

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
        status: t(app.waiting ? "apps-waiting" : `apps-status-${app.status}`),
        update: Boolean(app.update),
        setupUpdate: !!app.update && sameAppVersion(app.version, app.update),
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
        setupUpdate: false,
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

  let opened: typeof openInstalled;
  $effect(() => {
    if (!openInstalled || openInstalled === opened || !entries.some((a) => a.id === openInstalled.id)) return;
    opened = openInstalled;
    untrack(() => {
      installedQuery = "";
      installedFilter = "all";
      selectApp(openInstalled.id);
    });
  });

  // Only a changed filter picks another app: one that leaves the list by itself, such as after its update, stays open.
  $effect(() => {
    installedQuery;
    installedFilter;
    untrack(() => {
      if (!filteredInstalled.length || filteredInstalled.some((a) => a.id === selectedId)) return;
      selectedId = filteredInstalled[0].id;
      activeTab = "overview";
    });
  });

  const selected = $derived(apps.installed.find((a) => a.id === selectedId) ?? null);
  const selectedInstalledId = $derived(selected?.id);
  const customApp = $derived(inventory?.apps.find((a) => a.id === selectedId) ?? null);
  const customPages = $derived(customApp?.state.code === "running" ? pages(customApp.plan.stack, server) : []);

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
  const moveTargets = $derived(homeOptions(homes, availablePools).filter(target => !equivalent(homes, target.value, selectedPool)));
  const updatePolicyOptions = $derived([
    { value: "off", label: t("apps-auto-updates-off") },
    { value: "notify", label: t("apps-auto-updates-notify") },
    { value: "auto", label: t("apps-auto-updates-auto") },
  ]);

  $effect(() => {
    if (!moveTargets.some((target) => target.value === movePool)) movePool = moveTargets[0]?.value ?? "";
  });
  $effect(() => {
    // The list is read again every few seconds: only another app resets the form.
    if (mode !== "installed" || !selectedInstalledId || activeTab !== "settings") return;
    const app = untrack(() => selected!);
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

  const poolDeletedText = (pool?: string | null) => (pool ? t("apps-pool-deleted", { pool }) : t("apps-pool-deleted-unnamed"));

  function displayDataset(dataset: string): string {
    const deleted = apps.installed.find((app) => app.poolDestroyed && app.dataset === dataset);
    if (deleted) return deletedPool(deleted.deletedPool);
    return homeLabel(homes, dataset);
  }

  async function copyUrl(url: string) {
    try {
      await navigator.clipboard.writeText(url);
      showToast("success", t("copied"));
    } catch {
      showToast("info", url);
    }
  }

  let query = $state("");
  let category = $state("all");
  const categoryLabel = (c: string) => t(`apps-category-${c}`);
  const categories = $derived(
    [...new Set(apps.catalogue.flatMap((a) => a.categories))].sort((a, b) =>
      categoryLabel(a).localeCompare(categoryLabel(b)),
    ),
  );
  const shown = $derived(filterCatalogue(apps.catalogue, query, category, categoryLabel));
  const newerApps = $derived(
    category === "all" ? apps.newerApps.filter((a) => a.name.toLowerCase().includes(query.trim().toLowerCase())) : [],
  );
  const spotlight = $derived(
    !query.trim() && category === "all" ? featuredApp(apps.catalogue, installedIds) : null,
  );
  let chosen = $state<CatalogueApp | null>(null);
  let detailsError = $state("");
  let detailsOpen = $state(false);
  let installOpen = $state(false);
  let advancedOpen = $state(false);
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
    const folders = apps.smartFolders
      .filter((f) => f.pool && (access === "ro" || f.person))
      .map((f) => ({ value: f.value, label: `${f.name} · ${f.pool}` }));
    if (suggested && !storage.shares.some((s) => s.name.toLowerCase() === suggested.toLowerCase())) {
      return [
        { value: suggested, label: t("apps-create-share-option", { name: suggested }) },
        ...existing,
        ...folders,
      ];
    }
    return [...existing, ...folders];
  };
  const folderOf = (choice: string) => apps.smartFolders.find((f) => f.value === choice);
  const shareHint = (access: string, choice: string) => {
    const person = access === "rw" && folderOf(choice)?.person;
    return person
      ? t("apps-folder-person", { person })
      : t(access === "rw" ? "apps-share-rw" : "apps-share-ro");
  };

  const usedPorts = $derived(
    apps.installed.map((a) => a.webPort).filter((p): p is number => typeof p === "number"),
  );
  let provider = $state("");
  let vpnType = $state("wireguard");
  let vpnUser = $state("");
  let vpnSecret = $state("");
  $effect(() => {
    if (!installOpen) provider = vpnUser = vpnSecret = "";
  });
  const vpn = $derived(chosen?.id === "gluetun" && details?.permissions.vpnTunnel);
  const installValidation = $derived(
    validateAdvancedDraft(vpn ? {
      ...installDraft,
      envRows: [
        ...installDraft.envRows,
        { key: "VPN_SERVICE_PROVIDER", value: provider.trim() },
        { key: "VPN_TYPE", value: vpnType },
        ...(vpnType === "wireguard" ? [{ key: "WIREGUARD_PRIVATE_KEY", value: vpnSecret.trim() }] : [
          { key: "OPENVPN_USER", value: vpnUser.trim() },
          { key: "OPENVPN_PASSWORD", value: vpnSecret },
        ]),
      ],
    } : installDraft, {
      lanPorts: details?.permissions.lanPorts,
      usedPorts,
      hostNetworkAllowed: details?.permissions.hostNetwork,
      macvlanAllowed: details?.permissions.macvlan,
      vpnApps: details?.vpnApps,
      tr: t,
    }),
  );

  function startInstall(expandAdvanced = false) {
    if (missing || !targets.length) {
      detailsOpen = true;
      return;
    }
    const kept = details?.existingDataPools ?? [];
    const options = homeOptions(homes, availablePools, kept.length ? kept : [apps.defaultPool ?? ""]);
    pool = (options.find((o) => kept.includes(o.value)) ?? options[0])?.value ?? "";
    const toCreate = new Set<string>();
    const choices: Record<string, string> = {};
    for (const s of shareStorage) {
      const match = suggestShareForStorage(s, storage.shares, apps.smartFolders);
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

  const installFacts = $derived([
    ...(chosen && shownVersion(chosen.version) ? [{ label: t("plan-app-version"), value: shownVersion(chosen.version) }] : []),
    { label: t("apps-pool"), value: targets.find((p) => p.value === pool)?.label ?? homeLabel(homes, pool) },
  ]);
  function installRequest() {
    if (vpn && (!provider.trim() || !vpnSecret.trim() || (vpnType === "openvpn" && !vpnUser.trim()))) return null;
    if (!chosen || !pool || shareStorage.some((s) => !shareChoice[s.key]) || !installValidation.valid) return null;
    if (hasExistingData && existingData === "fresh" && !confirmFresh) return null;
    const lan = lanAddress.trim();
    const existingNames = new Set(storage.shares.map((s) => s.name.toLowerCase()));
    const neededCreates = new Set<string>();
    for (const name of Object.values(shareChoice)) {
      if (name && !folderOf(name) && !existingNames.has(name.toLowerCase())) neededCreates.add(name);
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
      catalogue={[...apps.catalogue, ...apps.installed]}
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
      {server}
      {app}
      {homes}
      {part}
      onreview={(change) => startTask({ kind: "review", app, ...change })}
      onreplace={(root) => startTask({ kind: "replace", app, root })}
      onlogs={() => (activeTab = "logs")}
    />
  {/if}
{/snippet}

{#snippet storageNotice()}
  <Section>
    <Row icon="database" title={poolNotice}>
      {#snippet trailing()}
        <Button onclick={() => onnavigate?.("pools")}>{t(missing ? "ui-shares-open-pools" : "apps-create-pool")}</Button>
      {/snippet}
    </Row>
  </Section>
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
      <Section><Row icon="triangle-alert" title={t("catalogue-unavailable")} subtitle={apps.catalogueProblem} /></Section>
    {:else if apps.catalogueOldDays}
      <Section><Row icon="info" title={t("apps-catalogue-old", { days: apps.catalogueOldDays })} subtitle={t("apps-catalogue-old-hint")} /></Section>
    {/if}
    {#if missing || (!targets.length && !homes.some(h => h.available))}
      {@render storageNotice()}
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
          {#key spotlight.id}<AppPicture app={spotlight} />{/key}
        </button>
      </div>
    {/if}

    <div class="store-grid">
      {#each shown as app (app.id)}
        <button type="button" class="store-card" onclick={() => openApp(app)}>
          <AppPicture {app} lazy />
          <div class="store-body">
            <AppTile id={app.id} name={app.name} hasIcon={app.hasIcon} size={40} />
            <div class="store-text">
              <div class="store-head">
                <span class="name">{app.name}</span>
                {#if installedIds.has(app.id)}<Badge tone="success">{t("apps-badge-installed")}</Badge>{/if}
              </div>
              <span class="summary">{app.summary}</span>
              <span class="badges">
                {#if app.permissions.ai}<Badge>{t("apps-badge-ai")}</Badge>{/if}
                {#if app.permissions.gpu === "required"}<Badge>{t("apps-badge-gpu-required")}</Badge>{/if}
                {#each categories.filter((c) => c !== category && app.categories.includes(c)) as c (c)}<span class="category">{categoryLabel(c)}</span>{/each}
              </span>
            </div>
          </div>
        </button>
      {/each}
    </div>
    {#if newerApps.length}
      <Section>
        {#each newerApps as app (app.id)}
          <Row icon="package" title={app.name} subtitle={t("apps-needs-newer-server")} />
        {/each}
      </Section>
    {/if}
    {#if shown.length === 0 && newerApps.length === 0 && apps.catalogue.length > 0}
      <Section><Row icon="search" title={t("apps-no-match")} /></Section>
    {/if}
  {/key}
{:else}
  {#if subview !== "list"}
    <div class="subview-wrap">
      <div class="subview-bar">
        <Button icon="chevron-left" onclick={() => (subview = "list")}>{t("apps-back")}</Button>
      </div>
      <WorkloadHomes onchange={(next) => (homes = next)} />
        <Backups
          {homes}
          catalogue={[...apps.catalogue, ...apps.installed]}
          {onnavigate}
          {onchanged}
          onreview={(recovered) => startTask({ kind: "add", recovered })}
        />
    </div>
  {:else}
    {#if missing}{@render storageNotice()}{/if}
    <SplitView label={t("apps-installed-label")} open={mobileDetailOpen}>
      {#snippet list()}
        <div class="master-header">
          <div class="master-title-row">
            <div>
              <h1>{t("apps-title")}</h1>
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
            {#if inventory?.kept}<Button icon="database" onclick={() => (keptOpen = true)}>{t("custom-kept-title")}</Button>{/if}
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
              <Button onclick={() => { installedQuery = ""; installedFilter = "all"; }}>{t("apps-clear-filter")}</Button>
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
                      {#if app.update}<Badge tone="accent">{t(app.setupUpdate ? "apps-badge-setup" : "apps-badge-update")}</Badge>{/if}
                      {#if app.custom}<Badge>{t("ui-custom-apps-custom-supplied-by-you")}</Badge>{/if}
                      {#if app.custom?.plan.full}<Badge tone="warning">{t("custom-app-full")}</Badge>{/if}
                    </div>
                  </div>
                </button>
              {/each}
            </div>
          {/if}
        </div>
      {/snippet}

      {#if task || !entries.length || filteredInstalled.length}
      <section class="detail-pane" aria-label={t("apps-details-label")}>
        {#if task && inventory}
          {#if task.kind === "add" && (missing || !customPools.length)}
            <Button icon="chevron-left" onclick={() => endTask()}>{t("apps-back")}</Button>
            {#if !missing}{@render storageNotice()}{/if}
          {:else}
            {#key task}<CustomApps {homes} defaultHint={value => defaultHint(customPools, value)} preferred={apps.defaultPool} inventory={{ ...inventory, pools: customPools }} {task} onclose={endTask} />{/key}
          {/if}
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
                <Button target={app.plan.stack.name} variant="primary" icon="external-link" onclick={() => window.open(customPages[0].url, "_blank", "noopener,noreferrer")}>
                  {t("apps-open")}
                </Button>
              {/if}
              {#if app.desired}
                <Button target={app.plan.stack.name} icon="power" onclick={() => { changeError = ""; stopOpen = true; }}>{t("apps-stop")}</Button>
              {:else}
                <Button target={app.plan.stack.name} icon="play" onclick={() => startTask({ kind: "review", app })}>{t("apps-start")}</Button>
              {/if}
              <Button target={app.plan.stack.name} variant="destructive" icon="trash-2" onclick={() => { changeError = ""; keepCustomData = true; removeCustomOpen = true; }}>
                {t("apps-remove")}
              </Button>
            </div>
          </header>
          {#if app.poolDestroyed}<p class="hint-line" role="status">{poolDeletedText(app.deletedPool)}</p>{/if}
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
                    {t(selected.waiting ? "apps-waiting" : `apps-status-${selected.status}`)}
                  </Badge>
                </div>
                <p class="meta">{[labelled(selected.version), displayDataset(selected.dataset)].filter(Boolean).join(" · ")}</p>
              </div>
            </div>
            <div class="detail-actions">
              {#if selected.webUrl && selected.status === "running"}
                {@const url = selected.webUrl}
                <Button target={selected.name} variant="primary" icon="external-link" onclick={() => window.open(url, "_blank", "noopener,noreferrer")}>
                  {t("apps-open")}
                </Button>
              {/if}
              {#if selected.status === "installing"}
                <span class="meta" role="status">{t("apps-installing-hint")}</span>
              {:else}
                {#if selected.waiting}
                  <Button target={selected.name} icon="power" onclick={() => triggerControl("stop")}>{t("apps-stop")}</Button>
                {:else if selected.status === "stopped"}
                  <Button target={selected.name} icon="power" onclick={() => triggerControl("start")}>{t("apps-start")}</Button>
                {:else}
                  <Button target={selected.name} icon="refresh-cw" onclick={() => triggerControl("restart")}>{t("apps-restart")}</Button>
                  <Button target={selected.name} icon="power" onclick={() => triggerControl("stop")}>{t("apps-stop")}</Button>
                {/if}
                <Button target={selected.name} variant="destructive" icon="trash-2" onclick={() => { keepData = true; removeOpen = true; }}>
                  {t("apps-remove")}
                </Button>
              {/if}
            </div>
          </header>

          {#if selected.poolDestroyed}
            <p class="hint-line" role="status">{poolDeletedText(selected.deletedPool)}</p>
          {:else if selected.waiting}
            <p class="hint-line" role="status">{t(`apps-waiting-${selected.waiting}`)}</p>
          {/if}

          {#if selected.needsHttps && selected.webUrl}
            <p class="hint-line">
              {t("apps-needs-https", { app: selected.name })}
              {#if onnavigate}<button type="button" class="link" onclick={() => onnavigate("settings")}>{t("apps-needs-https-link")}</button>{/if}
            </p>
          {/if}

          {#if selected.withdrawn}
            <p class="hint-line" role="status">{t("apps-withdrawn")}</p>
          {:else if selected.needsNewerServer}
            <p class="hint-line" role="status">{t("apps-update-needs-newer-server")}</p>
          {/if}

          {#if selected.update}
            <div class="update-banner">
              <div class="update-copy">
                {#if sameAppVersion(selected.version, selected.update)}
                  <strong>{t("apps-update-setup")}</strong>
                  <span class="meta">{t("apps-update-setup-snapshot")}</span>
                {:else}
                  <strong>{shownVersion(selected.update) ? t("apps-update-to", { version: shownVersion(selected.update) }) : t("apps-badge-update")}</strong>
                  <span class="meta">{t("apps-update-snapshot")}</span>
                {/if}
                {#if selected.updateExpansions.length}
                  <ul class="expansion-list">
                    {#each selected.updateExpansions as x, i (i)}
                      <li>{describeExpansion(x)}</li>
                    {/each}
                  </ul>
                {/if}
              </div>
              <Button target={selected.name} variant="primary" icon="download" onclick={() => (updateOpen = true)}>
                {t("apps-update")}
              </Button>
            </div>
          {/if}

          {@render tabBar()}

          <div class="detail-body">
            {#if activeTab === "overview"}
              {#if selected.hasFirstPassword}
                {#key selected.id}<FirstLogin id={selected.id} added={selected.firstPasswordAdded ?? false} />{/key}
              {/if}
              {@render usageSection(selected.status === "stopped")}

              <div class="inspector-section">
                <h3>{t("apps-web-ports")}</h3>
                <div class="kv-card">
                  {#if selected.webUrl}
                    <div class="kv-row">
                      <span class="kv-key">{t("plan-app-web")}</span>
                      <span class="kv-val">
                        <a href={selected.webUrl} target="_blank" rel="noopener noreferrer">{selected.webUrl}</a>
                        <button type="button" class="copy-btn" aria-label={t("copy") + " " + t("plan-app-web") + " · " + selected.name} onclick={() => copyUrl(selected.webUrl!)}>{t("copy")}</button>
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
                      <span class="kv-val mono">{folderOf(value)?.name ?? value}</span>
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
                    <p class="meta">{t("apps-settings-hint", { dataset: displayDataset(selected.dataset) })}</p>
                    {#each configureStorage as s (s.key)}
                      {@const options = sharesFor(s.access)}
                      <SelectField
                        label={s.label}
                        bind:value={configureShares[s.key]}
                        {options}
                        hint={shareHint(s.access, configureShares[s.key])}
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
                        data-need={configureAdvancedOpen ? undefined : configureValidation.errors[0]}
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
                      <Button variant="primary" invalid={!configureValidation.valid} onclick={() => (configureConfirmOpen = true)}>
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
                      options={moveTargets}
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
      {/if}
    </SplitView>
  {/if}
{/if}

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
        {#if vpn || chosen.id === "calibre-web"}
          <h3>{t("app-needs")}</h3>
          <p class="permission"><Icon name="info" size={17} />{t(vpn ? "app-vpn" : "app-calibre")}</p>
        {/if}
        <h3>{t("apps-it-may")}</h3>
        {#each describePermissions(details.permissions) as line, i (i)}
          <p class="permission"><Icon name={i < details.permissions.storage.length ? "folder" : "shield"} size={17} />{line}</p>
        {/each}
        {#if details.permissions.capabilities.length}
          <details><summary>{t("net-advanced")}</summary><code>{details.permissions.capabilities.join(" · ")}</code></details>
        {/if}
        {#if chosen.manualMigrations}<p class="info">{t("apps-manual-migrations")}</p>{/if}
        <p class="meta">
          <a href={details.homepage} target="_blank" rel="noopener noreferrer">{t("apps-homepage")}</a> · {t("apps-licence", { licence: chosen.license })}
        </p>
        {#if (missing || (!targets.length && !homes.some(h => h.available))) && !installedIds.has(chosen.id)}
          <p class="meta">{poolNotice}</p>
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
      {#if missing}
        <Button variant="primary" onclick={() => { detailsOpen = false; onnavigate?.("pools"); }}>{t("ui-shares-open-pools")}</Button>
      {:else if !targets.length && homes.some(h => h.available)}
        <Button onclick={() => { detailsOpen = false; window.scrollTo(0, 0); }}>{t("workload-use")}</Button>
      {:else if !targets.length}
        <Button variant="primary" autofocus onclick={() => { detailsOpen = false; onnavigate?.("pools"); }}>{t("apps-create-pool")}</Button>
      {:else}
        <Button variant="primary" autofocus disabled={!details} onclick={() => startInstall(false)}>{t("apps-install")}</Button>
      {/if}
    {/if}
  {/snippet}
</Dialog>

{#snippet chosenTile(size: number)}
  {#if chosen}<AppTile id={chosen.id} name={chosen.name} hasIcon={chosen.hasIcon} {size} />{/if}
{/snippet}
{#snippet selectedTile(size: number)}
  {#if selected}<AppTile id={selected.id} name={selected.name} hasIcon={selected.hasIcon} {size} />{/if}
{/snippet}

<ChangeDialog
  bind:open={installOpen}
  mark={chosenTile}
  facts={installFacts}
  datasetName={displayDataset}
  title={t("apps-install-title", { name: chosen?.name ?? "" })}
  reviewTitle={t("apps-install-review", { name: chosen?.name ?? "" })}
  confirm={t("apps-install")}
  done={t("apps-installed-toast", { name: chosen?.name ?? "" })}
  backgroundOnSteps={["app-pull", "app-pull-wait", "app-start", "app-health"]}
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
      {#if vpn}
        <p>{t("app-vpn")}</p>
        <TextField label={t("access-keys-provider")} bind:value={provider} need />
        <Segmented label="VPN" options={[{ value: "wireguard", label: "WireGuard" }, { value: "openvpn", label: "OpenVPN" }]}
          bind:value={() => vpnType, value => { vpnSecret = ""; vpnType = value; }} />
        {#if vpnType === "openvpn"}<TextField label={t("login-name")} bind:value={vpnUser} need />{/if}
        <TextField label={t(vpnType === "wireguard" ? "app-wireguard-key" : "login-password")} type="password" autocomplete="off" bind:value={vpnSecret} need />
      {:else if chosen?.id === "calibre-web"}
        <p>{t("app-calibre")}</p>
      {/if}
      {#if targets.length > 1 || apps.defaultPoolAway}
        <SelectField label={t("apps-pool")} hint={defaultHint(availablePools, pool)}
          bind:value={() => poolChoices.find(o => samePool(o.value, pool))?.value ?? pool, v => pool = v}
          options={poolChoices.map(o => ({ value: o.value, label: homeLabel(homes, o.value) }))} />
        {#if levels.length > 1}
          <span class="field-title">{t("folder-protection")}</span>
          {#each levels as h (h.name)}
            <Choice bind:picked={pool} name="app-protection" value={h.name}
              icon={level(h).startsWith("fast") ? "zap" : "shield"} title={protection(h)}
              text={protectionHint(h)} />
          {/each}
        {/if}
      {/if}
      {#if hasExistingData}
        <div class="existing">
          <span class="field-title">{t("apps-existing-data-label")}<span class="hint">{t("apps-existing-data-hint")}</span></span>
          <Segmented
            label={t("apps-existing-data-label")}
            bind:value={() => existingData, (chosen) => { existingData = chosen as typeof existingData; confirmFresh = false; }}
            options={[{ value: "reuse", label: t("apps-existing-data-reuse") }, { value: "fresh", label: t("apps-existing-data-fresh") }]}
          />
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
        {#if options.length}
          <SelectField label={s.label} hint={shareHint(s.access, shareChoice[s.key])} bind:value={shareChoice[s.key]} {options} />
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
        <TextField label={t("apps-macvlan-address")} hint={t("apps-macvlan-hint")} bind:value={lanAddress} placeholder="192.168.1.50" autocomplete="off" />
      {/if}

      <div class="advanced-box">
        <button
          type="button"
          class="advanced-toggle"
          aria-expanded={advancedOpen}
          data-need={advancedOpen ? undefined : installValidation.errors[0]}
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
<Dialog bind:open={failedOpen} icon="triangle-alert" title={t("apps-restore-failed-title", { name: failedApp?.name ?? "" })}>
  {#if failedApp}
    <p>{t("apps-restore-failed-because", { name: failedApp.name, reason: failedApp.reason })}</p>
    <p class="hint-line">{t("apps-restore-kept")}{#if failedApp.kept} {t(`apps-restore-kept-${failedApp.kept}`)}{/if}</p>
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
  icon="rotate-ccw"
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
  icon={action === "stop" ? "square" : action === "start" ? "play" : "refresh-cw"}
  bind:open={controlOpen}
  title={t(`apps-${action}-title`, { name: selected?.name ?? "" })}
  confirm={t(`apps-${action}`)}
  done={t(`apps-${action}-done`, { name: selected?.name ?? "" })}
  request={() => (selected ? { operation: "app-control", params: { id: selected.id, action } } : null)}
  ondone={() => onchanged()}
/>

<ChangeDialog
  mark={selectedTile}
  bind:open={updateOpen}
  datasetName={displayDataset}
  title={t("apps-update-title", { name: selected?.name ?? "" })}
  confirm={t("apps-update")}
  confirmFor={(op) => ((op.plan.expansions as unknown[] | undefined)?.length ? t("apps-update-allow") : undefined)}
  done={t(selected?.advanced?.image ? "apps-updated-own-image" : "apps-updated", { name: selected?.name ?? "" })}
  request={() =>
    selected
      ? { operation: "app-update", params: { id: selected.id, acceptPermissions: selected.updateExpansions.length > 0 } }
      : null}
  ondone={() => onchanged(true)}
/>

<ChangeDialog
  mark={selectedTile}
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
    {#if selected?.poolDestroyed}
      <p class="hint">{t("plan-app-remove-local")}</p>
    {:else}
      <div class="line">
        <span>{t("apps-keep-data")}<span class="hint">{t(keepData ? "apps-keep-data-hint" : "plan-app-delete-data", { dataset: selected ? displayDataset(selected.dataset) : "" })}</span></span>
        <Switch label={t("apps-keep-data")} bind:checked={keepData} />
      </div>
    {/if}
  {/snippet}
</ChangeDialog>

<Question
  bind:open={stopOpen}
  icon="square"
  title={t("apps-stop-title", { name: customApp?.plan.stack.name ?? "" })}
  text={t("custom-app-stop-hint")}
  confirm={t("apps-stop")}
  busy={changing}
  error={changeError}
  onconfirm={() => changeCustom("stop")}
/>

<KeptData bind:open={keptOpen} {homes} onchanged={refreshCustom} />

<Question
  bind:open={removeCustomOpen}
  icon="trash-2"
  title={t("apps-remove-title", { name: customApp?.plan.stack.name ?? "" })}
  text={t(customApp?.poolDestroyed ? "plan-app-remove-local" : "ui-custom-apps-stop-and-remove-the-containers-and")}
  confirm={t("apps-remove")}
  destructive
  busy={changing}
  error={changeError}
  onconfirm={() => changeCustom("remove")}
>
  {#if customApp && !customApp.poolDestroyed}
    <div class="line">
      <span>{t("apps-keep-data")}<span class="hint">{keepCustomData ? t("custom-app-keep-data-hint", { pool: homeLabel(homes, customApp.plan.stack.pool) }) : t("custom-app-delete-data-hint")}</span></span>
      <Switch label={t("apps-keep-data")} bind:checked={keepCustomData} disabled={changing} />
    </div>
  {/if}
</Question>

<ChangeDialog
  mark={selectedTile}
  bind:open={configureConfirmOpen}
  title={t("apps-settings-title", { name: selected?.name ?? "" })}
  confirm={t("apps-settings-confirm")}
  done={t("apps-settings-done", { name: selected?.name ?? "" })}
  request={configureRequest}
  ondone={() => onchanged()}
/>

<ChangeDialog
  mark={selectedTile}
  bind:open={imageCheckOpen}
  title={t("apps-adv-image-check")}
  confirm={t("apps-settings-confirm")}
  done={t("apps-settings-done", { name: selected?.name ?? "" })}
  nothingToChange={t("apps-adv-image-newest")}
  request={imageCheckRequest}
  ondone={() => onchanged()}
/>

<ChangeDialog
  icon="refresh-cw"
  bind:open={policyOpen}
  title={t("apps-auto-updates-title", { name: selected?.name ?? "" })}
  confirm={t("apps-auto-updates-save")}
  done={t("apps-auto-updates-done", { name: selected?.name ?? "" })}
  request={() => (selected ? { operation: "app-update-policy", params: { id: selected.id, policy: updatePolicy } } : null)}
  ondone={() => onchanged()}
/>

<ChangeDialog
  mark={selectedTile}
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
  .workspace-sub {
    margin: 2px 0 0;
    font-size: var(--enz-text-label);
    color: var(--enz-text-muted);
  }
  .master-links {
    display: flex;
    flex-wrap: wrap;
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
    background: var(--enz-accent-soft);
    border-color: color-mix(in srgb, var(--enz-accent) 40%, transparent);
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
  .row-badges :global(.badge.neutral) { background: var(--enz-overlay-hover); }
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
    font-size: var(--enz-text-title);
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
    font-size: var(--enz-text-title);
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
    display: block;
    padding: 0;
    border: 0;
    border-radius: var(--enz-shape-card);
    overflow: hidden;
    background: none;
    cursor: pointer;
  }
  .spotlight-media:focus-visible { outline: var(--enz-stroke-focus-ring) solid var(--enz-focus-ring); }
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
  @media (max-width: 720px) {
    .store-grid { grid-template-columns: 1fr; }
  }
  .store-body {
    display: flex;
    gap: var(--enz-space-5);
    padding: var(--enz-space-5);
    flex: 1;
  }
  .store-text {
    min-width: 0;
    display: flex;
    flex-direction: column;
    gap: var(--enz-space-2);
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

  .install-form {
    display: flex;
    flex-direction: column;
    gap: var(--enz-space-6);
    color: var(--enz-text);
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

  .mono { font-family: var(--enz-font-mono); }
  .shots { display: flex; gap: var(--enz-space-4); overflow-x: auto; scroll-snap-type: x mandatory; padding-bottom: var(--enz-space-2); }
  .shot { flex: none; padding: 0; border: 0; border-radius: var(--enz-shape-card); overflow: hidden; background: var(--enz-surface-alt); cursor: zoom-in; scroll-snap-align: start; }
  .shot:only-child { flex: 1; }
  .shot img { display: block; height: 220px; width: auto; max-width: 520px; object-fit: cover; }
  .shot:only-child img { width: 100%; max-width: none; height: auto; max-height: 360px; object-fit: contain; }
  .large { display: block; width: 100%; height: auto; max-height: 70vh; object-fit: contain; border-radius: var(--enz-shape-card); }
  .details { display: flex; flex-direction: column; gap: var(--enz-space-5); color: var(--enz-text); }
  .permission { display: flex; gap: var(--enz-space-5); align-items: flex-start; }
  .permission :global(.icon) { flex: none; color: var(--enz-text-muted); }
  .details summary { cursor: pointer; color: var(--enz-text-muted); }
  .details code { overflow-wrap: anywhere; }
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
  .link { padding: 0; border: 0; background: none; color: var(--enz-accent); font: inherit; cursor: pointer; }
  .link:hover { text-decoration: underline; }
  .technical { margin-top: var(--enz-space-5); color: var(--enz-text-muted); }
  .technical summary { cursor: pointer; }
  .technical p { margin: var(--enz-space-3) 0 0; font-family: var(--enz-font-mono); font-size: var(--enz-text-label); overflow-wrap: anywhere; white-space: pre-wrap; }
  .logs { margin: 0; max-height: 55vh; overflow: auto; padding: var(--enz-space-5); border-radius: var(--enz-shape-row); background: var(--enz-surface); border: var(--enz-stroke-hairline) solid var(--enz-border); color: var(--enz-text); font-size: var(--enz-text-label); white-space: pre-wrap; word-break: break-all; }

  @media (max-width: 820px) {
    .mobile-back {
      display: flex;
    }
    .detail-pane {
      padding: var(--enz-space-5) var(--enz-space-5) var(--enz-space-11);
    }
    .spotlight {
      grid-template-columns: 1fr;
    }
    .detail-pane :global(.kv-row) {
      grid-template-columns: 1fr;
      gap: 4px;
    }
  }
  .existing, .field-title { display: flex; flex-direction: column; gap: var(--enz-space-2); }
  .existing-confirm { display: flex; align-items: center; gap: 8px; font-size: var(--enz-text-footnote); color: var(--enz-error); }
</style>
