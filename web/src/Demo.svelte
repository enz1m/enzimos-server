<script lang="ts">
  import LoadError from "./lib/LoadError.svelte";
  import { pages, preload } from "./pages/routes";
  import {fixtureStorage} from "./demo-smart";
  import { untrack } from "svelte";
  import type { BootSecurity } from "./lib/api/generated/BootSecurity";
  import type { Disk } from "./lib/api/generated/Disk";
  import type { SystemStats } from "./lib/api/generated/SystemStats";
  import type { Sensor, UpsStatus } from "./lib/api/client";
  import { t } from "./lib/i18n";
  import NotificationBell from "./lib/notifications/NotificationBell.svelte";
  import { createDemoNotificationsClient } from "./demo-notifications";
  import { AppShell, IconButton, Sidebar } from "./lib/ui";
  import Assistant from "./lib/assistant/Assistant.svelte";
  import { assistantChatOf, demoAssistant } from "./demo-assistant";
  import type { OverviewActivityItem } from "./pages/Overview.svelte";
  import type { HistoryRange, HistorySample } from "./lib/overview/telemetry";
  import Workspace from "./pages/Workspace.svelte";
  import { demoFiles } from "./demo-files";
  import { agents as demoAgents } from "./demo-alerts";
  import { activityLog as demoActivityLog, aiAgents as demoAiAgents } from "./demo-agents";
  import { screenshotUrl } from "./lib/api/client";
  import { navigation } from "./lib/storage/navigation";
  import PlanReview from "./lib/storage/PlanReview.svelte";
  import { Button, Dialog, TextField } from "./lib/ui";
  import { withAccess, storage as plainStorage, accounts, snapshots, poolPlan, importPlan, adoptPlan, parityPlan, adopted, incompleteImport, troubled, checking, lockedEncrypted, rebuilding, replacePlan, arrayReplacePlan, realImports, cachePlan, destroyPlan, erasePlan } from "./demo-storage";
  import { apps as demoApps, immichDetails, installPlan } from "./demo-apps";
  import { devices as demoDevices, linkPairing as demoLinkPairing, pairing as demoPairing } from "./demo-devices";
  import { rollbackPlan, unsupported, upToDate, updatePlan, updates as demoUpdates } from "./demo-updates";
  import { nearby as demoNearby, peers as demoPeers } from "./demo-servers";
  import {
    network as demoNetwork,
    networkAppAccess as demoNetworkAppAccess,
    networkCertificate as demoNetworkCertificate,
    networkHardware as demoNetworkHardware,
    networkPending,
    networkTrafficHistory as demoNetworkTrafficHistory,
    vpn as demoVpn,
    vpnAdded,
    vpnOff,
  } from "./demo-network";
  import { power as demoPower, restoreReport, restoreSummary, ups as demoUps, upsOnBattery } from "./demo-power";
  import PairingCode from "./lib/devices/PairingCode.svelte";
  import { demoSource } from "./demo-vms";
  import { demoSandboxes } from "./demo-sandboxes";
  import { useSandboxes } from "./lib/sandboxes/source";
  import { makeBackupsDemo } from "./demo-backups";
  import AccountMenu from "./lib/account/AccountMenu.svelte";
  import StatusIndicators from "./lib/StatusIndicators.svelte";
  import type { PoolGlance } from "./lib/api/generated/PoolGlance";
  import { useSource } from "./lib/vms/source";

  let { screen }: { screen: string } = $props();
  const now = Math.floor(Date.now() / 1000);
  const stats: SystemStats = {
    hostname: "demo1",
    uptimeSeconds: 4 * 86400 + 7 * 3600,
    load: [0.42, 0.37, 0.31],
    cpuCount: 8,
    cpuPercent: 7,
    memoryTotalBytes: 34_359_738_368,
    memoryAvailableBytes: 22_548_578_304,
    network: [{ name: "enp3s0", receiveBytesPerSecond: 41_200_000, transmitBytesPerSecond: 6_800_000 }],
  };
  const poolGlances: PoolGlance[] = [
    { name: "tank", usedPercent: 60, state: "good" },
    { name: "fast", usedPercent: 34, state: "good" },
    { name: "archive", usedPercent: 78, state: "good" },
    { name: "vault", usedPercent: null, state: "locked" },
    { name: "scratch", usedPercent: 12, state: "good" },
  ];
  const barTrouble = new URLSearchParams(location.search).get("bar") === "trouble";
  const networkHistory = [12, 18, 30, 41, 38, 22, 15, 9, 14, 26, 44, 41, 39, 36, 41, 33, 20, 12, 9, 7, 16, 28, 35, 40, 41].map((m) => m * 1_000_000);
  const cpuHistory = [5, 6, 4, 9, 12, 8, 7, 6, 18, 24, 15, 9, 7, 6, 5, 8, 11, 7, 6, 7, 5, 4, 6, 9, 7];
  const overviewDisks: Disk[] = [
    { name: "nvme0n1", id: "1", model: "Samsung SSD 980 500GB", serial: "S64DNX0R714512", sizeBytes: 500_107_862_016, rotational: false, transport: "nvme", health: "good", healthNotes: [], temperatureCelsius: 38, asleep: false },
    { name: "sda", id: "2", model: "WDC WD40EFRX-68N32N0", serial: "WD-WCC7K4LA2H9T", sizeBytes: 4_000_787_030_016, rotational: true, transport: "sata", health: "good", healthNotes: [], temperatureCelsius: 33, asleep: false },
    { name: "sdb", id: "3", model: "ST8000VN004-2M2101", serial: "WSD8K31A", sizeBytes: 8_001_563_222_016, rotational: true, transport: "sata", health: "good", healthNotes: [], temperatureCelsius: 35, asleep: false },
    { name: "sdc", id: "4", model: "ST8000VN004-2M2101", serial: "WSD8M7QF", sizeBytes: 8_001_563_222_016, rotational: true, transport: "sata", health: "attention", healthNotes: ["12 bad sectors replaced"], temperatureCelsius: 44, asleep: false },
    { name: "sdd", id: "5", model: "TOSHIBA MG07ACA12TE", serial: "Y9H0A01BF95G", sizeBytes: 12_000_138_625_024, rotational: true, transport: "sata", health: "good", healthNotes: [], temperatureCelsius: 36, asleep: false },
    { name: "sde", id: "6", model: "Samsung SSD 870 EVO 2TB", serial: "S6P1NS0T512044", sizeBytes: 2_000_398_934_016, rotational: false, transport: "sata", health: "good", healthNotes: [], temperatureCelsius: 31, asleep: false },
    { name: "nvme1n1", id: "7", model: "WD_BLACK SN850X 2000GB", serial: "23114Z800917", sizeBytes: 2_000_398_934_016, rotational: false, transport: "nvme", health: "good", healthNotes: [], temperatureCelsius: 41, asleep: false },
  ];
  // ?disks=fine|failing|missing|many|one|all shows the overview with other disks.
  const diskState = new URLSearchParams(location.search).get("disks") ?? "";
  const shownDisks: Disk[] = ([
    ...overviewDisks.map((d) =>
      d.id !== "4" ? d : diskState === "failing" ? { ...d, health: "failing" as const, healthNotes: ["SMART reports the disk is failing", "48 unreadable sectors"] } : ["fine", "missing", "one", "all"].includes(diskState) ? { ...d, health: "good" as const, healthNotes: [], temperatureCelsius: 37 } : d,
    ),
    ...(diskState === "many" || diskState === "all" ? Array.from({ length: 13 }, (_, n) => ({ ...overviewDisks[2], id: `m${n}`, name: `sd${n}`, serial: `WSD9${1000 + n}`, temperatureCelsius: 33 + (n % 5), asleep: n === 1 })) : []),
  ] as Disk[]).slice(0, diskState === "one" ? 1 : undefined);
  const demoNotificationsClient = createDemoNotificationsClient();
  let notifRefresh = $state(0);

  const demoSensors: Sensor[] = [
    { id: "cpu0", chip: "coretemp", label: "Package id 0", kind: "cpu", value: 41, unit: "°C", warning: 80, critical: 95, level: "ok" },
    { id: "fan0", chip: "nct6775", label: "Chassis fan", kind: "fan", value: 1120, unit: "RPM", warning: null, critical: null, level: "ok" },
    { id: "pwr0", chip: "ups", label: "AC draw", kind: "power", value: 62, unit: "W", warning: null, critical: null, level: "ok" },
  ];
  const overviewUps: UpsStatus = { state: "mains", charge: 100, runtimeSeconds: 2520, load: 14, model: "APC Back-UPS 900" };
  const demoAppUsage = [
    { app: "jellyfin", service: "jellyfin", container: "jellyfin", cpuPercent: 8.4, memoryBytes: 1_288_490_188 },
    { app: "immich", service: "server", container: "immich-server", cpuPercent: 14.2, memoryBytes: 2_791_728_742 },
    { app: "vaultwarden", service: "vaultwarden", container: "vaultwarden", cpuPercent: 0.3, memoryBytes: 92_274_688 },
  ];
  const demoAppUpdates: Record<string, string> = { jellyfin: "12.4" };
  const demoActivity: OverviewActivityItem[] = [
    { id: "cloud", icon: "upload", tone: "success", title: "Cloud backup completed", detail: "Backblaze B2 · 14.2 GB uploaded · 2 hours ago", route: "snapshots" },
    { id: "update", icon: "circle-check", tone: "success", title: "Update 0.9.4 installed", detail: "System up to date · 2 hours ago", route: "settings" },
    { id: "drives", icon: "shield", tone: "info", title: "6 of 7 drives healthy", detail: "Peak drive temp 44 °C · UPS 62 W", route: "disks" },
  ];
  function makeDemoHistory(w: HistoryRange): HistorySample[] {
    const count = 25;
    const step = w === "24h" ? 3600 : w === "7d" ? 7 * 3600 : 30 * 3600;
    const rxSeries = [19, 28, 38, 46, 42, 24, 18, 15, 31, 48, 45, 41, 36, 44, 34, 21, 14, 12, 18, 29, 39, 43, 44, 42, 41];
    const cpuSeries = [7, 10, 8, 17, 22, 14, 12, 9, 21, 30, 24, 17, 13, 18, 22, 15, 11, 9, 15, 21, 16, 12, 11, 13, 9];
    return rxSeries.map((rx, i) => ({
      at: now - (count - 1 - i) * step,
      "Receive B/s": rx * 1_000_000,
      "Transmit B/s": Math.round(rx * 0.18) * 1_000_000,
      "CPU %": cpuSeries[i],
      "RAM B": (10.6 + (cpuSeries[i] / 30) * 1.4) * 1024 ** 3,
      "sda read B/s": rx * 650_000,
      "sda write B/s": cpuSeries[i] * 320_000,
    }));
  }
  const overviewStorage = {
    ...plainStorage,
    pools: [
      {
        ...plainStorage.pools[0],
        disks: ["3", "4", ...(diskState === "missing" ? ["wwn-WSD8P2TC"] : [])],
        ...(diskState === "missing" && { health: "degraded" }),
        sizeBytes: 8_000_000_000_000,
        usedBytes: 4_800_000_000_000,
        datasets: [
          { name: "tank/Media", path: "/srv/pools/tank/media", usedBytes: 1_920_000_000_000, snapshotPolicy: { hourly: 0, daily: 7, weekly: 4, monthly: 6 } },
          { name: "tank/Apps & VMs", path: "/srv/pools/tank/apps", usedBytes: 1_500_000_000_000, snapshotPolicy: { hourly: 0, daily: 7, weekly: 4, monthly: 6 } },
          { name: "tank/Backups", path: "/srv/pools/tank/backups", usedBytes: 680_000_000_000, snapshotPolicy: { hourly: 0, daily: 7, weekly: 4, monthly: 6 } },
          { name: "tank/Photos", path: "/srv/pools/tank/photos", usedBytes: 384_000_000_000, snapshotPolicy: { hourly: 24, daily: 30, weekly: 8, monthly: 12 } },
        ],
      },
      {
        name: "fast",
        kind: "btrfs" as const,
        layout: "mirror" as const,
        health: "online",
        parity: null,
        checks: [],
        replaceable: [],
        adopted: false,
        filesOpened: false,
        replaceInterrupted: false,
        sizeBytes: 1_000_000_000_000,
        usedBytes: 340_000_000_000,
        path: "/srv/pools/fast",
        disks: ["1"],
        vdevs: [],
        datasets: [],
      },
      {
        name: "vault",
        kind: "zfs" as const,
        layout: "mirror" as const,
        health: "locked",
        parity: null,
        checks: [],
        replaceable: [],
        adopted: false,
        filesOpened: false,
        replaceInterrupted: false,
        sizeBytes: 4_000_000_000_000,
        usedBytes: 0,
        path: "/srv/pools/vault",
        disks: [],
        vdevs: [],
        datasets: [],
        encrypted: true,
        locked: true,
      },
    ],
  };
  const bootOn: BootSecurity = { secureBoot: true, lockdown: "integrity", encryption: "luks2", tpm: true, tpmUnlock: "sealed", passphrase: false, unavailable: "", recoveryKey: true, recoveryKeyMade: 1796342400, recoveryKeyChecked: null, ownerCertificateSha1: "89:67:01:80:56:0C:EC:DD:C0:16:A3:E4:D4:B1:B9:F9:54:8C:30:9A" };
  const bootOff: BootSecurity = { ...bootOn, secureBoot: false, lockdown: "none" };
  const initial = untrack(() => screen);
  let page = $state(["pools", "shares", "import", "snapshots", "users", "settings", "apps", "app-store", "devices", "servers", "vms", "files", "notifications", "activity"].includes(initial) ? initial : "overview");
  // "account" and "share-…" show a member's view of their own account; "disks" the pools page's disks.
  let assistantOpen = $state(initial.startsWith("assistant"));
  let assistantChat = $state(assistantChatOf(initial));
  const assistantMenu = initial.match(/^assistant-menu-(chats|mode|model)$/)?.[1] as "chats" | "mode" | "model" | undefined;
  const assistantClient = demoAssistant(initial);
  const member = initial === "account" || initial.startsWith("share-");
  const diskScreens = ["disks", "disk-details", "disk-burn-in", "disk-erase", "erase-review"];
  let poolTab = $state(diskScreens.includes(initial) ? "disks" : "pools");
  if (diskScreens.includes(initial)) page = "pools";
  let diskPreview = $state(initial === "disk-details" ? "wwn-5QG4ABCD" : initial === "disk-burn-in" ? "wwn-ZGY9T1U2" : initial === "disk-erase" ? "wwn-ZGY9X5Y6" : undefined);
  if (initial.startsWith("files")) page = "files";
  let openPool = $state.raw<{ name: string }>();
  function go(next: string) {
    openPool = next.startsWith("pool:") ? { name: next.slice(5) } : undefined;
    if (next.startsWith("disk:")) {
      diskPreview = next.slice(5);
      next = "disks";
    }
    poolTab = next === "disks" ? "disks" : "pools";
    page = next === "disks" || openPool ? "pools" : next;
  }
  // "pool-chooser", "pool-cache", "pool-special", "pool-delete", "pools-rebuild-popup": the pools page with that dialog open.
  const poolPreview =
    initial === "pools-rebuild-popup"
      ? "rebuild-popup"
      : initial.startsWith("pool-") && !["pool-review"].includes(initial)
        ? initial.slice(5)
        : undefined;
  if (poolPreview) page = "pools";
  if (member) page = "users";
  if (initial === "devices-setup") page = "devices";
  if (initial.startsWith("network")) page = "network";
  if (initial === "servers-link" || initial === "servers-none") page = "servers";
  const reviews: Record<string, { plan: Record<string, unknown>; page: string; title: string; confirm: string; destructive?: boolean; password?: boolean }> = {
    "pool-review": { plan: poolPlan, page: "pools", title: t("pool-review-title", { count: 2, name: "fast" }), confirm: t("pool-create-confirm", { count: 2 }), destructive: true },
    "import-review": { plan: importPlan, page: "import", title: t("import-show-title", { name: "demo1" }), confirm: t("import-show") },
    "adopt-review": { plan: adoptPlan, page: "import", title: t("import-adopt-review", { name: "demo1" }), confirm: t("import-adopt-confirm") },
    "parity-review": { plan: parityPlan, page: "pools", title: t("array-parity-review", { name: "demo1" }), confirm: t("array-parity-confirm"), destructive: true },
    "replace-review": { plan: replacePlan, page: "pools", title: t("pool-replace-review", { name: "tank" }), confirm: t("pool-replace-confirm"), destructive: true },
    "array-replace-review": { plan: arrayReplacePlan, page: "pools", title: t("pool-replace-review", { name: "demo1" }), confirm: t("pool-replace-confirm"), destructive: true },
    "cache-review": { plan: cachePlan, page: "pools", title: t("pool-change-cache-title", { name: "tank" }), confirm: t("pool-change-cache-confirm"), destructive: true },
    "erase-review": { plan: erasePlan, page: "pools", title: t("disk-erase-title", { disk: "ST4000VN008" }), confirm: t("disk-erase-confirm"), destructive: true, password: true },
    "delete-review": { plan: destroyPlan, page: "pools", title: t("pool-change-delete-title", { name: "tank" }), confirm: t("pool-change-delete-confirm"), destructive: true, password: true },
    "app-review": { plan: installPlan, page: "apps", title: t("apps-install-review", { name: "Immich" }), confirm: t("apps-install") },
  };
  const review = reviews[initial] ?? null;
  if (review) page = review.page;
  // Pools after adopting the Unraid array: "pools-array" without parity, "pools-snapraid" with it.
  // Trouble: "pools-troubled" (a lost disk, a locked array, a failed parity update), "import-incomplete" (a missing, encrypted array).
  if (initial === "pools-array" || initial === "pools-snapraid" || initial === "pools-troubled" || initial === "pools-locked" || initial === "pools-rebuilding" || initial === "pools-checking" || initial === "pools-rebuild-popup") page = "pools";
  if (initial === "import-incomplete" || initial === "import-real") page = "import";
  const storage =
    new URLSearchParams(location.search).has("smart")
      ? fixtureStorage()
      : initial === "pools-checking"
      ? checking()
      : initial === "pools-rebuilding" || initial === "pools-rebuild-popup"
      ? rebuilding()
      : initial === "pools-locked"
      ? lockedEncrypted()
      : initial === "pools-snapraid"
      ? adopted("snapraid")
      : initial === "pools-array" || initial === "parity-review"
        ? adopted("none")
        : initial === "pools-troubled" || initial === "replace-review" || initial === "array-replace-review"
          ? troubled()
          : initial === "import-incomplete"
            ? incompleteImport()
            : initial === "import-real"
              ? realImports()
              : plainStorage;
  if (initial === "apps-store" || initial === "app-details" || initial === "app-install") page = "app-store";
  if (initial === "app-manage" || initial === "apps-restored" || initial === "apps-restore-failed") page = "apps";
  const demoAppHistory = async (id: string, win = "24h") => {
    const base = now - 86400;
    const seed = id === "jellyfin" ? 1 : id === "immich" ? 2 : id === "vaultwarden" ? 3 : 4;
    const samples = Array.from({ length: 36 }, (_, i) => ({
      at: base + i * 2400,
      "CPU %": Number((seed * 4.5 + Math.sin(i * 0.45 + seed) * 6 + (i % 5 === 0 ? 9 : 2)).toFixed(1)),
      "RAM B": Math.round((seed * 320 + 260 + Math.cos(i * 0.3) * 45) * 1024 * 1024),
      "RAM capacity B": 4 * 1024 * 1024 * 1024,
      "Net RX B": Math.round((seed * 18 + Math.abs(Math.sin(i * 0.5)) * 42) * 1024 * 1024),
      "Net TX B": Math.round((seed * 6 + Math.abs(Math.cos(i * 0.4)) * 14) * 1024 * 1024),
      "Disk Read B": Math.round((seed * 12 + (i % 7) * 8) * 1024 * 1024),
      "Disk Write B": Math.round((seed * 4 + (i % 4) * 5) * 1024 * 1024),
    }));
    return { window: win, samples, latest: samples.at(-1) ?? null };
  };
  if (initial === "user-dialog" || initial === "users-many") page = "users";
  if (initial === "nfs-share" || initial === "tm-share" || initial === "shares-many") page = "shares";
  if (initial === "backups" || initial === "backups-bad" || initial === "backups-none" || initial === "backups-restore" || initial === "backups-fix" || initial === "backups-busy" || initial.startsWith("backups-bring")) page = "snapshots";
  const backupsDemo = $derived(
    page === "snapshots"
      ? makeBackupsDemo(({ "backups-bad": "bad", "backups-none": "none", "backups-restore": "restore", "backups-fix": "fix", "backups-busy": "busy", "backups-bring": "bring", "backups-bring-list": "bring-list", "backups-bring-stuck": "bring-stuck", "backups-bring-kept": "bring-kept", "backups-bring-part": "bring-part" } as const)[initial] ?? "ok")
      : undefined,
  );
  const demoAccounts =
    initial === "shares-many" || initial === "users-many"
      ? [
          ...accounts,
          { name: "clara", role: "member" as const, totpEnabled: true, sharePassword: true, uid128: "00000000-0000-4000-8000-000000000003" },
          { name: "david", role: "member" as const, totpEnabled: false, sharePassword: false, uid128: "00000000-0000-4000-8000-000000000004" },
          { name: "elena", role: "member" as const, totpEnabled: true, sharePassword: true, uid128: "00000000-0000-4000-8000-000000000005" },
        ]
      : accounts;
  const demoUsers = demoAccounts.map((a) => a.name);
  const demoStorage =
    initial === "shares-many" || initial === "users-many"
      ? {
          ...storage,
          pools: [
            ...storage.pools,
            {
              ...storage.pools[0],
              name: "vault",
              sizeBytes: 4_000_000_000_000,
              usedBytes: 1_090_000_000_000,
              path: "/srv/pools/vault",
              encrypted: true,
              locked: true,
              datasets: [
                { name: "vault/documents", path: "/srv/pools/vault/documents", usedBytes: 680_000_000_000, snapshotPolicy: { hourly: 0, daily: 7, weekly: 4, monthly: 6 } },
                { name: "vault/finance", path: "/srv/pools/vault/finance", usedBytes: 410_000_000_000, snapshotPolicy: { hourly: 0, daily: 7, weekly: 4, monthly: 6 } },
              ],
            },
          ],
          shares: [
            withAccess({
              ...storage.shares[0],
              access: [
                { user: "anna", level: "write" as const },
                { user: "ben", level: "read" as const },
                { user: "clara", level: "read" as const },
                { user: "david", level: "read" as const },
                { user: "elena", level: "read" as const },
              ],
            }, demoUsers),
            storage.shares[1],
            withAccess({
              name: "backups",
              path: "/srv/pools/tank/backups",
              source: "tank/backups",
              readOnly: false,
              access: [
                { user: "anna", level: "write" as const },
                { user: "ben", level: "write" as const },
                { user: "clara", level: "write" as const },
              ],
              groups: [],
              nfs: null,
              timeMachine: { maxBytes: null },
              guest: null,
              recycleDays: 0, previousVersions: false,
            }, demoUsers),
            withAccess({
              name: "documents",
              path: "/srv/pools/vault/documents",
              source: "vault/documents",
              readOnly: false,
              access: [{ user: "anna", level: "write" as const }],
              groups: [],
              nfs: null,
              timeMachine: null,
              guest: null,
              recycleDays: 0, previousVersions: true,
            }, demoUsers),
            withAccess({
              name: "old-archive",
              path: "/srv/imports/demo1/archive",
              source: "legacy/archive",
              readOnly: true,
              access: [
                { user: "anna", level: "read" as const },
                { user: "ben", level: "read" as const },
              ],
              groups: [],
              nfs: null,
              timeMachine: null,
              guest: null,
              recycleDays: 0, previousVersions: false,
            }, demoUsers),
          ],
        }
      : storage;
  if (initial === "settings-boot-off" || initial === "settings-agent" || initial.startsWith("updates") || initial.startsWith("settings-")) page = "settings";
  const updateReview = initial === "updates-review" ? updatePlan : initial === "updates-rollback" ? rollbackPlan : null;
  const updateState = initial === "updates-current" ? upToDate : initial === "updates-unsupported" ? unsupported : demoUpdates;
  // Virtual machines: `vms`, `vms-nokvm`, `vm[-TAB]`, `vm-create[-STEP]`, `library[-setup]`, `system-devices`.
  useSource(demoSource({ noKvm: initial === "vms-nokvm", noLibrary: initial === "library-setup" }));
  const vmScreen = initial === "vms" || initial === "vms-nokvm" || initial.startsWith("vm-") || initial === "vm" || initial.startsWith("library");
  if (vmScreen) page = "vms";
  if (initial === "system-devices") page = "system-devices";
  useSandboxes(demoSandboxes(initial));
  if (initial.startsWith("developer")) page = "developer";
  if (initial.startsWith("sandbox")) page = initial === "sandbox-stopped" ? "sandbox:cccccccc" : "sandbox:aaaaaaaa";
  const vmOpen = initial === "vm" || (initial.startsWith("vm-") && !initial.startsWith("vm-create")) ? "win11" : undefined;
  const vmTab = initial.startsWith("vm-create") ? initial.slice(3) : initial.startsWith("library") ? "library" : initial.startsWith("vm-") ? initial.slice(3) : undefined;
</script>

{#snippet assistant()}
  <Assistant client={assistantClient} bind:chatId={assistantChat} menuOpen={assistantMenu ?? ""} onclose={() => (assistantOpen = false)} onnavigate={(next) => { page = next; }} />
{/snippet}

{#if screen === "setup"}
  {#await pages.setup()}
    <p role="status">{t("loading")}</p>
  {:then { default: Setup }}
    <Setup code="4821-9930-1274" urls={["https://demo1.local", "https://192.0.2.20"]} onsignedin={() => {}} />
  {:catch}
    <LoadError />
  {/await}
{:else if screen.startsWith("restore")}
  {#await pages.setup()}
    <p role="status">{t("loading")}</p>
  {:then { default: Setup }}
    <Setup
      code="4821-9930-1274"
      onsignedin={() => {}}
      restoring
      restorePreview={screen === "restore-check" ? { summary: restoreSummary } : screen === "restore-done" ? { summary: restoreSummary, report: restoreReport } : undefined}
    />
  {:catch}
    <LoadError />
  {/await}
{:else if screen === "login" || screen.startsWith("login-forgot") || screen === "login-new"}
  {#await pages.login()}
    <p role="status">{t("loading")}</p>
  {:then { default: Login }}
    <Login server="demo1" addresses={["192.0.2.20"]} onsignedin={() => {}} forgot={screen.startsWith("login-forgot")} choosingToken={screen === "login-new" ? "demo" : ""} />
  {:catch}
    <LoadError />
  {/await}
{:else if screen === "connect-agent" || screen === "connect-agent-sandboxes"}
  {#await pages["connect-agent"]()}
    <p role="status">{t("loading")}</p>
  {:then { default: ConnectAgent }}
    <ConnectAgent server="demo1" account="anna" query="" load={async () => ({ name: "Codex", decline: "", levels: demoAiAgents.levels, sandboxes: screen === "connect-agent-sandboxes" })} />
  {:catch}
    <LoadError />
  {/await}
{:else if screen === "code"}
  {#await pages.login()}
    <p role="status">{t("loading")}</p>
  {:then { default: Login }}
    <Login server="demo1" pendingToken="demo" onsignedin={() => {}} />
  {:catch}
    <LoadError />
  {/await}
{:else}
  <AppShell route={page} panel={assistantOpen ? assistant : undefined} flush={page === "shares" || page === "files" || (page === "users" && !member) || page === "pools" || page === "apps" || page === "vms" || page.startsWith("vm:") || page === "network" || page === "settings"} wide={page === "overview" || page === "notifications" || page === "activity" || page === "developer" || page.startsWith("sandbox:")}>
    {#snippet sidebar()}
      <Sidebar {preload} groups={navigation(!member)} bind:selected={() => (page.startsWith("sandbox:") ? "developer" : page), (next) => (page = next)} />
    {/snippet}
    {#snippet status()}
      <StatusIndicators stats={barTrouble ? { ...stats, cpuPercent: 38, memoryAvailableBytes: 2_405_181_685 } : stats} pools={member ? [] : barTrouble ? poolGlances.map((p) => (p.name === "tank" ? { ...p, state: "problem" } : p)) : poolGlances} onnavigate={go} />
    {/snippet}
    {#snippet trailing()}
      {#if !member}<IconButton icon="sparkles" label={t("assistant")} onclick={() => (assistantOpen = !assistantOpen)} />{/if}
      <NotificationBell
        client={demoNotificationsClient}
        initialOpen={initial === "overview-bell"}
        refreshSignal={notifRefresh}
        onchanged={() => notifRefresh++}
        onnavigate={(next) => { poolTab = next === "disks" ? "disks" : "pools"; page = next === "disks" ? "pools" : next; }}
      />
      <AccountMenu name={member ? accounts[1].name : "anna"} />
    {/snippet}
    {#if page === "files"}
      {#await pages.files()}
        <p role="status">{t("loading")}</p>
      {:then { default: Files }}
        <Files api={demoFiles(screenshotUrl("immich", 0), initial === "files-interrupted")} preview={initial === "files-preview" ? "preview" : initial === "files-snapshots" ? "snapshots" : initial === "files-delete" ? "delete" : undefined} />
      {:catch}
        <LoadError />
      {/await}
    {:else if member}
      {#await pages.users()}
        <p role="status">{t("loading")}</p>
      {:then { default: Users }}
        <Users account={{ ...accounts[1], sharePassword: initial !== "account" }} admin={false} onchanged={() => {}} preview={initial === "share-generated" ? "generated" : initial === "share-change" ? "change" : initial === "share-off" ? "off" : undefined} />
      {:catch}
        <LoadError />
      {/await}
    {:else if page === "devices"}
      {#await pages.devices()}
        <p role="status">{t("loading")}</p>
      {:then { default: Devices }}
        <Devices openShares={() => page = 'shares'} admin server="demo1" load={async () => (initial === "devices-setup" ? { ...demoDevices, backupsReady: false } : demoDevices)} loadStorage={async () => (initial === "devices-setup" ? storage : { ...storage, backups: "tank/backups" })} />
      {:catch}
        <LoadError />
      {/await}
    {:else if page === "servers"}
      {#await pages.servers()}
        <p role="status">{t("loading")}</p>
      {:then { default: Servers }}
        <Servers server="demo1" load={async () => (initial === "servers-none" ? { ...demoPeers, peers: [] } : demoPeers)} loadNearby={async () => demoNearby} linkOpen={initial === "servers-link"} />
      {:catch}
        <LoadError />
      {/await}
    {:else if page === "network"}
      {#await pages.network()}
        <p role="status">{t("loading")}</p>
      {:then { default: Network }}
        <Network
          server="demo1"
          {stats}
          load={async () => (initial === "network-pending" ? networkPending : demoNetwork)}
          loadAppAccess={async () => demoNetworkAppAccess}
          changeAccess={async () => {}}
          setAppExposure={async () => {}}
          loadCertificate={async () => demoNetworkCertificate}
          saveCertificate={async () => {}}
          loadHardware={async () => demoNetworkHardware}
          changeHardware={async () => ({})}
          loadTraffic={async () => demoNetworkTrafficHistory}
          preview={initial === "network-address" ? "address" : initial === "network-bond" ? "bond" : initial === "network-rename" ? "rename" : initial === "network-renamed" ? "renamed" : initial === "network-share" ? "share" : undefined}
          vpn={{
            load: async () => (initial === "network-vpn-off" ? vpnOff : demoVpn),
            addPeer: async () => vpnAdded,
            preview: initial === "network-vpn-settings" ? { settings: true } : initial === "network-vpn-added" ? { added: vpnAdded } : undefined,
          }}
        />
      {:catch}
        <LoadError />
      {/await}
    {:else if page === "settings"}
      {#await pages.settings()}
        <p role="status">{t("loading")}</p>
      {:then { default: Settings }}
        <Settings
          server="demo1"
          {stats}
          load={async () => ({
            timeZone: "Europe/Dublin",
            timeZones: ["America/New_York", "Europe/Berlin", "Europe/Dublin", "UTC"],
            bootSecurity: initial === "settings-boot-off" ? bootOff : bootOn,
            lastConfigBackupAt: Math.floor(Date.now() / 1000) - 2 * 86400,
            locale: "en",
          })}
          save={async () => {}}
          saveLocale={async (locale) => ({ locale })}
          renameServer={async (name) => ({ name, host: `${name}.local`, caPem: "-----BEGIN CERTIFICATE-----\nDEMO\n-----END CERTIFICATE-----\n" })}
          loadApps={async () => ({ plainWebPorts: true })}
          loadAi={async () => ({ available: true, models: ["qwen-32b", "whisper-base"] })}
          loadHost={async () => demoSource().host()}
          loadStorage={async () => storage}
          loadUps={async () => (initial === "settings-ups-battery" ? upsOnBattery : initial === "settings-ups-testing" ? { ...demoUps, status: { ...demoUps.status!, testing: true } } : demoUps)}
          saveUps={async (s) => ({ ...demoUps.settings, mode: s.mode as "off" | "usb" | "network", charge: s.charge, runtimeMinutes: s.runtimeMinutes, afterMinutes: s.afterMinutes, share: s.share, devices: s.devices })}
          testUps={async () => ({ accepted: true })}
          loadDevices={async () => demoDevices}
          factoryResetPreview={async () => ({
            erased: ["Accounts and sessions", "Notification channels", "Certificates and SSH keys", "Server settings"],
            kept: ["Storage pool data and unlock keys", "Share definitions and app data"],
            pools: ["tank"],
            smartPools: ["tank"],
            shares: ["media", "photos", "documents"],
          })}
          factoryResetApply={async () => ({ applied: true })}
          updates={{
            load: async () => ({
              ...updateState,
              lastCheck: updateState.lastCheck ? { ...updateState.lastCheck, sizeBytes: 318 * 1024 * 1024 } : undefined,
            }),
            check: async () => updateState,
            saveSchedule: async (s) => s,
            scheduleOnce: async (installAt) => ({ installAt }),
            cancelOnce: async () => {},
          }}
          notifications={{ load: async () => demoAgents, preview: initial === "settings-agent" }}
          agentsSection={{
            load: async () => ({ ...demoAiAgents, ...(initial === "settings-agents-off" || initial === "settings-agents-turn-on" ? { enabled: false } : {}) }),
            preview: initial === "settings-agents-turn-on" ? "turn-on" : initial === "settings-agents-change" ? "change" : undefined,
          }}
          powerSection={{ loadPower: async () => demoPower, preview: initial === "settings-ups", drives: initial === "settings-power" }}
          configBackup={{ preview: initial === "settings-backup" }}
          onnavigate={(next) => (page = next)}
          initialTab={initial === "settings-reset" ? "backup" : initial === "settings-security" || initial === "settings-boot-off" ? "security" : initial === "settings-power" ? "power" : initial.startsWith("settings-agents") ? "agents" : initial === "settings-alerts" || initial === "settings-add-agent" ? "alerts" : undefined}
          initialSearch={initial === "settings-search" ? "reset" : ""}
          initialArmReset={initial === "settings-reset"}
          initialResetPreview={initial === "settings-reset" ? {
            erased: ["Accounts and sessions", "Notification channels", "Certificates and SSH keys", "Server settings"],
            kept: ["Storage pool data and unlock keys", "Share definitions and app data"],
            pools: ["tank"],
            smartPools: ["tank"],
            shares: ["media", "photos", "documents"],
          } : null}
          initialAddAgent={initial === "settings-add-agent"}
        />
      {:catch}
        <LoadError />
      {/await}
    {:else if page === "vms" && vmScreen}
      {#await pages.vms()}
        <p role="status">{t("loading")}</p>
      {:then { default: Vms }}
        <Vms open={vmOpen} screen={vmTab} onnavigate={(next) => (page = next)} />
      {:catch}
        <LoadError />
      {/await}
    {:else if page === "automation"}
      {#await pages.automation()}
        <p role="status">{t("loading")}</p>
      {:then { default: Automation }}
        <Automation />
      {:catch}
        <LoadError />
      {/await}
    {:else if page === "system-devices"}
      {#await pages["system-devices"]()}
        <p role="status">{t("loading")}</p>
      {:then { default: SystemDevices }}
        <SystemDevices />
      {:catch}
        <LoadError />
      {/await}
    {:else if page === "overview"}
      {#await pages.overview()}
        <p role="status">{t("loading")}</p>
      {:then { default: Overview }}
        <Overview
          {stats}
          {cpuHistory}
          {networkHistory}
          admin={!member}
          loadDisks={async () => shownDisks}
          loadStorage={async () => (diskState === "one" ? { ...overviewStorage, pools: [] } : overviewStorage)}
          loadApps={async () => demoApps.installed.map((a) => ({ id: a.id, name: a.name, status: a.status, webUrl: a.webUrl, hasIcon: a.hasIcon }))}
          loadAppUsage={async () => demoAppUsage}
          loadSensors={async () => demoSensors}
          loadUps={async () => overviewUps}
          loadHistory={async (w) => makeDemoHistory(w)}
          appUpdates={demoAppUpdates}
          activityOverride={demoActivity}
          onnavigate={go}
        />
      {:catch}
        <LoadError />
      {/await}
    {:else if page === "notifications" || page === "activity"}
      {#await pages.notifications()}
        <p role="status">{t("loading")}</p>
      {:then { default: Notifications }}
        <Notifications
          admin={!member}
          activity={page === "activity"}
          loadActivity={async () => demoActivityLog}
          refreshSignal={notifRefresh}
          client={demoNotificationsClient}
          onchanged={() => notifRefresh++}
          onnavigate={(next) => { poolTab = next === "disks" ? "disks" : "pools"; page = next === "disks" ? "pools" : next; }}
        />
      {:catch}
        <LoadError />
      {/await}
    {:else}
      <Workspace {page} account={demoAccounts[0]} {poolTab} {poolPreview} {diskPreview} {openPool} {backupsDemo} server="demo1" loadStorage={async () => demoStorage} loadAccounts={async () => demoAccounts} loadSnapshots={async () => snapshots} loadSettings={async () => ({ timeZone: "Europe/Dublin", timeZones: ["America/New_York", "Europe/Dublin", "UTC"], bootSecurity: initial === "settings-boot-off" ? bootOff : bootOn })} showApp={initial === "app-details" ? (new URLSearchParams(location.search).get("app") ?? "immich") : undefined} installApp={initial === "app-install" ? (new URLSearchParams(location.search).get("app") ?? "immich") : undefined} manageApp={initial === "app-manage" ? "jellyfin" : undefined} openUser={initial === "user-dialog" ? "ben" : undefined} openShare={initial === "nfs-share" ? "media" : initial === "tm-share" ? "photos" : undefined} loadApps={async () => (initial === "app-review" ? { ...demoApps, installed: [] } : demoApps)} loadAppDetails={async (id) => { const found = demoApps.catalogue.find((a) => a.id === id); return found && id !== "immich" ? { id: found.id, name: found.name, version: found.version, description: found.summary, homepage: `https://${found.id}.org`, permissions: found.permissions, webPort: 8080, gpuAvailable: true, coralAvailable: false, screenshots: 0 } : immichDetails; }} loadAppLogs={async (id) => ({ logs: `[2026-12-20 06:41:02] INFO ${id}: listening on port 8096\n[2026-12-20 06:44:18] INFO ${id}: library scan completed in 1.4s\n[2026-12-20 06:58:10] INFO ${id}: healthcheck ok (200)` })} loadAppHistory={demoAppHistory} showRestoreFailure={initial === "apps-restore-failed" ? "navidrome" : undefined} loadRestore={async () => (initial === "apps-restored" || initial === "apps-restore-failed" ? { phase: "finished", apps: { audiobookshelf: "queued", navidrome: "failed: command-failed: docker compose pull: lookup ghcr.io: no such host", jellyfin: "running" } } : null)} onnavigate={(next) => { page = next; }} />
    {/if}
  </AppShell>
  {#if initial === "pairing-code"}
    <PairingCode pending={[demoPairing]} ondismiss={() => {}} />
  {:else if initial === "link-code"}
    <PairingCode pending={[demoLinkPairing]} ondismiss={() => {}} />
  {/if}
  {#if updateReview}
    <Dialog open icon={initial === "updates-review" ? "download" : "rotate-ccw"} title={initial === "updates-review" ? t("updates-install-title", { sequence: 2 }) : t("updates-roll-back-title")}>
      <PlanReview plan={updateReview} />
      {#snippet actions()}
        <Button autofocus>{t("cancel")}</Button>
        <Button variant={initial === "updates-review" ? "primary" : "destructive"}>{initial === "updates-review" ? t("updates-install-confirm") : t("updates-roll-back-confirm")}</Button>
      {/snippet}
    </Dialog>
  {/if}
  {#if review}
    <Dialog open wide title={review.title}>
      <div class="review">
        <PlanReview plan={review.plan} />
        {#if review.password}<TextField label={t("server-password")} type="password" autocomplete="current-password" />{/if}
      </div>
      {#snippet actions()}
        <Button autofocus>{t("change-back")}</Button>
        <Button variant={review.destructive ? "destructive" : "primary"}>{review.confirm}</Button>
      {/snippet}
    </Dialog>
  {/if}
{/if}

<style>
  .review { display: flex; flex-direction: column; gap: var(--enz-space-6); }
</style>
