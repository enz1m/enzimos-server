<script lang="ts">
  import { appPoolOrder, homeOptions, type Home } from "../lib/storage/homes";
  import RenameWarning from "../lib/settings/RenameWarning.svelte";
  import { shutdownMayStall, status as parseSmartPools } from "../lib/storage/smart";
  import { onMount, untrack } from "svelte";
  import {
    answered,
    api, ApiFailure,
    runPlanned,
    request,
    vmApi,
    type FactoryResetPreview,
    type FactoryResetResult,
    type PowerOverview,
    type SmartSettings,
    type UpsOverview,
  } from "../lib/api/client";
  import type { AiStatus } from "../lib/api/generated/AiStatus";
  import type { DeviceList } from "../lib/api/generated/DeviceList";
  import type { NotificationAgent } from "../lib/api/generated/NotificationAgent";
  import type { ServerSettings } from "../lib/api/generated/ServerSettings";
  import type { StorageOverview } from "../lib/api/generated/StorageOverview";
  import type { SystemStats } from "../lib/api/generated/SystemStats";
  import type { UpdateSchedule } from "../lib/api/generated/UpdateSchedule";
  import type { UpdateStatus } from "../lib/api/generated/UpdateStatus";
  import type { VmHost } from "../lib/api/generated/VmHost";
  import { describe, describeOperationError } from "../lib/errors";
  import { binaryBytes, bytes, relativeTime } from "../lib/format";
  import { dateLocale, availableLocales, canonicalLocale, currentLocale, setLocale, t } from "../lib/i18n";
  import Access from "../lib/settings/Access.svelte";
  import Agents from "../lib/settings/Agents.svelte";
  import AutomationAccess from "../lib/settings/AutomationAccess.svelte";
  import BootSecurity from "../lib/settings/BootSecurity.svelte";
  import BrowserCertificates from "../lib/settings/BrowserCertificates.svelte";
  import Certificate from "../lib/settings/Certificate.svelte";
  import ConfigBackup from "../lib/settings/ConfigBackup.svelte";
  import ContextRail from "../lib/settings/ContextRail.svelte";
  import DiskChecks from "../lib/settings/DiskChecks.svelte";
  import Notifications from "../lib/settings/Notifications.svelte";
  import Power from "../lib/settings/Power.svelte";
  import Sensors from "../lib/settings/Sensors.svelte";
  import SshAccess from "../lib/settings/SshAccess.svelte";
  import WayBack from "../lib/settings/WayBack.svelte";
  import UpsDialog from "../lib/settings/UpsDialog.svelte";
  import {
    SETTINGS_TABS,
    tabScrollEdges,
    canStartUpsSelfTest,
    computeTabBadges,

    localeDisplayName,
    nextScheduledInstant,
    parseSettingsTab,
    searchPlace,
    searchSettings,
    type SearchDisclosure,
    type SettingSearchEntry,
    type SettingsTab,
  } from "../lib/settings/settings";
  import ChangeDialog from "../lib/storage/ChangeDialog.svelte";
  import ZonePicker from "../lib/settings/ZonePicker.svelte";
  import { zoneLabel } from "../lib/timezones";
  import {
    Badge,
    Button,
    Dialog,
    Icon,
    Row,
    Section,
    Select,
    Switch,
    TextField,
    Segmented,
    showToast,
  } from "../lib/ui";
  import { pollVisible } from "../lib/poll";

  let {
    load = api.settings,
    save = api.setTimeZone,
    saveLocale = api.setLocale,
    renameServer = api.rename,
    loadApps = () => api.apps(false),
    loadAi = api.ai,
    loadHost = vmApi.host,
    loadStorage = api.storage,
    loadUps = api.ups,
    saveUps = api.setUps,
    testUps = api.testUps,
    loadDevices = api.devices,
    factoryResetPreview = api.factoryResetPreview,
    factoryResetApply = api.factoryResetApply,
    server = "",
    stats = null,
    updates = {},
    showUpdates = true,
    loadLogs = api.logs,
    notifications = {},
    diskChecks = {},
    powerSection = {},
    agentsSection = {},
    configBackup = {},
    onnavigate,
    initialTab,
    openTab,
    initialSearch = "",
    initialArmReset = false,
    initialResetPreview = null,
    initialAddAgent = false,
  }: {
    load?: () => Promise<ServerSettings>;
    save?: (zone: string) => Promise<void>;
    saveLocale?: (locale: string) => Promise<{ locale: string }>;
    renameServer?: typeof api.rename;
    loadApps?: () => Promise<{ plainWebPorts: boolean; defaultPool?: string; defaultPoolAway?: string }>;
    loadAi?: () => Promise<AiStatus>;
    loadHost?: () => Promise<VmHost>;
    loadStorage?: () => Promise<StorageOverview>;
    loadUps?: () => Promise<UpsOverview>;
    saveUps?: typeof api.setUps;
    testUps?: () => Promise<{ accepted: boolean }>;
    loadDevices?: () => Promise<DeviceList>;
    factoryResetPreview?: (hostname: string, password: string) => Promise<FactoryResetPreview>;
    factoryResetApply?: (hostname: string, password: string) => Promise<FactoryResetResult>;
    server?: string;
    stats?: SystemStats | null;
    updates?: {
      load?: () => Promise<UpdateStatus>;
      check?: () => Promise<UpdateStatus>;
      saveSchedule?: (schedule: UpdateSchedule) => Promise<UpdateSchedule>;
      scheduleOnce?: (installAt: number) => Promise<{ installAt: number }>;
      cancelOnce?: () => Promise<void>;
    };
    showUpdates?: boolean;
    loadLogs?: (source: string, opts?: { since?: string; search?: string }) => Promise<{ logs: string }>;
    notifications?: { load?: () => Promise<NotificationAgent[]>; preview?: boolean };
    diskChecks?: { load?: () => Promise<SmartSettings> };
    powerSection?: Record<string, unknown>;
    agentsSection?: Record<string, unknown>;
    configBackup?: Record<string, unknown>;
    onnavigate?: (page: string) => void;
    initialTab?: SettingsTab;
    openTab?: { tab: string };
    initialSearch?: string;
    initialArmReset?: boolean;
    initialResetPreview?: FactoryResetPreview | null;
    initialAddAgent?: boolean;
  } = $props();

  function detectInitialTab(): SettingsTab {
    if (initialTab) return initialTab;
    if (typeof location !== "undefined") {
      const fromQuery = parseSettingsTab(new URLSearchParams(location.search).get("tab"));
      if (fromQuery) return fromQuery;
      const hash = location.hash.replace(/^#/, "");
      if (hash.startsWith("settings/")) {
        const fromHash = parseSettingsTab(hash.slice("settings/".length));
        if (fromHash) return fromHash;
      }
    }
    return "system";
  }

  let activeTab = $state<SettingsTab>(untrack(detectInitialTab));
  let tabBarEl = $state<HTMLElement | null>(null);
  let tabFadeLeft = $state(false);
  let tabFadeRight = $state(false);
  function updateTabFade() {
    if (!tabBarEl) return;
    const edges = tabScrollEdges(tabBarEl.scrollLeft, tabBarEl.clientWidth, tabBarEl.scrollWidth);
    tabFadeLeft = edges.left;
    tabFadeRight = edges.right;
  }
  $effect(() => {
    const el = tabBarEl;
    if (!el) return;
    updateTabFade();
    const ro = new ResizeObserver(updateTabFade);
    ro.observe(el);
    return () => ro.disconnect();
  });
  $effect(() => {
    void activeTab;
    const activeEl = tabBarEl?.querySelector<HTMLElement>("[aria-selected=\"true\"]");
    activeEl?.scrollIntoView({ behavior: "smooth", inline: "nearest", block: "nearest" });
    updateTabFade();
  });
  // svelte-ignore state_referenced_locally
  let searchQuery = $state(initialSearch);
  let searchInput = $state<HTMLInputElement | null>(null);
  let highlightedAnchor = $state("");

  let settings = $state<ServerSettings | null>(null);
  let zone = $state("");
  let settingsError = $state("");
  // svelte-ignore state_referenced_locally
  let hostNameInput = $state(server || "");
  // svelte-ignore state_referenced_locally
  let activeServerName = $state(server || "");
  let warning: RenameWarning;
  let renaming = $state(false);
  let renamed = $state<{ name: string; host: string; caPem: string } | null>(null);
  let renamedOpen = $state(false);
  const httpsPort = typeof location !== "undefined" && location.port && location.port !== "443" ? `:${location.port}` : "";
  let localeTag = $state(currentLocale());
  const locales = availableLocales();

  let updateStatus = $state<UpdateStatus | null>(null);
  let updateError = $state("");
  let updateTimer: ReturnType<typeof setTimeout> | undefined;
  let updateTime = $state("03:30");
  let updating = $state(false);
  let rollingBack = $state(false);
  let timing = $state("now");
  let chosenTime = $state("");
  let tonight = $state(0);
  let vmImpact = $state("");
  function scheduledTime(at: number) {
    return new Date(at * 1000).toLocaleString(dateLocale(), { dateStyle: "medium", timeStyle: "short" });
  }
  const installAt = $derived(timing === "other" ? Date.parse(chosenTime) / 1000 : tonight);

  async function reviewUpdate() {
    timing = "now";
    chosenTime = "";
    tonight = nextScheduledInstant(updateTime);
    vmImpact = t("loading");
    updating = true;
    try {
      const { vms } = await vmApi.overview();
      const names = vms.filter(vm => ["running", "paused", "shuttingDown"].includes(vm.state)).map(vm => vm.name);
      if (vms.some(vm => vm.state === "unavailable")) names.push(t("disk-badge-unknown"));
      vmImpact = names.join(", ") || t("restore-none");
    } catch {
      vmImpact = t("disk-badge-unknown");
    }
  }
  let mirrorOpen = $state(false);
  let mirrorUrl = $state("");

  let agents = $state<NotificationAgent[] | null>(null);
  let ups = $state<UpsOverview | null>(null);
  let upsOpen = $state(false);
  let upsTestBusy = $state(false);
  let scheduleBusy = $state(false);
  let powerSummary = $state<PowerOverview | null>(null);

  let host = $state<VmHost | null>(null);
  let storage = $state<StorageOverview | null>(null);
  let smartPoolNames = $state<string[]>([]);
  let plainPorts = $state<boolean | null>(null);
  let ai = $state<AiStatus | null>(null);

  let showServices = $state(false);
  let showAccessDetails = $state(false);
  let showSensors = $state(false);

  let configBackupOpen = $state(false);
  let lastConfigBackupAt = $state<number | null>(null);
  // svelte-ignore state_referenced_locally
  let resetArmed = $state(initialArmReset);
  // svelte-ignore state_referenced_locally
  let resetPreview = $state<FactoryResetPreview | null>(initialResetPreview);
  let resetApplied = $state(false);
  let resetBusy = $state(false);
  let resetError = $state("");

  let powerAction = $state<"restart" | "shutdown">("restart");
  let preparesNewDisk = $state(false);
  let powerMayStall = $state(false);
  let copiesToDisk = $state(false);
  const restartWarning = $derived(preparesNewDisk ? t("settings-restart-new-disk") : copiesToDisk ? t("settings-restart-copying") : undefined);
  async function beforeRestart<T>(change: T): Promise<T> {
    const raw = await api.smartPools().catch(() => null);
    const pools = raw ? parseSmartPools(raw).pools : [];
    powerMayStall = pools.some(shutdownMayStall);
    preparesNewDisk = pools.some((p) => p.inventory?.fastMirrorStatus?.some((m) => m.preparing != null));
    copiesToDisk = pools.some((p) => p.rebuild?.stage === "copy");
    return change;
  }
  let powerOpen = $state(false);
  let powerState = $state<"idle" | "restarting" | "shutting-down">("idle");
  let powerPollTimer: ReturnType<typeof setTimeout> | undefined;

  function startPowerWatch(action: "restart" | "shutdown") {
    clearTimeout(powerPollTimer);
    powerState = action === "restart" ? "restarting" : "shutting-down";
    if (action !== "restart") return;
    let missed = 0;
    const startedAt = Date.now();
    const check = async () => {
      if (powerState !== "restarting") return;
      try {
        await answered(api.health(), 5000);
        const restarted = !!stats && stats.uptimeSeconds * 1000 < Date.now() - changeOpenedAt;
        if (missed > 1 || restarted || Date.now() - startedAt > 300_000) {
          showToast("success", t("settings-back-online"));
          location.reload();
          return;
        }
        missed = 0;
      } catch {
        missed++;
      }
      powerPollTimer = setTimeout(check, 2000);
    };
    powerPollTimer = setTimeout(check, 3000);
  }
  let changeOpenedAt = 0;
  $effect(() => {
    if (powerOpen || updating || rollingBack) changeOpenedAt = Date.now();
  });
  $effect(() => () => clearTimeout(powerPollTimer));

  const logSources = ["problems", "server", "storage", "shares", "network", "apps", "vms", "updates"];
  let logSource = $state("problems");
  let logSince = $state("boot");
  let logSearch = $state("");
  let logOutput = $state("");
  let logsOpen = $state(false);

  let switchingPorts = $state(false);
  let wantedPorts = $state(true);

  let scrubBusy = $state<string | null>(null);

  const loadUpdatesFn = $derived(updates.load ?? api.updates);
  const checkUpdatesFn = $derived(updates.check ?? api.checkUpdates);
  const saveScheduleFn = $derived(updates.saveSchedule ?? api.setUpdateSchedule);
  const scheduleOnceFn = $derived(updates.scheduleOnce ?? api.scheduleUpdateOnce);
  const cancelOnceFn = $derived(updates.cancelOnce ?? api.cancelScheduledUpdate);
  const loadAgentsFn = $derived(notifications.load ?? api.agents);


  const offeredRelease = $derived(updateStatus?.lastCheck?.release ?? null);

  const badges = $derived(
    computeTabBadges({
      updates: showUpdates ? updateStatus : null,
      ups,
      agents,
      boot: settings?.bootSecurity,
    }),
  );

  const searchResults = $derived(searchSettings(searchQuery, t));
  const hwChip = $derived.by(() => {
    const parts: string[] = [];
    if (activeServerName) parts.push(activeServerName);
    if (host?.cpuModel) {
      const compact = host.cpuModel.replace(/\(R\)|\(TM\)|CPU|Processor|@\s*[\d.]+\s*GHz/gi, "").replace(/\s+/g, " ").trim();
      if (compact) parts.push(compact);
    }
    const mem = stats?.memoryTotalBytes ?? host?.memoryTotalBytes;
    if (mem) parts.push(binaryBytes(mem));
    return parts.join(" · ");
  });

  const times = Array.from(
    { length: 48 },
    (_, i) => `${String(Math.floor(i / 2)).padStart(2, "0")}:${i % 2 ? "30" : "00"}`,
  );

  const firstEnabledAgent = $derived((agents ?? []).find((a) => a.enabled) ?? (agents ?? [])[0] ?? null);

  const tpmSummary = $derived.by(() => {
    const b = settings?.bootSecurity;
    if (!b) return null;
    if (b.encryption && b.tpm && b.tpmUnlock === "sealed") {
      return {
        tone: "success" as const,
        badge: t("boot-unlock-automatic"),
        detail: [
          "LUKS2",
          b.secureBoot === true ? t("settings-secure-boot-on") : b.secureBoot === false ? t("settings-secure-boot-off") : "",
          t("settings-sealed"),
        ]
          .filter(Boolean)
          .join(" · "),
      };
    }
    if (b.encryption && b.passphrase && (!b.tpm || b.tpmUnlock === "none")) {
      return { tone: "neutral" as const, badge: t("disk-passphrase"), detail: t("disk-manual") };
    }
    if (b.encryption) {
      return {
        tone: b.tpm ? "warning" as const : "neutral" as const,
        badge: t("boot-unlock-recovery"),
        detail: b.tpm ? t("boot-unlock-none") : t("boot-unlock-no-tpm"),
      };
    }
    return {
      tone: "neutral" as const,
      badge: t("boot-not-encrypted"),
      detail: t("boot-disk-plain"),
    };
  });

  async function refreshUpdates() {
    if (!showUpdates) return;
    try {
      updateStatus = await loadUpdatesFn();
      updateError = "";
      clearTimeout(updateTimer);
      if (updateStatus.checking) updateTimer = setTimeout(refreshUpdates, 2000);
    } catch (e) {
      updateError = describe(e);
    }
  }

  async function checkUpdatesNow() {
    try {
      updateStatus = await checkUpdatesFn();
      clearTimeout(updateTimer);
      updateTimer = setTimeout(refreshUpdates, 1500);
    } catch (e) {
      showToast("error", t("updates-check-failed"), describe(e));
    }
  }

  async function dismissScheduleNotice(id: number) {
    try {
      await request<void>("POST", `/notifications/${id}/read`, {});
      if (updateStatus?.scheduleNotice === id) updateStatus = { ...updateStatus, scheduleNotice: undefined };
    } catch (e) {
      showToast("error", t("updates-schedule-failed"), describe(e));
    }
  }

  async function saveUpdateSchedule(next: UpdateSchedule) {
    try {
      const saved = await saveScheduleFn(next);
      if (updateStatus) updateStatus = { ...updateStatus, schedule: saved };
    } catch (e) {
      showToast("error", t("updates-schedule-failed"), describe(e));
    }
  }

  async function scheduleUpdateTonight() {
    scheduleBusy = true;
    try {
      const target = installAt;
      const saved = await scheduleOnceFn(target);
      if (updateStatus) updateStatus = { ...updateStatus, installAt: saved.installAt };
      updating = false;
      showToast("success", t("settings-rail-scheduled-at", { when: scheduledTime(saved.installAt) }));
    } catch (e) {
      showToast("error", t("updates-schedule-failed"), describe(e));
    } finally {
      scheduleBusy = false;
    }
  }

  async function cancelScheduledUpdate() {
    scheduleBusy = true;
    try {
      await cancelOnceFn();
      if (updateStatus) updateStatus = { ...updateStatus, installAt: undefined };
      showToast("success", t("settings-rail-install-tonight-cancelled"));
    } catch (e) {
      showToast("error", describe(e));
    } finally {
      scheduleBusy = false;
    }
  }

  async function refreshUps() {
    try {
      ups = await loadUps();
    } catch {
    }
  }

  async function startUpsSelfTest() {
    upsTestBusy = true;
    try {
      await testUps();
      showToast("success", t("settings-ups-test-started"));
      await refreshUps();
    } catch (e) {
      showToast("error", t("settings-ups-test-failed"), describe(e));
    } finally {
      upsTestBusy = false;
    }
  }

  let appPool = $state("");
  let awayPool = $state("");
  let appHomes = $state<Home[]>([]);
  let savingPool = $state(false);
  const appPools = $derived(homeOptions(appHomes, [
    ...appHomes.filter(h => h.active && h.available).map(h => h.name),
    ...(storage?.pools ?? []).filter(p => !p.locked && p.kind !== "array").map(p => p.name),
  ].sort(appPoolOrder(appHomes, storage)), [appPool]));

  async function changeAppPool(pool: string) {
    if (pool === "@away" || savingPool) return;
    savingPool = true;
    try {
      await api.appBackup("set-app-pool", { pool, confirm: true });
      appPool = pool;
      awayPool = "";
    } catch (e) {
      showToast("error", describe(e));
    } finally {
      savingPool = false;
    }
  }

  async function refreshApps() {
    try {
      const apps = await loadApps();
      plainPorts = apps.plainWebPorts;
      appPool = apps.defaultPool ?? "";
      awayPool = apps.defaultPoolAway ?? "";
      appHomes = await api.appBackup<Home[]>("smart-homes").catch(() => []);
    } catch {
      plainPorts = null;
    }
  }

  onMount(() => {
    localeTag = currentLocale();

    if (powerSection.preview) {
      activeTab = "alerts";
      upsOpen = true;
    } else if (powerSection.drives) {
      activeTab = "power";
    } else if (notifications.preview || initialAddAgent) {
      activeTab = "alerts";
    } else if (configBackup.preview) {
      activeTab = "backup";
      configBackupOpen = true;
    }

    void refreshApps();
    void refreshUpdates();
    void refreshUps();
    loadAi().then((s) => (ai = s)).catch(() => {});
    loadAgentsFn().then((list) => (agents = list)).catch(() => {});
    loadHost().then((h) => (host = h)).catch(() => {});
    loadStorage().then((s) => (storage = s)).catch(() => {});
    api.smartPools().then((raw) => { smartPoolNames = parseSmartPools(raw).pools.map((p) => p.inventory?.name ?? p.decision?.review?.confirm ?? p.pool); }).catch(() => {});
    load()
      .then((s) => {
        settings = s;
        zone = s.timeZone;
        if (s.lastConfigBackupAt != null) lastConfigBackupAt = s.lastConfigBackupAt;
        if (s.locale) {
          const canon = canonicalLocale(s.locale);
          localeTag = canon;
          try {
            localStorage.setItem("enzimos-locale", canon);
          } catch {
          }
          void setLocale(canon);
        }
      })
      .catch((e) => {
        settingsError = describe(e);
      });

    const stopUps = pollVisible(refreshUps, 10_000);

    function onHashChange() {
      const hash = location.hash.replace(/^#/, "");
      if (hash.startsWith("settings/")) {
        const next = parseSettingsTab(hash.slice("settings/".length));
        if (next) selectTab(next);
      }
    }
    window.addEventListener("hashchange", onHashChange);

    function onKeyDown(e: KeyboardEvent) {
      if (e.key === "/" && !e.metaKey && !e.ctrlKey && !e.altKey) {
        const tag = (e.target as HTMLElement | null)?.tagName;
        if (tag !== "INPUT" && tag !== "TEXTAREA" && tag !== "SELECT") {
          e.preventDefault();
          searchInput?.focus();
        }
      } else if (e.key === "Escape" && searchQuery) {
        searchQuery = "";
        searchInput?.blur();
      }
    }
    window.addEventListener("keydown", onKeyDown);

    return () => {
      clearTimeout(updateTimer);
      stopUps();
      window.removeEventListener("hashchange", onHashChange);
      window.removeEventListener("keydown", onKeyDown);
    };
  });

  $effect(() => {
    if (server && !activeServerName) {
      activeServerName = server;
      hostNameInput = server;
    }
  });

  $effect(() => {
    const s = updateStatus?.schedule;
    if (s) untrack(() => (updateTime = s.time));
  });

  $effect(() => {
    const chosen = updateTime;
    const s = untrack(() => updateStatus?.schedule);
    if (s && s.time !== chosen) untrack(() => saveUpdateSchedule({ enabled: s.enabled, time: chosen }));
  });

  async function changeZone(next: string) {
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
    if (zone) changeZone(zone);
  });

  async function saveServerName(reviewed = false) {
    const trimmed = hostNameInput.trim().toLowerCase();
    if (!trimmed || trimmed === activeServerName) return;
    renaming = true;
    try {
      if (!(await warning.check(reviewed))) return;
      const res = await renameServer(trimmed);
      activeServerName = res.name;
      hostNameInput = res.name;
      renamed = res;
      renamedOpen = true;
    } catch (e) {
      showToast("error", t("settings-server-name-failed"), e instanceof ApiFailure && e.code === "hostname-used" ? t("net-name-used", { name: trimmed }) : describe(e));
    } finally {
      renaming = false;
    }
  }

  function saveRenamedCa() {
    if (!renamed) return;
    const a = document.createElement("a");
    a.href = URL.createObjectURL(new Blob([renamed.caPem], { type: "application/x-pem-file" }));
    a.download = `${renamed.name}-ca.pem`;
    a.click();
    URL.revokeObjectURL(a.href);
  }

  async function changeLocale(next: string) {
    const canon = canonicalLocale(next);
    const previous = localeTag;
    localeTag = canon;
    try {
      await saveLocale(canon);
      try {
        localStorage.setItem("enzimos-locale", canon);
      } catch {
      }
      await setLocale(canon);
      showToast("success", t("settings-language-saved", { language: localeDisplayName(canon) }));
    } catch (e) {
      localeTag = previous;
      showToast("error", describe(e));
    }
  }

  async function testFirstAgent() {
    if (!firstEnabledAgent) return;
    try {
      await api.testAgent(firstEnabledAgent.id);
      showToast("success", t("alerts-test-sent", { name: firstEnabledAgent.name }));
    } catch (e) {
      showToast("error", t("alerts-test-failed", { name: firstEnabledAgent.name }), describe(e));
    }
  }

  function selectTab(tab: SettingsTab) {
    activeTab = tab;
    if (tab !== "backup") {
      resetArmed = false;
      resetPreview = null;
      resetError = "";
    }
  }

  $effect(() => {
    const tab = parseSettingsTab(openTab?.tab);
    if (tab) untrack(() => {
      searchQuery = "";
      selectTab(tab);
    });
  });

  function jumpToSetting(tab: SettingsTab, anchor: string, armReset = false, expand?: SearchDisclosure) {
    searchQuery = "";
    activeTab = tab;
    highlightedAnchor = anchor;
    if (armReset) resetArmed = true;
    if (expand === "services") showServices = true;
    else if (expand === "access") showAccessDetails = true;
    else if (expand === "sensors") showSensors = true;
    setTimeout(() => {
      document.getElementById(anchor)?.scrollIntoView({ behavior: "smooth", block: "center" });
    }, 30);
    setTimeout(() => {
      if (highlightedAnchor === anchor) highlightedAnchor = "";
    }, 2400);
  }

  function openResult(item: SettingSearchEntry) {
    if (item.tab === "users") onnavigate?.("users");
    else jumpToSetting(item.tab, item.anchor, !!item.armReset, item.expand);
  }

  function armFactoryReset() {
    activeTab = "backup";
    resetArmed = true;
    resetPreview = null;
    resetApplied = false;
    resetError = "";
    setTimeout(() => {
      document.getElementById("safety-reset-rail")?.scrollIntoView({ behavior: "smooth", block: "nearest" });
    }, 30);
  }

  async function previewFactoryReset(hostname: string, password: string) {
    resetBusy = true;
    resetError = "";
    try {
      resetPreview = await factoryResetPreview(hostname, password);
    } catch (e) {
      resetPreview = null;
      resetError = describe(e);
    } finally {
      resetBusy = false;
    }
  }

  async function executeFactoryReset(hostname: string, password: string) {
    resetBusy = true;
    resetError = "";
    try {
      const res = await factoryResetApply(hostname, password);
      if (res.applied) {
        resetApplied = true;
        showToast("success", t("settings-reset-started"));
      }
    } catch (e) {
      resetError = describe(e);
    } finally {
      resetBusy = false;
    }
  }

  async function showLogs() {
    logOutput = t("loading");
    logsOpen = true;
    try {
      logOutput =
        (await loadLogs(logSource, { since: logSince, search: logSearch })).logs.trim() ||
        t("settings-logs-empty");
    } catch (e) {
      logOutput = describe(e);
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
    a.href = URL.createObjectURL(new Blob([logOutput], { type: "text/plain" }));
    a.download = `${activeServerName || "server"}-${logSource}-logs.txt`;
    a.click();
    URL.revokeObjectURL(a.href);
  }

  async function savePoolScrub(poolName: string, kind: string, schedule: string) {
    const key = `${poolName}:${kind}`;
    scrubBusy = key;
    try {
      const op = await api.plan("pool-check-set", { pool: poolName, kind, schedule });
      const res = await runPlanned(op);
      if (res.state === "completed") {
        showToast("success", t("check-schedule-saved"));
        storage = await loadStorage().catch(() => storage);
      } else {
        showToast("error", describeOperationError(res.error, res.result));
      }
    } catch (e) {
      showToast("error", describe(e));
    } finally {
      scrubBusy = null;
    }
  }

  $effect(() => {
    if (!switchingPorts) untrack(refreshApps);
  });

  const poolScrubs = $derived(
    (storage?.pools ?? []).flatMap((pool) =>
      (pool.checks ?? []).map((check) => ({ pool: pool.name, check })),
    ),
  );
</script>

<div class="settings-scroll">
  <div class="settings-page">
    <header class="top-bar">
      <div class="title-group">
        <h1>{t("settings-title")}</h1>
        {#if hwChip}
          <span class="hw-pill">{hwChip}</span>
        {/if}
      </div>

      <label class="search-box">
        <Icon name="search" size={15} />
        <input
          bind:this={searchInput}
          onkeydown={(e) => {
            if (e.isComposing || !searchQuery.trim() || !searchResults.length) return;
            if (e.key === "Enter") {
              e.preventDefault();
              openResult(searchResults[0]);
            } else if (e.key === "Tab" && !e.shiftKey) {
              const first = document.querySelector<HTMLButtonElement>(".main-col button");
              if (first) { e.preventDefault(); first.focus(); }
            }
          }}
          type="search"
          bind:value={searchQuery}
          placeholder={t("settings-search-placeholder")}
          aria-label={t("settings-search-placeholder")}
        />
        {#if searchQuery}
          <button
            type="button"
            class="clear-btn"
            aria-label={t("settings-search-clear")}
            onclick={() => (searchQuery = "")}
          >
            <Icon name="x" size={14} />
          </button>
        {:else}
          <kbd>/</kbd>
        {/if}
      </label>
    </header>

    <div class="tab-bar-wrap" class:fade-left={tabFadeLeft} class:fade-right={tabFadeRight}>
      <div class="tab-bar" bind:this={tabBarEl} onscroll={updateTabFade} role="tablist" aria-label={t("settings-title")}>
      {#each SETTINGS_TABS as tab (tab.id)}
        <button
          type="button"
          role="tab"
          class="tab"
          class:active={activeTab === tab.id && !searchQuery}
          aria-selected={activeTab === tab.id && !searchQuery}
          onclick={() => {
            searchQuery = "";
            selectTab(tab.id);
          }}
        >
          <Icon name={tab.icon} size={15} />
          <span>{t(tab.labelKey)}</span>
          {#if tab.id === "system" && badges.systemCount > 0}
            <span class="tab-count">{badges.systemCount}</span>
          {:else if tab.id === "alerts" && badges.alertsDot}
            <span class="tab-dot" aria-label={t("settings-needs-attention")}></span>
          {:else if tab.id === "security" && badges.securityDot}
            <span class="tab-dot" aria-label={t("settings-needs-attention")}></span>
          {/if}
        </button>
      {/each}
      </div>
    </div>

    <div class="workspace">
      <div class="main-col">
        {#if searchQuery.trim()}
          <Section title={t("settings-search-results", { count: searchResults.length })}>
            {#if searchResults.length === 0}
              <Row icon="search" title={t("settings-search-empty", { query: searchQuery.trim() })} />
            {:else}
              {#each searchResults as item (item.id)}
                <Row
                  icon={searchPlace(item).icon}
                  title={t(item.titleKey)}
                  subtitle={t(searchPlace(item).labelKey)}
                  onclick={() => openResult(item)}
                >
                  {#snippet trailing()}
                    <Button variant="ghost" onclick={() => openResult(item)}>
                      {item.armReset ? t("settings-reset-review") : t("settings-jump")}
                    </Button>
                  {/snippet}
                </Row>
              {/each}
            {/if}
          </Section>
        {:else if activeTab === "system"}
          <div id="setting-identity" class:highlight={highlightedAnchor === "setting-identity"}>
            <Section title={t("settings-identity-title")}>
              {#if settingsError}
                <Row icon="triangle-alert" title={t("settings-unavailable")} subtitle={settingsError} />
              {/if}

              <Row
                icon="server"
                title={t("settings-server-name")}
                subtitle={activeServerName ? `${activeServerName}.local` : undefined}
              >
                {#snippet trailing()}
                  <form
                    class="control-row"
                    onsubmit={(e) => {
                      e.preventDefault();
                      void saveServerName();
                    }}
                  >
                    <input
                      class="std-input"
                      type="text"
                      aria-label={t("settings-server-name")}
                      bind:value={hostNameInput}
                      autocomplete="off"
                    />
                    {#if hostNameInput.trim() !== activeServerName}
                      <Button type="submit" variant="primary" disabled={renaming} invalid={!hostNameInput.trim()}>{t("settings-save")}</Button>
                    {/if}
                  </form>
                {/snippet}
              </Row>

              <BrowserCertificates />

              {#if settings}
                <Row
                  icon="clock"
                  title={t("settings-time-zone")}
                  subtitle={t("settings-time-zone-hint")}
                >
                  {#snippet trailing()}
                    <div class="zone-select">
                      <ZonePicker bind:value={zone} available={settings?.timeZones ?? []} />
                    </div>
                  {/snippet}
                </Row>
              {/if}

              <Row
                icon="globe"
                title={t("settings-language")}
                subtitle={t("settings-language-hint")}
              >
                {#snippet trailing()}
                  <div class="std-select">
                    <Select
                      label={t("settings-language")}
                      value={localeTag}
                      options={locales.map((code) => ({ value: code, label: localeDisplayName(code) }))}
                      onchange={changeLocale}
                    />
                  </div>
                {/snippet}
              </Row>
            </Section>
          </div>

          <div id="setting-summary" class:highlight={highlightedAnchor === "setting-summary"}>
            <Section title={t("settings-summary-title")}>
              {#if tpmSummary}
                <Row icon="key-round" title={t("boot-unlock")} subtitle={tpmSummary.detail}>
                  {#snippet trailing()}
                    <Badge tone={tpmSummary.tone}>{tpmSummary.badge}</Badge>
                    <Button onclick={() => selectTab("security")}>{t("settings-manage")}</Button>
                  {/snippet}
                </Row>
              {/if}

              <Row
                icon="bell"
                title={firstEnabledAgent
                  ? `${t("alerts-title")} (${t(`alerts-kind-${firstEnabledAgent.kind}`)})`
                  : t("alerts-title")}
                subtitle={firstEnabledAgent
                  ? [firstEnabledAgent.name, firstEnabledAgent.config?.server || firstEnabledAgent.config?.topic || ""].filter(Boolean).join(" · ")
                  : t("alerts-none-hint")}
              >
                {#snippet trailing()}
                  {#if firstEnabledAgent}
                    <Button onclick={testFirstAgent}>{t("alerts-test")}</Button>
                  {/if}
                  <Button onclick={() => selectTab("alerts")}>{t("settings-configure")}</Button>
                {/snippet}
              </Row>

              <Row
                icon="zap"
                title={t("settings-power-schedules")}
                subtitle={powerSummary
                  ? t("settings-power-summary", {
                      button: t(`power-button-${powerSummary.settings.button}`),
                      drives: powerSummary.disks.length,
                    })
                  : t("settings-power-schedules-hint")}
              >
                {#snippet trailing()}
                  <Button onclick={() => selectTab("power")}>{t("settings-configure")}</Button>
                {/snippet}
              </Row>
            </Section>
          </div>

          {#if showUpdates}
            <div id="setting-updates" class:highlight={highlightedAnchor === "setting-updates"}>
              <Section title={t("settings-update-policy-title")}>
                {#if updateError && !updateStatus}
                  <Row icon="triangle-alert" title={t("updates-unavailable")} subtitle={updateError} />
                {:else if updateStatus && !updateStatus.supported}
                  <Row icon="triangle-alert" title={t("updates-unsupported")} subtitle={t("updates-unsupported-hint")}>
                    {#snippet trailing()}<Badge tone="warning">{t("updates-reinstall-needed")}</Badge>{/snippet}
                  </Row>
                {:else if updateStatus}
                  {#if updateStatus.restartRequired}
                    <Row icon="triangle-alert" title={t("step-restart-required")} />
                  {/if}
                  {#if updateStatus.scheduleNotice && updateStatus.schedule.enabled}
                    <Row icon="bell" title={t("updates-automatic-enabled-notice")} subtitle={t("setup-update-automatic-hint", { time: updateStatus.schedule.time })}>
                      {#snippet trailing()}
                        <Button onclick={() => dismissScheduleNotice(updateStatus?.scheduleNotice ?? 0)}>{t("notifications-dismiss-short")}</Button>
                      {/snippet}
                    </Row>
                  {/if}
                  {#if updateStatus.waitsUntil}
                    <Row icon="hard-drive" title={t("updates-waits-for-pool")} subtitle={t("updates-waits-for-pool-hint", { when: scheduledTime(updateStatus.waitsUntil) })} />
                  {/if}
                  <Row
                    icon="clock"
                    title={t("updates-automatic")}
                    subtitle={t(updateStatus.schedule.enabled ? "updates-automatic-hint-on" : "updates-automatic-hint-off")}
                  >
                    {#snippet trailing()}
                      <span class="inline-pair">
                        <Select
                          label={t("updates-automatic-time")}
                          bind:value={updateTime}
                          disabled={!updateStatus?.schedule.enabled}
                          options={times.map((v) => ({ value: v, label: v }))}
                        />
                        {#key updateStatus?.schedule.enabled}
                          <Switch
                            size="row"
                            label={t("updates-automatic")}
                            checked={updateStatus?.schedule.enabled ?? false}
                            onchange={(on) => saveUpdateSchedule({ enabled: on, time: updateTime })}
                          />
                        {/key}
                      </span>
                    {/snippet}
                  </Row>

                  {#if updateStatus.restorePoint}
                    <Row
                      icon="history"
                      title={t("updates-restore-point")}
                      subtitle={updateStatus.restorePoint.before
                        ? t("updates-restore-point-hint", {
                            sequence: updateStatus.restorePoint.before.sequence,
                            when: relativeTime(updateStatus.restorePoint.createdAt),
                          })
                        : t("updates-restore-point-hint-unknown", {
                            when: relativeTime(updateStatus.restorePoint.createdAt),
                          })}
                    >
                      {#snippet trailing()}
                        <Button onclick={() => (rollingBack = true)}>{t("updates-roll-back")}</Button>
                      {/snippet}
                    </Row>
                  {/if}

                  <Row icon="globe" title={t("settings-update-mirror")} subtitle={updateStatus.source.url}>
                    {#snippet trailing()}
                      <Button
                        onclick={() => {
                          mirrorUrl = updateStatus?.source.url ?? "";
                          mirrorOpen = true;
                        }}
                      >
                        {t("settings-change-mirror")}
                      </Button>
                    {/snippet}
                  </Row>
                {:else}
                  <Row icon="download" title={t("loading")} />
                {/if}
              </Section>
            </div>
          {/if}

          {#if plainPorts !== null || ai}
            <div id="setting-services" class:highlight={highlightedAnchor === "setting-services"}>
              <button
                type="button"
                class="disclosure-btn"
                aria-expanded={showServices}
                onclick={() => (showServices = !showServices)}
              >
                <Icon name={showServices ? "chevron-down" : "chevron-right"} size={14} />
                {t("settings-services-disclosure")}
              </button>
              {#if showServices}
                <div class="disclosure-body">
                  {#if plainPorts !== null}
                    <Section title={t("settings-apps-title")}>
                      <Row icon="database" title={t("apps-default-pool")}>
                        {#snippet trailing()}
                          <div class="std-select">
                            <Select
                              label={t("apps-default-pool")}
                              value={awayPool ? "@away" : appPool}
                              disabled={savingPool}
                              options={[
                                { value: "", label: !appPool && !awayPool && appPools.length
                                  ? t("apps-pool-automatic", { pool: appPools[0].label })
                                  : t("apps-pool-auto") },
                                ...(awayPool ? [{ value: "@away", label: t("apps-default-away", { pool: awayPool }) }] : []),
                                ...appPools,
                              ]}
                              onchange={changeAppPool}
                            />
                          </div>
                        {/snippet}
                      </Row>
                      <Row
                        icon="globe"
                        title={t("settings-plain-ports")}
                        subtitle={t("settings-plain-ports-hint", { server: activeServerName || "server" })}
                      >
                        {#snippet trailing()}
                          {#key plainPorts}
                            <Switch
                              size="row"
                              label={t("settings-plain-ports")}
                              checked={plainPorts ?? false}
                              onchange={(next) => {
                                wantedPorts = next;
                                switchingPorts = true;
                              }}
                            />
                          {/key}
                        {/snippet}
                      </Row>
                    </Section>
                  {/if}
                  {#if ai}
                    <Section title={t("settings-ai-title")}>
                      {#if ai.available && ai.models.length}
                        <Row
                          icon="sparkles"
                          title={t("settings-ai-ready")}
                          subtitle={t("settings-ai-models", { models: ai.models.join(", ") })}
                        >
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
                </div>
              {/if}
            </div>
          {/if}
        {:else if activeTab === "alerts"}
          <div id="setting-alerts" class:highlight={highlightedAnchor === "setting-alerts"}>
            <Notifications
              {...notifications}
              previewAdd={initialAddAgent}
              onopeninbox={onnavigate ? () => onnavigate("notifications") : undefined}
              onchanged={(next) => (agents = next)}
            />
          </div>

          <div id="setting-ups" class:highlight={highlightedAnchor === "setting-ups"}>
            <Section title={t("power-ups")}>
              {#if ups}
                <Row
                  icon="battery-charging"
                  title={ups.settings.mode === "off" ? t("power-ups-mode-off") : ups.status?.model || t("disk-badge-unknown")}
                  subtitle={ups.settings.mode === "off"
                    ? t("power-ups-off-hint")
                    : t("settings-rail-ups-threshold", {
                        charge: ups.settings.charge,
                        minutes: ups.settings.runtimeMinutes,
                      })}
                >
                  {#snippet trailing()}
                    {#if ups?.status?.testing}
                      <Badge tone="neutral">{t("settings-ups-testing")}</Badge>
                    {/if}
                    {#if ups?.settings.mode !== "off"}
                      <Button
                        disabled={!canStartUpsSelfTest(ups) || upsTestBusy}
                        onclick={startUpsSelfTest}
                      >
                        {t("settings-ups-self-test")}
                      </Button>
                    {/if}
                    <Button onclick={() => (upsOpen = true)}>
                      {ups?.settings.mode === "off" ? t("power-ups-set-up") : t("power-ups-change")}
                    </Button>
                  {/snippet}
                </Row>
              {:else}
                <Row icon="battery-charging" title={t("disk-badge-unknown")} subtitle={t("power-ups-off-hint")} />
              {/if}
            </Section>
          </div>
        {:else if activeTab === "security"}
          <div id="setting-boot" class:highlight={highlightedAnchor === "setting-boot"}>
            {#if settings?.bootSecurity}
              <BootSecurity
                boot={settings.bootSecurity}
                onchanged={() => load().then((s) => (settings = s)).catch(() => {})}
              />
            {:else}
              <Section title={t("boot-title")}>
                <Row icon="shield" title={t("loading")} />
              </Section>
            {/if}
          </div>

          <div id="setting-access" class:highlight={highlightedAnchor === "setting-access"}>
            <div id="setting-ssh" class:highlight={highlightedAnchor === "setting-ssh"}>
              <SshAccess />
            </div>
            <div class="spacer-sm"></div>
            <div id="setting-certificate" class:highlight={highlightedAnchor === "setting-certificate"}>
              <Certificate />
            </div>
            <div class="spacer-sm"></div>
            <div id="setting-way-back" class:highlight={highlightedAnchor === "setting-way-back"}>
              <WayBack />
            </div>
            <div class="spacer-sm"></div>
            <div id="setting-advanced" class:highlight={highlightedAnchor === "setting-advanced"}>
              <button
                type="button"
                class="disclosure-btn"
                aria-expanded={showAccessDetails}
                onclick={() => (showAccessDetails = !showAccessDetails)}
              >
                <Icon name={showAccessDetails ? "chevron-down" : "chevron-right"} size={14} />
                {t("settings-access-advanced")}
              </button>
              {#if showAccessDetails}
                <div class="disclosure-body">
                  <Access admin />
                  <AutomationAccess />
                </div>
              {/if}
            </div>
          </div>
        {:else if activeTab === "agents"}
          <div id="setting-agents" class:highlight={highlightedAnchor === "setting-agents"}>
            <Agents {...agentsSection} />
          </div>
        {:else if activeTab === "power"}
          <div id="setting-power" class:highlight={highlightedAnchor === "setting-power"}>
            <Power
              {...powerSection}
              server={activeServerName}
              showUps={false}
              onPowerLoaded={(p) => (powerSummary = p)}
            />
          </div>

          <div id="setting-power-actions" class:highlight={highlightedAnchor === "setting-power-actions"}>
            <Section title={t("settings-power-actions")}>
              <Row icon="refresh-cw" title={t("settings-power-actions-row")} subtitle={t("settings-power-actions-hint")}>
                {#snippet trailing()}
                  <Button
                    disabled={powerState !== "idle"}
                    onclick={() => {
                      powerAction = "restart";
                      powerOpen = true;
                    }}
                  >
                    {t("settings-restart-button")}
                  </Button>
                  <Button
                    variant="destructive"
                    disabled={powerState !== "idle"}
                    onclick={() => {
                      powerAction = "shutdown";
                      powerOpen = true;
                    }}
                  >
                    {t("settings-shutdown-button")}
                  </Button>
                {/snippet}
              </Row>
            </Section>
          </div>

          <div id="setting-smart" class:highlight={highlightedAnchor === "setting-smart"}>
            <DiskChecks {...diskChecks} />

            {#if poolScrubs.length > 0}
              <div class="spacer-sm"></div>
              <Section title={t("settings-scrub-schedules")}>
                {#each poolScrubs as item (`${item.pool}:${item.check.kind}`)}
                  <Row
                    icon="database"
                    title={`${item.pool} · ${t(`check-${item.check.kind}`)}`}
                    subtitle={item.check.lastFinished
                      ? t("settings-scrub-last", { when: relativeTime(item.check.lastFinished) })
                      : t("settings-scrub-never")}
                  >
                    {#snippet trailing()}
                      <Select
                        label={`${item.pool} ${item.check.kind}`}
                        value={item.check.schedule}
                        disabled={scrubBusy === `${item.pool}:${item.check.kind}`}
                        options={["daily", "weekly", "monthly", "off"].map((v) => ({
                          value: v,
                          label: t(`check-schedule-${v}`),
                        }))}
                        onchange={(v: string) => savePoolScrub(item.pool, item.check.kind, v)}
                      />
                    {/snippet}
                  </Row>
                {/each}
              </Section>
            {/if}

            <div class="spacer-sm"></div>
            <button
              type="button"
              class="disclosure-btn"
              aria-expanded={showSensors}
              onclick={() => (showSensors = !showSensors)}
            >
              <Icon name={showSensors ? "chevron-down" : "chevron-right"} size={14} />
              {t("sensors-title")}
            </button>
            {#if showSensors}
              <div class="disclosure-body">
                <Sensors disks={storage?.disks.map((d) => d.disk) ?? null} />
              </div>
            {/if}
          </div>
        {:else}
          <div id="setting-backup" class:highlight={highlightedAnchor === "setting-backup"}>
            <Section title={t("settings-backup-card-title")}>
              {#snippet actions()}
                {#if lastConfigBackupAt !== null}
                  <Badge tone="success">{t("settings-backup-saved-when", { when: relativeTime(lastConfigBackupAt) })}</Badge>
                {/if}
              {/snippet}
              <ConfigBackup
                {...configBackup}
                bind:open={configBackupOpen}
                ondownloaded={() => (lastConfigBackupAt = Math.floor(Date.now() / 1000))}
              />
              {#if onnavigate}<Row icon="shield" title={t("backups-title")} subtitle={t("settings-backups-hint")} onclick={() => onnavigate("snapshots")} />{/if}
              <Row icon="scroll-text" title={t("settings-logs")} subtitle={t("settings-logs-hint")}>
                {#snippet trailing()}
                  <Button onclick={showLogs}>{t("settings-logs-show")}</Button>
                  <Button icon="download" onclick={downloadDiagnostics}>{t("settings-diagnostics-export")}</Button>
                {/snippet}
              </Row>
            </Section>
          </div>

          <div
            id="setting-factory-reset"
            class="danger-card"
            class:highlight={highlightedAnchor === "setting-factory-reset"}
          >
            <header class="danger-head">
              <h3>{t("settings-factory-reset")}</h3>
              {#if resetArmed}
                <Badge tone="error">{t("settings-reset-confirm-rail")}</Badge>
              {/if}
            </header>
            <div class="danger-row">
              <span class="danger-icon"><Icon name="triangle-alert" size={16} /></span>
              <div class="danger-copy">
                <strong>{t("settings-factory-reset-row")}</strong>
                <span>{t("settings-factory-reset-hint")}</span>
              </div>
              <div class="danger-action">
                {#if resetArmed}
                  <Badge tone="error">{t("settings-reset-armed")}</Badge>
                {:else}
                  <Button variant="destructive" onclick={armFactoryReset}>
                    {t("settings-factory-reset-button")}
                  </Button>
                {/if}
              </div>
            </div>
          </div>
        {/if}
      </div>

      <div class="rail-col" class:armed={resetArmed}>
        <ContextRail
          server={activeServerName || server || "server"}
          updates={showUpdates ? updateStatus : null}
          {ups}
          boot={settings?.bootSecurity}
          {stats}
          {host}
          pools={storage?.pools ?? []}
          smartPools={smartPoolNames}
          diskCount={storage?.disks.length ?? 0}
          {lastConfigBackupAt}
          {resetArmed}
          {resetPreview}
          {resetApplied}
          {resetBusy}
          {resetError}
          {upsTestBusy}
          {scheduleBusy}
          onInstallUpdate={reviewUpdate}
          onCancelScheduledUpdate={cancelScheduledUpdate}
          onCheckUpdates={checkUpdatesNow}
          onUpdatePolicy={() => jumpToSetting("system", "setting-updates")}
          onTestUps={startUpsSelfTest}
          onConfigureUps={() => (upsOpen = true)}
          onDownloadBackup={() => (configBackupOpen = true)}
          onCancelReset={() => {
            resetArmed = false;
            resetPreview = null;
            resetError = "";
          }}
          onPreviewReset={previewFactoryReset}
          onInvalidateResetPreview={() => (resetPreview = null)}
          onConfirmReset={executeFactoryReset}
        />
      </div>
    </div>
  </div>
</div>

{#if ups}
  <UpsDialog
    bind:open={upsOpen}
    overview={ups}
    {loadDevices}
    save={saveUps}
    server={activeServerName || server}
    onsaved={refreshUps}
  />
{/if}

<ChangeDialog
  icon="download"
  bind:open={updating}
  title={t("updates-install-title", { sequence: offeredRelease?.sequence ?? 0 })}
  facts={[{ label: t("files-size"), value: updateStatus?.lastCheck?.sizeBytes ? bytes(updateStatus.lastCheck.sizeBytes) : t("disk-badge-unknown") }, { label: t("vms-title"), value: vmImpact }]}
  guard={String(offeredRelease?.sequence)}
  confirm={timing === "now" ? t("updates-install-confirm") : t("update-plan")}
  alternate={timing === "now" ? undefined : { submit: scheduleUpdateTonight, disabled: scheduleBusy || !Number.isFinite(installAt) }}
  done={t("settings-back-online")}
  request={() => (offeredRelease ? { operation: "system-update", params: { sequence: offeredRelease.sequence } } : null)}
  prepare={() => beforeRestart({ operation: "system-update", params: { sequence: offeredRelease!.sequence } })}
  warning={restartWarning}
  ondone={() => location.reload()}
>
  {#snippet reviewOptions()}
    {#if !updateStatus?.installAt}
      <div class="when">
        <strong>{t("backup-setup-when")}</strong>
        <Segmented label={t("backup-setup-when")} bind:value={timing} options={[
          { value: "now", label: t("update-now") },
          { value: "tonight", label: t("update-tonight", { time: updateTime }) },
          { value: "other", label: t("update-other") }
        ]} />
        {#if timing === "other"}
          <label>{t("update-other")} <input type="datetime-local" bind:value={chosenTime} /></label>
        {/if}
        {#if timing !== "now" && Number.isFinite(installAt)}
          <span>{scheduledTime(installAt)}</span>
        {/if}
      </div>
    {/if}
  {/snippet}
</ChangeDialog>

<ChangeDialog
  icon="rotate-ccw"
  bind:open={rollingBack}
  title={t("updates-roll-back-title")}
  confirm={t("updates-roll-back-confirm")}
  destructive
  done={t("updates-rolling-back")}
  request={() => ({ operation: "system-rollback", params: {} })}
  prepare={() => beforeRestart({ operation: "system-rollback", params: {} })}
  warning={restartWarning}
  ondone={() => startPowerWatch("restart")}
/>

<ChangeDialog
  size="lg"
  bind:open={mirrorOpen}
  title={t("settings-update-mirror")}
  confirm={t("settings-save")}
  done={t("settings-update-mirror-saved")}
  request={() => ({ operation: "update-source", params: mirrorUrl.trim() ? { url: mirrorUrl.trim() } : {} })}
  ondone={refreshUpdates}
>
  {#snippet form()}
    <TextField label={t("settings-update-mirror-url")} type="url" bind:value={mirrorUrl} />
    <p class="dialog-hint">{t("settings-update-mirror-hint")}</p>
  {/snippet}
</ChangeDialog>

<ChangeDialog
  icon={powerAction === "shutdown" ? "power" : "refresh-cw"}
  bind:open={powerOpen}
  title={t(`settings-${powerAction}-title`, { server: activeServerName || "server" })}
  confirm={t(`settings-${powerAction}-button`)}
  destructive={powerAction === "shutdown"}
  done={t(`settings-${powerAction}-done`)}
  request={() => ({ operation: "system-power", params: { action: powerAction } })}
  prepare={() => beforeRestart({ operation: "system-power", params: { action: powerAction } })}
  warning={powerMayStall ? [restartWarning, t("settings-power-disks-missing")].filter(Boolean).join(" ") : restartWarning}
  ondone={() => startPowerWatch(powerAction)}
/>

<Dialog
  open={powerState !== "idle"}
  icon={powerState === "restarting" ? "refresh-cw" : "power"}
  dismissible={false}
  title={t(powerState === "restarting" ? "settings-restarting-title" : "settings-shutting-down-title")}
>
  <p role="status" aria-live="polite">
    {t(powerState === "restarting" ? "settings-restarting-body" : "settings-shutting-down-body")}
  </p>
</Dialog>

<Dialog bind:open={logsOpen} title={t(`settings-logs-${logSource}`)} wide>
  <div class="log-tools">
    <Select
      label={t("settings-logs-source")}
      bind:value={logSource}
      options={logSources.map((value) => ({ value, label: t(`settings-logs-${value}`) }))}
      onchange={showLogs}
    />
    <Select
      label={t("settings-logs-since")}
      bind:value={logSince}
      options={["hour", "day", "boot", "week", "all"].map((value) => ({
        value,
        label: t(`settings-logs-since-${value}`),
      }))}
      onchange={showLogs}
    />
    <form
      class="log-search"
      onsubmit={(e) => {
        e.preventDefault();
        showLogs();
      }}
    >
      <TextField label={t("settings-logs-search")} bind:value={logSearch} placeholder={t("settings-logs-search-hint")} />
    </form>
  </div>
  <pre class="logs">{logOutput}</pre>
  {#snippet actions()}
    <Button icon="download" onclick={saveLogs}>{t("settings-logs-save")}</Button>
    <Button onclick={showLogs}>{t("settings-logs-refresh")}</Button>
    <Button autofocus onclick={() => (logsOpen = false)}>{t("close")}</Button>
  {/snippet}
</Dialog>

<RenameWarning bind:this={warning} busy={renaming} confirm={() => saveServerName(true)} />

<Dialog bind:open={renamedOpen} icon="check" title={renamed ? t("net-renamed-title", { name: renamed.name }) : t("net-rename-title")}>
  {#if renamed}
    <div class="notes-body">
      <p>{t("net-renamed-body", { host: renamed.host })}</p>
      <p class="dialog-hint">{t("net-renamed-ca")}</p>
      <p class="dialog-hint">{t("net-rename-effect-devices")}</p>
      <div>
        <Button icon="download" onclick={saveRenamedCa}>{t("net-renamed-download")}</Button>
      </div>
    </div>
  {/if}
  {#snippet actions()}
    <Button onclick={() => (renamedOpen = false)}>{t("close")}</Button>
    {#if renamed}
      <Button variant="primary" autofocus onclick={() => (location.href = `https://${renamed!.host}${httpsPort}/`)}>
        {t("net-renamed-open", { host: renamed.host })}
      </Button>
    {/if}
  {/snippet}
</Dialog>

<ChangeDialog
  icon="network"
  bind:open={switchingPorts}
  title={wantedPorts ? t("settings-plain-ports-open-title") : t("settings-plain-ports-close-title")}
  confirm={wantedPorts ? t("settings-plain-ports-open") : t("settings-plain-ports-close")}
  done={wantedPorts ? t("settings-plain-ports-opened") : t("settings-plain-ports-closed")}
  request={() => ({ operation: "apps-web-ports", params: { open: wantedPorts } })}
  ondone={refreshApps}
/>

<style>
  .settings-scroll {
    container-type: inline-size;
    flex: 1;
    min-height: 0;
    overflow-y: auto;
  }
  .settings-page {
    max-width: 1180px;
    margin: 0 auto;
    padding: var(--enz-space-7) var(--enz-space-10) var(--enz-space-15);
    display: flex;
    flex-direction: column;
    gap: var(--enz-space-7);
  }
  .top-bar {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--enz-space-6);
    flex-wrap: wrap;
  }
  .title-group {
    display: flex;
    align-items: center;
    gap: var(--enz-space-4);
    flex-wrap: wrap;
  }
  .title-group h1 {
    margin: 0;
    font-size: var(--enz-text-large-title);
    font-weight: var(--enz-weight-bold);
    letter-spacing: -0.02em;
    color: var(--enz-text);
  }
  .hw-pill {
    padding: 3px var(--enz-space-4);
    border-radius: var(--enz-shape-badge);
    background: var(--enz-surface-alt);
    color: var(--enz-text-muted);
    font-family: var(--enz-font-mono);
    font-size: var(--enz-text-label);
    font-weight: var(--enz-weight-medium);
  }
  .search-box {
    display: flex;
    align-items: center;
    gap: var(--enz-space-3);
    width: 280px;
    height: 36px;
    padding: 0 var(--enz-space-5);
    border: var(--enz-stroke-hairline) solid var(--enz-border);
    border-radius: var(--enz-shape-search-field);
    background: var(--enz-surface);
    color: var(--enz-text-muted);
  }
  .search-box:focus-within {
    border-color: var(--enz-accent);
    box-shadow: 0 0 0 2px color-mix(in srgb, var(--enz-accent) 20%, transparent);
  }
  .search-box input {
    flex: 1;
    min-width: 0;
    border: 0;
    background: transparent;
    color: var(--enz-text);
    font: inherit;
    font-size: var(--enz-text-body);
    outline: none;
  }
  .search-box input::-webkit-search-cancel-button {
    display: none;
  }
  .search-box kbd {
    padding: 1px 6px;
    border: var(--enz-stroke-hairline) solid var(--enz-border);
    border-radius: var(--enz-shape-key);
    background: var(--enz-background);
    font-family: var(--enz-font-mono);
    font-size: var(--enz-text-caption);
    color: var(--enz-text-muted);
  }
  .clear-btn {
    border: 0;
    padding: 2px;
    background: none;
    color: var(--enz-text-muted);
    display: inline-flex;
    cursor: pointer;
    border-radius: var(--enz-radius-full);
  }
  .clear-btn:hover {
    color: var(--enz-text);
    background: var(--enz-surface-hover);
  }

  .tab-bar-wrap {
    position: relative;
  }
  .tab-bar-wrap::before,
  .tab-bar-wrap::after {
    content: "";
    position: absolute;
    top: 0;
    bottom: 1px;
    width: 36px;
    pointer-events: none;
    opacity: 0;
    transition: opacity var(--enz-motion-fast) ease;
    z-index: 1;
  }
  .tab-bar-wrap::before {
    left: 0;
    background: linear-gradient(to right, var(--enz-background) 15%, transparent);
  }
  .tab-bar-wrap::after {
    right: 0;
    background: linear-gradient(to left, var(--enz-background) 15%, transparent);
  }
  .tab-bar-wrap.fade-left::before,
  .tab-bar-wrap.fade-right::after {
    opacity: 1;
  }
  .tab-bar {
    display: flex;
    align-items: center;
    gap: var(--enz-space-2);
    border-bottom: var(--enz-stroke-hairline) solid var(--enz-border);
    overflow-x: auto;
    scrollbar-width: none;
  }
  .tab-bar::-webkit-scrollbar {
    display: none;
  }
  .tab {
    position: relative;
    display: inline-flex;
    align-items: center;
    gap: var(--enz-space-3);
    padding: var(--enz-space-4) var(--enz-space-6);
    border: 0;
    border-bottom: 2px solid transparent;
    background: none;
    color: var(--enz-text-muted);
    font: inherit;
    font-size: var(--enz-text-body);
    font-weight: var(--enz-weight-medium);
    white-space: nowrap;
    cursor: pointer;
    transition: color var(--enz-motion-fast) ease, border-color var(--enz-motion-fast) ease;
  }
  .tab:hover {
    color: var(--enz-text);
  }
  .tab.active {
    color: var(--enz-accent);
    border-bottom-color: var(--enz-accent);
    font-weight: var(--enz-weight-semibold);
  }
  .tab-count {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    min-width: 18px;
    height: 18px;
    padding: 0 5px;
    border-radius: var(--enz-radius-full);
    background: var(--enz-accent-soft);
    color: var(--enz-accent);
    font-size: var(--enz-text-caption);
    font-weight: var(--enz-weight-bold);
  }
  .tab-dot {
    width: 7px;
    height: 7px;
    border-radius: var(--enz-radius-full);
    background: var(--enz-warning);
  }

  .workspace {
    display: grid;
    grid-template-columns: minmax(0, 1.72fr) minmax(300px, 1fr);
    gap: var(--enz-space-8);
    align-items: start;
  }
  .main-col {
    display: flex;
    flex-direction: column;
    gap: var(--enz-space-7);
    min-width: 0;
  }
  .rail-col {
    position: sticky;
    top: var(--enz-space-6);
    min-width: 0;
  }

  .control-row {
    display: inline-flex;
    align-items: center;
    gap: var(--enz-space-3);
  }
  .zone-select { width: min(232px, 100%); }
  .std-input {
    width: 232px;
    height: var(--enz-field-height);
    padding: 0 var(--enz-space-4);
    border: var(--enz-stroke-hairline) solid var(--enz-field-border);
    border-radius: var(--enz-shape-field);
    background: var(--enz-field);
    color: var(--enz-text);
    font: inherit;
    font-size: var(--enz-text-body);
  }
  .std-input:focus {
    outline: none;
    border-color: var(--enz-accent);
    box-shadow: 0 0 0 2px color-mix(in srgb, var(--enz-accent) 20%, transparent);
  }
  .std-select {
    width: 232px;
    height: var(--enz-field-height);
    display: flex;
    align-items: center;
    padding: 0 var(--enz-space-3);
    border: var(--enz-stroke-hairline) solid var(--enz-field-border);
    border-radius: var(--enz-shape-field);
    background: var(--enz-field);
  }
  .std-select :global(.select) {
    width: 100%;
    display: flex;
    justify-content: space-between;
  }
  .std-select :global(select) {
    width: 100%;
    text-align: start;
  }
  .inline-pair {
    display: inline-flex;
    align-items: center;
    gap: var(--enz-space-4);
  }

  .disclosure-btn {
    display: inline-flex;
    align-items: center;
    gap: var(--enz-space-2);
    padding: var(--enz-space-3) var(--enz-space-4);
    border: 0;
    border-radius: var(--enz-shape-row);
    background: none;
    color: var(--enz-text-muted);
    font: inherit;
    font-size: var(--enz-text-footnote);
    font-weight: var(--enz-weight-semibold);
    cursor: pointer;
  }
  .disclosure-btn:hover {
    background: var(--enz-surface-hover);
    color: var(--enz-text);
  }
  .disclosure-body {
    display: flex;
    flex-direction: column;
    gap: var(--enz-space-6);
    margin-top: var(--enz-space-4);
  }
  .spacer-sm {
    height: var(--enz-space-5);
  }

  .danger-card {
    background: var(--enz-surface);
    border: var(--enz-stroke-hairline) solid color-mix(in srgb, var(--enz-danger) 42%, var(--enz-border));
    border-radius: var(--enz-shape-card);
    overflow: hidden;
  }
  .danger-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--enz-space-4);
    padding: var(--enz-space-5) var(--enz-space-7);
    border-bottom: var(--enz-stroke-hairline) solid color-mix(in srgb, var(--enz-danger) 20%, var(--enz-border));
    background: color-mix(in srgb, var(--enz-danger-soft) 30%, var(--enz-surface));
  }
  .danger-head h3 {
    margin: 0;
    font-size: var(--enz-text-section);
    font-weight: var(--enz-weight-semibold);
    color: var(--enz-danger);
  }
  .danger-row {
    display: flex;
    align-items: center;
    gap: var(--enz-space-5);
    padding: var(--enz-space-6) var(--enz-space-7);
  }
  .danger-icon {
    width: 34px;
    height: 34px;
    border-radius: var(--enz-shape-row);
    background: var(--enz-danger-soft);
    color: var(--enz-danger);
    display: inline-flex;
    align-items: center;
    justify-content: center;
    flex: none;
  }
  .danger-copy {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
    gap: var(--enz-space-1);
  }
  .danger-copy strong {
    font-size: var(--enz-text-body);
    color: var(--enz-text);
  }
  .danger-copy span {
    font-size: var(--enz-text-footnote);
    color: var(--enz-text-muted);
  }
  .danger-action {
    flex: none;
  }

  .highlight {
    border-radius: var(--enz-shape-card);
    box-shadow: 0 0 0 2px var(--enz-accent);
  }

  .dialog-hint {
    margin: var(--enz-space-3) 0 0;
    font-size: var(--enz-text-footnote);
    color: var(--enz-text-muted);
  }
  .notes-body {
    display: flex;
    flex-direction: column;
    gap: var(--enz-space-5);
  }
  .notes-body p {
    margin: 0;
    color: var(--enz-text);
  }
  .when { display: flex; flex-wrap: wrap; align-items: center; justify-content: space-between; gap: var(--enz-space-5); padding-top: var(--enz-space-6); border-top: 1px solid var(--enz-border); }
  .when input { color: inherit; background: var(--enz-field); font: inherit; border: 1px solid var(--enz-field-border); padding: 6px; border-radius: 6px; }

  .log-tools {
    display: flex;
    flex-wrap: wrap;
    align-items: flex-end;
    gap: var(--enz-space-6);
    margin-bottom: var(--enz-space-5);
  }
  .log-search {
    flex: 1;
    min-width: 220px;
  }
  .logs {
    margin: 0;
    max-height: 65vh;
    overflow: auto;
    padding: var(--enz-space-5);
    border-radius: var(--enz-shape-row);
    background: var(--enz-surface-alt);
    color: var(--enz-text);
    font-family: var(--enz-font-mono);
    font-size: var(--enz-text-footnote);
    white-space: pre-wrap;
    word-break: break-all;
  }

  @container (max-width: 720px) {
    .workspace {
      grid-template-columns: 1fr;
    }
    .rail-col {
      position: static;
    }
    .rail-col.armed {
      order: -1;
    }
  }
  @media (max-width: 720px) {
    .settings-page {
      padding: var(--enz-space-4) var(--enz-space-6) var(--enz-space-12);
      gap: var(--enz-space-5);
    }
    .top-bar {
      flex-direction: column;
      align-items: stretch;
      gap: var(--enz-space-4);
    }
    .search-box {
      width: 100%;
    }
    .std-input,
    .std-select {
      width: 100%;
    }
    .control-row {
      width: 100%;
    }
    .danger-row {
      flex-wrap: wrap;
    }
  }
</style>
