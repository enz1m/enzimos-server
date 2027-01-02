<script lang="ts">
  import { onAssistantChange } from "../lib/assistant/changes";
  import { archivePool, backupHomes, homeLabel } from "../lib/storage/homes";
  import LoadError from "../lib/LoadError.svelte";
  import { onMount } from "svelte";
  import { api, files, iconUrl, keepAsking, type FileEntry, type FileSnapshot, type SnapshotWithSize } from "../lib/api/client";
  import type { Peer } from "../lib/api/generated/Peer";
  import type { StorageOverview } from "../lib/api/generated/StorageOverview";
  import BringList from "../lib/backups/BringList.svelte";
  import { again, type Again, type Contents, type Had, type Part } from "../lib/backups/bring";
  import FixPlace from "../lib/backups/FixPlace.svelte";
  import type { ManageKind } from "../lib/backups/ManageDialogs.svelte";
  import {
    cloudDestinations,
    isReplicationJobFailing,
    sharedAppBackups,
    snapshotAccess,
    snapshotFolders,
    installedAppPools,
    omittedAtTry,
    type AppBackupInventory,
    type AppBackupJob,
    type AppBackupPoint,
    type AppArchivePage,
    type CloudEntry,
    type CloudSnapshot,
    type CloudStatus,
    type DestinationKind,
    type ReplicationInventory,
    type SmartFolderSnapshots,
  } from "../lib/backups/model";
  import { appDisplayName, cloudTitle, named } from "../lib/backups/names";
  import { appTrouble, items, joining, places, snapshotState, verdict, type Item, type LocalPlace, type Place } from "../lib/backups/overview";
  import TriedDialog from "../lib/backups/TriedDialog.svelte";
  import type { RestoreTarget } from "../lib/backups/RestoreDialog.svelte";
  import { describe } from "../lib/errors";
  import { bytes } from "../lib/format";
  import { currentLocale, t } from "../lib/i18n";
  import { markClosed, type Source } from "../lib/settings/cloudRestore";
  import { smartRebuildInfo } from "../lib/storage/pools";
  import { folderLayout, status as parseSmartPools } from "../lib/storage/smart";
  import { Badge, Button, Icon, PageHeader, Row, Section, Switch, showToast } from "../lib/ui";
  import { pollVisible } from "../lib/poll";

  export type BackupsDemoData = {
    nowSec: number;
    datasetSnapshots: Record<string, SnapshotWithSize[]>;
    smartFolders: SmartFolderSnapshots[];
    appInventory: AppBackupInventory;
    appPoints: AppBackupPoint[];
    appNames: Record<string, string>;
    localCopies?: string[];
    cloudStatus: CloudStatus;
    cloudSnapshots: CloudSnapshot[];
    cloudSources: Source[];
    places: LocalPlace[];
    replication: ReplicationInventory;
    peers: Peer[];
    openRestore?: RestoreTarget | null;
    contents?: Contents;
    demoCloudEntries?: CloudEntry[];
    demoLocalEntries?: FileEntry[];
  };

  let {
    storage,
    onchanged,
    loadSnapshots,
    browse,
    demoData,
    onopenservers,
    onopenstorage,
    onopenvms,
    onopenfolder,
  }: {
    storage: StorageOverview;
    onchanged: () => void;
    loadSnapshots?: (dataset: string) => Promise<SnapshotWithSize[]>;
    browse?: (share: string, snapshot: FileSnapshot) => void;
    demoData?: BackupsDemoData;
    onopenservers?: () => void;
    onopenstorage?: (page: "disks" | "pools" | "shares", folder?: Again) => void;
    onopenvms?: () => void;
    onopenfolder?: (pool: string, folder: string, people?: Had[]) => void;
  } = $props();

  let nowSec = $state(Math.floor(Date.now() / 1000));
  let datasetSnapshots = $state<Record<string, SnapshotWithSize[]>>({});
  let smartLayouts = $state<string[]>([]);
  let smartFolders = $state<SmartFolderSnapshots[]>([]);
  let appInventory = $state<AppBackupInventory | null>(null);
  let appPoints = $state<AppBackupPoint[]>([]);
  let appPointCount = $state(0);
  let appJob = $state<AppBackupJob | null>(null);
  let appPools = $state<Record<string, string>>({});
  let catalogueNames = $state<Record<string, string>>({});
  let localCopies = $state<string[]>([]);
  const appNames = $derived(
    Object.keys(catalogueNames).length ? { "": t("backups-app-removed"), ...catalogueNames, ...appInventory?.customNames } : {},
  );
  let cloudStatus = $state<CloudStatus | null>(null);
  let cloudSnapshots = $state<CloudSnapshot[]>([]);
  let cloudSources = $state<Source[]>([]);
  let cloudSourcesFailed = $state(false);
  /** The shared folders that the signed-in person can open. */
  let openShares = $state<string[] | null>(null);
  let localPlaces = $state<LocalPlace[] | null>(null);
  let replication = $state<ReplicationInventory | null>(null);
  let peers = $state<Peer[]>([]);
  let loadErrors = $state<Partial<Record<DestinationKind, string>>>({});

  let loading = $state(true);
  let runningAll = $state(false);

  let restoreOpen = $state(false);
  let restoreTarget = $state<RestoreTarget | null>(null);
  let manageOpen = $state<ManageKind>(null);
  let manageApp = $state("");
  let setupOpen = $state(false), setupLoaded = $state(false);
  let bringOpen = $state(false), bringLoaded = $state(false);
  let whatOpen = $state(false), whatLoaded = $state(false);
  let cloudManaged = $state("");
  let triedOpen = $state(false), triedPlace = $state("");
  let trying = $state("");
  // Keep dialogs mounted after first use so native close and focus restoration run.
  let restoreLoaded = $state(false);
  let manageLoaded = $state(false);
  $effect(() => {
    if (restoreOpen) restoreLoaded = true;
    if (manageOpen) manageLoaded = true;
    else manageApp = "";
  });

  const datasets = $derived(snapshotFolders(storage));

  async function loadAll() {
    if (demoData) {
      nowSec = demoData.nowSec;
      datasetSnapshots = demoData.datasetSnapshots;
      smartFolders = demoData.smartFolders;
      appInventory = demoData.appInventory;
      appPoints = demoData.appPoints;
      appPointCount = appPoints.length;
      catalogueNames = demoData.appNames;
      localCopies = demoData.localCopies ?? [];
      cloudStatus = demoData.cloudStatus;
      cloudSnapshots = demoData.cloudSnapshots;
      cloudSources = demoData.cloudSources;
      localPlaces = demoData.places;
      replication = demoData.replication;
      peers = demoData.peers;
      loadErrors = {};
      loading = false;
      if (demoData.openRestore) {
        restoreTarget = demoData.openRestore;
        restoreOpen = true;
      }
      if (demoData.contents) openBring();
      return;
    }

    nowSec = Math.floor(Date.now() / 1000);
    const nextErrors: Partial<Record<DestinationKind, string>> = {};

    await Promise.all([
      (async () => {
        try {
          if (loadSnapshots && loadSnapshots !== api.snapshots) {
            const entries = await Promise.all(datasets.map(async (d) => [d.name, await loadSnapshots(d.name)] as const));
            datasetSnapshots = Object.fromEntries(entries);
          } else {
            const all = await api.allSnapshots();
            const grouped: Record<string, SnapshotWithSize[]> = {};
            for (const snap of all) {
              (grouped[snap.dataset] ??= []).push(snap);
            }
            datasetSnapshots = grouped;
          }
        } catch (e) {
          datasetSnapshots = {};
          nextErrors.snapshots = describe(e);
        }
      })(),

      api
        .smartPools()
        .then(async (raw) => {
          const status = parseSmartPools(raw);
          const parsed = status.pools.filter((p) => p.recordState !== "destroyed");
          if (status.busy || status.activity || parsed.some((p) => !p.inventory))
            nextErrors.snapshots = t("ui-pools-smart-pools-couldn-t-be-checked");
          smartLayouts = parsed.flatMap((p) => p.inventory
            ? p.inventory.folders.filter((f) => !f.retainedUntil).map((f) => folderLayout(p.inventory, f.area).label)
            : ["ui-smart-pool-unknown"]);
          const access = parsed.length ? await files.shares().catch(() => []) : [];
          smartFolders = parsed.flatMap((p) =>
            (p.inventory?.folders ?? [])
              .filter((f) => !f.retainedUntil)
              .map((folder) => {
                const share = "sp-" + folder.id;
                const damaged = p.damagedFolders?.includes(folder.id) ?? false;
                return {
                  pool: p.pool,
                  waitingTime: folder.snapshotWaitingFor === "repair" ? smartRebuildInfo(p, t)?.eta : null,
                  folder,
                  share,
                  label: `${p.inventory?.name ?? t("ui-smart-pool-smart-pool")} / ${folder.name}`,
                  damaged,
                  snapshotHint: snapshotAccess(folder, access.some((s) => s.name === share && s.snapshots), folderLayout(p.inventory, folder.area).readable, damaged),
                };
              }),
          );
        })
        .catch((e) => {
          nextErrors.snapshots = describe(e);
          smartLayouts = [];
          smartFolders = [];
        }),

      api
        .appBackup<AppBackupInventory>("list")
        .then(async (inv) => {
          appInventory = inv;
          const perTarget = await Promise.all(
            inv.targets.map(async (target) => {
              const arch = await api.appBackup<AppArchivePage>("archives", { target, key: "", summary: true })
                .catch((e) => {
                  nextErrors.apps = describe(e);
                  return { points: [] as AppBackupPoint[], total: 0 };
                });
              return { points: arch.points.map((pt) => ({ ...pt, target })), total: arch.total };
            }),
          );
          appPoints = perTarget.flatMap((page) => page.points).sort((a, b) => b.at - a.at);
          appPointCount = perTarget.reduce((sum, page) => sum + page.total, 0);
          appJob = await api.appBackup<AppBackupJob | null>("status").catch(() => null);
        })
        .catch((e) => {
          appInventory = null;
          appPoints = [];
          appPointCount = 0;
          nextErrors.apps = describe(e);
        }),

      api
        .apps(false)
        .then((overview) => {
          appPools = installedAppPools(overview.installed);
          catalogueNames = Object.fromEntries([...overview.catalogue, ...overview.installed].map((a) => [a.id, a.name]));
          localCopies = overview.catalogue.filter((a) => a.localCopies).map((a) => a.id);
        })
        .catch(() => { appPools = {}; }),

      // 3. Cloud backup status (includes history[] and repositoryBytes)
      api
        .cloudBackup<CloudStatus>("status")
        .then(async (st) => {
          cloudStatus = st;
          if (st.job?.done && !st.job.error && st.job.action === "snapshots" && Array.isArray(st.job.data)) {
            cloudSnapshots = st.job.data as CloudSnapshot[];
          }
        })
        .catch((e) => {
          cloudStatus = null;
          nextErrors.cloud = describe(e);
        }),

      api
        .cloudBackup<Source[]>("sources")
        .then((sources) => {
          cloudSources = named(sources);
          cloudSourcesFailed = false;
        })
        .catch(() => {
          cloudSourcesFailed = true;
        }),

      files
        .shares()
        .then((found) => (openShares = found.map((s) => s.name)))
        .catch(() => (openShares = null)),

      api
        .cloudBackup<LocalPlace[]>("places")
        .then((found) => (localPlaces = found))
        .catch(() => (localPlaces = null)),

      api
        .replication<ReplicationInventory>({ action: "list" })
        .then((r) => {
          replication = r;
        })
        .catch((e) => {
          replication = null;
          nextErrors.replication = describe(e);
        }),

      api
        .peers()
        .then((p) => {
          peers = p.peers;
        })
        .catch(() => {
          peers = [];
        }),
    ]);

    loadErrors = nextErrors;
    loading = false;
  }

  onMount(() => {
    void loadAll();
    if (demoData) return;
    return pollVisible(() => {
      const appBusy = appJob && !appJob.done;
      const waiting = manageOpen === "snapshots" && smartFolders.some(({ folder }) => folder.snapshotWaiting === "busy");
      if (waiting || all.some((p) => p.running || p.trying || (p.dest.bring && !p.dest.bring.ended)) || appBusy) void loadAll();
    }, 3000);
  });

  const all = $derived(places(cloudStatus, localPlaces));
  const list = $derived(items(all, cloudSources, nowSec).map((i) => (i.id.startsWith("pool:") ? { ...i, name: t("backups-all-on-pool", { name: homeLabel($backupHomes, i.name) }) } : i)));
  const main = $derived(verdict(all, list, nowSec));
  const choices = $derived([
    ...cloudSources,
    ...list.filter((i) => i.id !== "config" && !i.id.startsWith("pool:") && !cloudSources.some((s) => s.id === i.id)).map((i) => ({ id: i.id, name: i.name, path: "", writable: false, bytes: null })),
  ]);
  const away = $derived("place" in main && main.place?.gone ? main.place.local : null);
  const bringing = $derived(all.find((p) => p.dest.bring)?.dest);
  const placeTried = $derived(all.find((p) => p.dest.id === triedPlace)?.dest);
  const asleep = $derived(list.filter((i) => i.state === "locked").map((i) => i.name));
  const damaged = $derived(
    smartFolders.filter((s) => s.damaged && list.some((i) => i.id === "smart:" + s.folder.id && i.state !== "out")).map((s) => s.folder.name),
  );
  const running = $derived(all.find((p) => p.running) ?? null);
  const first = $derived(!!running && !running.last);
  const newest = $derived(Math.max(0, ...all.map((p) => p.last ?? 0)));
  const next = $derived(Math.min(...all.flatMap((p) => p.dest.due ?? [])));
  function visibleItems(items: Item[]) {
    const rows = new Map<string, Item>();
    for (const item of items) {
      const pool = archivePool($backupHomes, item.id);
      if (!pool) {
        rows.set(item.id, item);
        continue;
      }
      const key = JSON.stringify([pool, item.state, item.partly]);
      const row = rows.get(key);
      if (!row) rows.set(key, { ...item, name: pool + " · " + t("backup-app-copies") });
      else {
        row.bytes = row.bytes === null || item.bytes === null ? null : row.bytes + item.bytes;
        row.at = row.at === null || item.at === null ? null : Math.min(row.at, item.at);
      }
    }
    return [...rows.values()];
  }
  const groups = $derived(
    (["folders", "apps", "vms", "server"] as const).map((id) => ({ id, items: visibleItems(list.filter((i) => i.group === id)) })).filter((g) => g.items.length),
  );
  const joins = $derived(all.length > 0 && all.every((p) => p.dest.plan!.policy.all));
  const risks = $derived(!all.length && !loadErrors.cloud);
  const layouts = $derived([...new Set([...smartLayouts, ...(storage?.pools ?? []).map((p) => "layout-" + p.layout)])]);
  const diskSummary = $derived(!storage || loadErrors.snapshots || !layouts.length
    ? t("ui-smart-pool-unknown")
    : layouts.length === 1 && layouts[0] === "layout-mirror"
      ? t("backup-mirror")
      : t("pool-layout") + " · " + layouts.map((key) => t(key)).join(", "));
  const versions = $derived(snapshotState(storage, datasetSnapshots, smartFolders, nowSec));
  const apps = $derived(appTrouble(appInventory, appPoints, nowSec));
  const failedCopies = $derived((replication?.jobs ?? []).filter(isReplicationJobFailing));
  const loadErrorList = $derived(Object.values(loadErrors));
  const sharedBackups = $derived(sharedAppBackups(appInventory, appPoints));
  const olderShared = $derived(
    [...new Set(appPoints.flatMap((p) => (p.target && appInventory?.shared?.[p.target] ? [p.target] : [])))]
      .filter((target) => !sharedBackups.some((b) => b.target === target)),
  );

  const peerName = (id: string) => peers.find((p) => p.id === id)?.name ?? t("backups-linked");
  const copyPeers = $derived([...new Set([...(replication?.jobs ?? []), ...(replication?.targets ?? [])].map((r) => peerName(r.peer)))]);
  const managedCloud = $derived(cloudDestinations(cloudStatus).find((d) => (d.id ?? "default") === cloudManaged) ?? cloudStatus);
  const appRunning = $derived(!!appJob && !appJob.done);

  const placeIcon = (p: Place) => (p.local ? (p.local.disk ? "usb" : "database") : p.dest.plan?.kind === "sftp" ? "server" : "globe");
  const waits = (p: Place) => p.running && p.dest.job!.phase === "locked";
  function placeText(p: Place): string {
    if (p.running && p.dest.job!.action === "try") return t("backups-tried-now");
    if (p.running) return p.dest.job!.bytes ? (p.dest.job!.total ? t("backups-progress", { done: bytes(p.dest.job!.bytes), total: bytes(p.dest.job!.total) }) : bytes(p.dest.job!.bytes)) : t("backups-preparing");
    if (p.gone) return p.last ? t("backups-gone-since", { day: day(p.last) }) : "";
    if (p.error) return p.error;
    const { policy } = p.dest.plan!;
    const used = p.space ? t("backups-used", { used: bytes(p.space.total - p.space.free), total: bytes(p.space.total) }) : p.dest.repositoryBytes != null ? t("backups-holds", { size: bytes(p.dest.repositoryBytes) }) : "";
    return [policy.all ? t("backups-kept-all") : t("backups-kept-last", { count: policy.keep }), used, p.dest.uncleaned ? t("backups-uncleaned") : ""].filter(Boolean).join(" · ");
  }

  function day(sec: number): string {
    const at = new Date(sec * 1000);
    const midnight = (d: Date) => new Date(d.getFullYear(), d.getMonth(), d.getDate()).getTime();
    const days = Math.round((midnight(at) - midnight(new Date(nowSec * 1000))) / 86_400_000);
    const early = at.getHours() < 8;
    if (days === 0) return t(!early ? "backups-day-today" : sec <= nowSec ? "backups-day-last-night" : "backups-day-tonight");
    if (days === 1) return t(early ? "backups-day-tonight" : "backups-day-tomorrow");
    if (days === -1) return t("backups-day-yesterday");
    return at.toLocaleDateString(currentLocale(), { day: "numeric", month: "long" });
  }
  const when = (sec: number) => t("backups-day-at", { day: day(sec), time: new Date(sec * 1000).toLocaleTimeString(currentLocale(), { timeStyle: "short" }) });
  const capital = (text: string) => text.charAt(0).toLocaleUpperCase(currentLocale()) + text.slice(1);

  const gone = (p: Place) => t("backups-place-gone", { name: cloudTitle(p.dest, $backupHomes) });
  const reason = (p: Place) => (p.gone ? t(p.local!.disk ? "backups-gone-disk" : "backups-gone-pool") : p.error);
  const headline = $derived.by((): { tone: "ok" | "warn" | "bad" | "calm"; icon: string; title: string; text: string } => {
    const bad = { tone: "bad", icon: "triangle-alert" } as const;
    const last = newest ? t("backups-last", { when: when(newest) }) : "";
    const due = Number.isFinite(next) ? t("backups-next", { when: when(next) }) : "";
    if (first) return { tone: "calm", icon: "shield", title: t("backups-first-running"), text: t("backups-first-running-help") };
    switch (main.kind) {
      case "old":
        return { ...bad, title: t("backups-old", { days: main.days }), text: main.place ? [main.place.gone ? t("backups-sentence", { text: gone(main.place) }) : "", reason(main.place)].filter(Boolean).join(" ") : t("backups-old-help") };
      case "failed":
        return { ...bad, title: main.place.gone ? gone(main.place) : t("backups-failed"), text: [last, reason(main.place)].filter(Boolean).join(" ") };
      case "unsound":
        return { ...bad, title: t("backups-unsound"), text: t("backups-unsound-help", { name: cloudTitle(main.place.dest, $backupHomes) }) };
      case "damaged":
        return { ...bad, title: t("backups-tried-damaged"), text: cloudTitle(main.place.dest, $backupHomes) };
      case "untried":
        return { ...bad, title: t("backups-untried"), text: main.place.dest.tried!.error! };
      case "missed":
        return { ...bad, title: t("backups-some-missed", { count: main.names.length }), text: main.names.map((n) => n || t("backup-setup-settings")).join(", ") };
      case "waiting":
        return { tone: "calm", icon: "shield", title: t(newest ? "backups-new-waiting" : "backups-first-waiting"), text: due };
      case "same":
        return { tone: "warn", icon: "triangle-alert", title: t("backups-same"), text: t("backups-same-help") };
      case "manual":
        return { tone: "warn", icon: "triangle-alert", title: t("backups-by-hand"), text: last };
      case "ok":
        return { tone: "ok", icon: "shield-check", title: t(main.all ? "backups-all-saved" : "backups-chosen-saved"), text: [last, due, t("backups-excluded"), asleep.length ? t("backups-locked", { names: asleep.join(", ") }) : ""].filter(Boolean).join(" ") };
    }
  });

  function triedText(p: Place): string {
    const { tried } = p.dest;
    if (p.trying) return t("backups-tried-now");
    if (!tried) return t("backups-tried-never");
    const result = tried.error ? "unfinished" : tried.badCount ? "bad" : omittedAtTry(p.dest).length ? "saved-ok" : "ok";
    return t(`backups-tried-${result}`, { day: day(tried.at) });
  }
  function openTried(id = "default") {
    triedPlace = id;
    triedOpen = true;
  }
  async function stopWaiting() {
    if (demoData) return;
    await api.cloudBackup("cancel").catch((e) => showToast("error", describe(e)));
    await loadAll();
  }

  async function tryNow(dest: CloudStatus) {
    if (demoData) return openTried(dest.id);
    trying = dest.id ?? "default";
    try {
      cloudStatus = await api.cloudBackup<CloudStatus>("try", { destinationId: dest.id });
    } catch (e) {
      trying = "";
      showToast("error", t("backups-tried"), describe(e));
    }
  }
  $effect(() => {
    const place = all.find((p) => p.dest.id === trying);
    if (!place || place.trying) return;
    trying = "";
    if (place.dest.tried && !place.dest.tried.error) openTried(place.dest.id);
  });

  function openSetup() {
    setupLoaded = setupOpen = true;
  }
  let bringFrom = $state({ place: "", snapshot: "" });
  function openBring(place = "", snapshot = "") {
    bringFrom = { place, snapshot };
    restoreOpen = false;
    bringLoaded = bringOpen = true;
  }
  function openWhat() {
    whatLoaded = whatOpen = true;
  }
  function openManageCloud(dest: CloudStatus) {
    cloudManaged = dest.id ?? "default";
    manageOpen = "cloud";
  }

  let switching = $state(false);
  async function join(on: boolean) {
    if (demoData) return;
    switching = true;
    try {
      for (const { dest } of all) await api.cloudBackup("policy", { destinationId: dest.id, policy: joining(dest.plan!.policy, on, choices) });
    } catch (e) {
      showToast("error", describe(e));
    } finally {
      await loadAll();
      switching = false;
    }
  }

  async function waitForAppJobDone(id: string) {
    while (true) {
      await new Promise((r) => setTimeout(r, 1500));
      const cur = await keepAsking(() => api.appBackup<AppBackupJob | null>("status"));
      appJob = cur;
      if (!cur || cur.id !== id) return false;
      if (cur.done) return cur.phase === "complete";
    }
  }

  async function runAllNow() {
    if (runningAll || demoData) {
      return;
    }
    runningAll = true;
    const started: string[] = [];
    const failed: string[] = [];
    try {
      const clouds = cloudDestinations(cloudStatus).filter((d) => d.plan?.policy.all || d.plan?.policy.sources.length);
      if (clouds.length) {
        await api
          .cloudBackup<CloudStatus>("backup-all")
          .then((st) => {
            cloudStatus = st;
            started.push(...clouds.map(d => cloudTitle(d, $backupHomes)));
          })
          .catch(() => failed.push(...clouds.map(d => cloudTitle(d, $backupHomes))));
      }
      for (const job of replication?.jobs ?? []) {
        if (job.enabled) {
          await api.replication({ action: "run", id: job.id, peer: job.peer }).then(() => started.push(peerName(job.peer))).catch(() => failed.push(peerName(job.peer)));
        }
      }
      const appQueue = apps.planned
        .map((item) => ({ item, target: appInventory?.settings.schedules[item]?.target ?? "" }))
        .filter((e) => e.target && appInventory?.items.includes(e.item));
      if (appQueue.length && !appRunning) {
        // The server accepts only one App Vault job at a time.
        for (const entry of appQueue) {
          try {
            appJob = await api.appBackup<AppBackupJob>("backup", { item: entry.item, target: entry.target });
            if (await waitForAppJobDone(appJob.id)) started.push(appDisplayName(entry.item, appNames));
            else failed.push(appDisplayName(entry.item, appNames));
          } catch {
            failed.push(appDisplayName(entry.item, appNames));
          }
        }
      }
      if (failed.length) {
        showToast("error", t("backups-start-failed"), failed.join(", "));
      } else if (started.length) {
        showToast("success", t("backups-start-done", { names: started.join(", ") }));
      }
      await loadAll();
    } finally {
      runningAll = false;
    }
  }

  function shareAgain(item: Part) {
    const opens = typeof item.result === "object" ? item.result.opens : undefined;
    if (opens && onopenfolder) onopenfolder(opens.pool, opens.folder, item.people);
    else onopenstorage?.("shares", again(item));
  }
  onAssistantChange(() => void loadAll());
</script>

{#snippet thing(i: Item)}
  <Row
    title={i.group === "server" ? t("backups-server-settings") : i.name}
    subtitle={[i.bytes === null ? "" : bytes(i.bytes), i.id.startsWith("folder:") ? t("backups-not-shared") : i.id.startsWith("custom:") ? t("backups-own-app") : i.partly ? t("backups-item-partly") : ""].filter(Boolean).join(" · ") || undefined}
    icon={{ folders: "folder", apps: "box", vms: "monitor", server: "settings" }[i.group]}
    leading={i.id.startsWith("app:") ? tile : undefined}
  >
    {#snippet trailing()}
      <span class="state {i.state}">
        {#if i.state === "ok"}<Icon name="circle-check" size={16} />{:else if i.state === "old"}<Icon name="clock" size={16} />{:else if i.state === "locked"}<Icon name="lock" size={16} />{/if}
        {i.state === "out" ? t("backups-item-out") : i.state === "missed" ? t("backups-item-missed") : i.state === "locked" ? t("backups-item-locked") : i.at === null ? t("backups-item-waiting") : capital(day(i.at))}
      </span>
    {/snippet}
  </Row>
  {#snippet tile()}<img class="tile" src={iconUrl(i.id.slice(4))} alt="" />{/snippet}
{/snippet}

{#if bringing}
  <BringList dest={bringing} places={localPlaces ?? []} sources={cloudSources} {nowSec} demo={!!demoData} onopenshares={onopenstorage && shareAgain} onchanged={() => void loadAll()} />
{:else}
<PageHeader title={t("backups-title")}>
  {#snippet actions()}
    {#if !loading && (all.length || appPoints.length || versions.often || smartFolders.length)}
      <Button size="lg" icon="rotate-ccw" onclick={() => { restoreTarget = all.length ? { kind: "cloud" } : null; restoreOpen = true; }}>{t("backups-bring-back")}</Button>
    {/if}
    {#if all.some((p) => !p.gone)}<Button size="lg" disabled={runningAll || !!running} onclick={runAllNow}>{t("backups-now")}</Button>{/if}
  {/snippet}
</PageHeader>

{#if loading}
  <p role="status">{t("loading")}</p>
{:else if loadErrors.cloud}
  <div class="verdict bad" role="alert">
    <span class="big"><Icon name="triangle-alert" size={26} /></span>
    <div><h2>{t("backups-unreadable")}</h2><p>{loadErrors.cloud}</p></div>
    <Button onclick={() => { loading = true; void loadAll(); }}>{t("backups-retry")}</Button>
  </div>
{:else if all.length}
  <div class="verdict {headline.tone}" role="status">
    <span class="big"><Icon name={headline.icon} size={26} /></span>
    <div><h2>{headline.title}</h2>{#if headline.text}<p>{headline.text}</p>{/if}</div>
    {#if away && onopenstorage}<Button onclick={() => onopenstorage(away.disk ? "disks" : "pools")}>{t(away.disk ? "backups-open-disks" : "overview-next-step-pool-action")}</Button>{/if}
  </div>
{/if}

{#if !loadErrors.cloud && loadErrorList.length}
  <p class="note" role="alert"><Icon name="triangle-alert" size={16} /><span>{t("backups-part-unreadable")} {loadErrorList.join(" ")}</span></p>
{/if}
{#if appInventory && !appInventory.keySaved && (apps.planned.length || appPoints.length)}
  <p class="note"><Icon name="key-round" size={16} /><span><b>{t("app-key-missing")}</b> {t("app-key-body")}</span><Button onclick={() => (manageOpen = "apps")}>{t("app-key-save")}</Button></p>
{/if}
{#if damaged.length}
  <p class="note" role="alert"><Icon name="triangle-alert" size={16} /><span>{t("backups-damaged-files", { folders: damaged.join(", ") })}</span></p>
{/if}
{#if sharedBackups.length}
  <p class="note"><Icon name="triangle-alert" size={16} /><span><b>{t("backups-shared-title", { folder: [...new Set(sharedBackups.map((b) => b.target))].join(", ") })}</b> {t("backups-shared-warning")}</span><Button onclick={() => { manageApp = sharedBackups[0].item; manageOpen = "apps"; }}>{t("backups-shared-change")}</Button></p>
{/if}
{#if olderShared.length}<p class="fine">{t("backups-shared-older", { folder: olderShared.join(", ") })}</p>{/if}

{#if !loading && (risks || all.length || versions.state !== "none" || appInventory?.items.length)}
  <Section title={t(risks ? "backup-risks" : all.length ? "backups-where" : "backups-on-these-disks")}>
    {#if risks}
      <div class="covers">
        <Row icon="triangle-alert" title={t("backup-loss")} subtitle={t("backup-loss-help")}>
          {#snippet trailing()}<Button variant="primary" onclick={openSetup}>{t("backups-set-up")}</Button>{/snippet}
        </Row>
      </div>
    {/if}
    {#each all as p (p.dest.id)}
      <Row icon={placeIcon(p)} title={cloudTitle(p.dest, $backupHomes)} subtitle={placeText(p)} onclick={() => openManageCloud(p.dest)}>
        {#snippet trailing()}
          {#if p.running}<Badge tone="accent">{t("backups-badge-running")}</Badge>
          {:else if p.gone}<Badge tone="error">{t("backups-badge-gone")}</Badge>
          {:else if p.error}<Badge tone="error">{t("backups-badge-failed")}</Badge>
          {:else}<Badge tone="success">{t("backups-badge-connected")}</Badge>{/if}
        {/snippet}
      </Row>
      {#if waits(p)}
        {#snippet stop()}<Button target={cloudTitle(p.dest, $backupHomes)} onclick={stopWaiting}>{t("cancel")}</Button>{/snippet}
        <Row icon="clock" title={t("backups-place-busy")} subtitle={t("backups-place-busy-help")} trailing={stop} />
      {/if}
      {#if p.authError && !p.running && !p.local}<FixPlace dest={p.dest} onfixed={() => void loadAll()} />{/if}
    {/each}
    {#if risks && (!storage || loadErrors.snapshots)}
      <Row icon="history" title={t("backup-mistake")} subtitle={t("ui-smart-pool-unknown")} onclick={versions.total ? () => (manageOpen = "snapshots") : undefined} />
    {:else if versions.state !== "none"}
      <Row icon="history" title={t(risks ? "backup-mistake" : "backups-versions")} subtitle={risks ? t("backup-snap-count") : [versions.often ? t(`backups-often-${versions.often}`) : "", t("backups-versions-help")].filter(Boolean).join(" ")} onclick={() => (manageOpen = "snapshots")}>
        {#snippet trailing()}
          <Badge tone={{ on: "success", off: "neutral", partial: "warning", overdue: "warning" }[versions.state as "on"] as "success"}>
            {versions.state === "partial" || (risks && versions.state === "on") ? t("backups-versions-partial", { covered: versions.covered, total: versions.total }) : versions.state === "overdue" ? t("backups-overdue") : t(versions.state === "on" ? "backups-on" : "backups-off")}
          </Badge>
        {/snippet}
      </Row>
    {/if}
    {#if risks && loadErrors.apps}
      <Row icon="package" title={t("backup-app-loss")} subtitle={t("ui-smart-pool-unknown")} onclick={appInventory ? () => (manageOpen = "apps") : undefined} />
    {:else if appInventory?.items.length || appPoints.length}
      <Row icon="package" title={t(risks ? "backup-app-loss" : "backups-app-copies")} subtitle={appRunning ? `${appDisplayName(appJob!.item, appNames)}${appJob!.bytes ? " · " + bytes(appJob!.bytes) : ""}` : apps.failed.length ? t("backups-apps-failed", { names: apps.failed.map((i) => appDisplayName(i, appNames)).join(", ") }) : apps.overdue.length ? t("backups-apps-overdue", { names: apps.overdue.map((i) => appDisplayName(i, appNames)).join(", ") }) : risks ? t("backup-app-count", { count: appPointCount }) : t("backups-app-copies-help")} onclick={() => (manageOpen = "apps")}>
        {#snippet trailing()}
          {#if appRunning}
            <Badge tone="accent">{t("change-running")}</Badge>
          {:else if appPoints.length && !apps.planned.length && !apps.failed.length && !apps.overdue.length}
            <Badge tone="neutral">{t("app-backup-manual")} · {appPointCount}</Badge>
          {:else}
            <Badge tone={apps.failed.length ? "error" : apps.overdue.length ? "warning" : apps.planned.length ? "success" : "neutral"}>{apps.failed.length ? t("backups-badge-failed") : apps.overdue.length ? t("backups-overdue") : t(apps.planned.length ? "backups-on" : "backups-off")}</Badge>
          {/if}
        {/snippet}
      </Row>
    {/if}
    {#if risks}
      <Row icon="hard-drive" title={t("backup-disk-loss")}
        subtitle={diskSummary}
        onclick={onopenstorage ? () => onopenstorage?.("pools") : undefined} />
    {/if}
    {#if copyPeers.length || peers.length}
      <Row icon="server" title={copyPeers.length ? t("backups-copies", { name: copyPeers.join(", ") }) : t("backups-copies-none")} subtitle={failedCopies.length ? failedCopies[0].status : t("backups-copies-help")} onclick={() => (manageOpen = "replication")}>
        {#snippet trailing()}
          <Badge tone={failedCopies.length ? "error" : copyPeers.length ? "success" : "neutral"}>{failedCopies.length ? t("backups-badge-failed") : t(copyPeers.length ? "backups-on" : "backups-off")}</Badge>
        {/snippet}
      </Row>
    {/if}
    {#if all.length && all.length < 8}
      <Row icon="plus" title={t(all.length === 1 ? "backups-add-second" : "backups-add-more")} subtitle={all.some((p) => !p.local) ? undefined : t("backups-add-help")} onclick={openSetup} />
    {/if}
  </Section>
{/if}

{#if all.length}
  <Section title={t("backups-tried")}>
    {#each all as p (p.dest.id)}
      {@const tried = p.dest.tried}
      {@const opens = !!tried && !tried.error && !p.trying}
      {#snippet button()}<Button disabled={!!running || p.trying || p.gone || !p.last} onclick={() => tryNow(p.dest)}>{t("backups-try")}</Button>{/snippet}
      <Row
        icon="check-check"
        title={all.length > 1 ? cloudTitle(p.dest, $backupHomes) : triedText(p)}
        subtitle={all.length > 1 ? triedText(p) : t("backups-tried-help")}
        detail={p.trying ? undefined : tried?.error || omittedAtTry(p.dest).map((name) => t("backups-tried-omitted", { name })).join(" · ") || undefined}
        onclick={opens ? () => openTried(p.dest.id) : undefined}
        trailing={opens ? undefined : button}
        aside={opens ? button : undefined}
      />
    {/each}
    {#if all.length > 1}<p class="fine">{t("backups-tried-help")}</p>{/if}
  </Section>

  <Section title={t("backup-setup-what-title")}>
    {#snippet actions()}<Button onclick={openWhat}>{t("backups-change")}</Button>{/snippet}
    {#if cloudSourcesFailed}<p class="fine" role="alert">{t("ui-cloud-sources-failed")}</p>{/if}
    {#each groups as g (g.id)}
      <h3>{t(`backups-group-${g.id}`)}</h3>
      {#each g.items as i (i.id)}{@render thing(i)}{/each}
    {/each}
    <div class="line"></div>
    <Row icon="folder-plus" title={t("backups-join")} subtitle={joins ? undefined : t("backups-join-help")}>
      {#snippet trailing()}<Switch size="row" label={t("backups-join")} disabled={switching || cloudSourcesFailed} bind:checked={() => joins, (on) => void join(on)} />{/snippet}
    </Row>
  </Section>
{/if}

{/if}

{#if bringLoaded}
  {#await import("../lib/backups/BringDialog.svelte") then { default: BringDialog }}
    <BringDialog
      bind:open={bringOpen}
      initial={bringFrom}
      dests={all.filter((p) => !p.gone).map((p) => p.dest)}
      sources={cloudSources}
      places={localPlaces ?? []}
      demo={demoData?.contents}
      onopenpools={onopenstorage && (() => onopenstorage("pools"))}
      onstarted={() => void loadAll()}
    />
  {:catch}
    <LoadError />
  {/await}
{/if}

{#if restoreLoaded}
  {#await import("../lib/backups/RestoreDialog.svelte")}
    <p role="status">{t("loading")}</p>
  {:then { default: RestoreDialog }}
    <RestoreDialog
      bind:open={restoreOpen}
      initial={restoreTarget}
      {storage}
      {datasetSnapshots}
      {smartFolders}
      {appInventory}
      {appPoints}
      {appNames}
      {localCopies}
      {appPools}
      {cloudStatus}
      bind:cloudSnapshots
      cloudSources={markClosed(cloudSources, openShares)}
      {replication}
      {peers}
      browseInFiles={browse}
      onwhole={all.some((p) => !p.gone) ? openBring : undefined}
      onchanged={() => {
        onchanged();
        void loadAll();
      }}
      demoCloudEntries={demoData?.demoCloudEntries}
      demoLocalEntries={demoData?.demoLocalEntries}
    />
  {:catch}
    <LoadError />
  {/await}
{/if}

{#if setupLoaded}
  {#await import("../lib/backups/SetupDialog.svelte") then { default: SetupDialog }}
    <SetupDialog
      bind:open={setupOpen}
      adding={!!cloudStatus?.plan}
      sources={cloudSources}
      failed={cloudSourcesFailed}
      onchanged={() => {
        onchanged();
        void loadAll();
      }}
    />
  {:catch}
    <LoadError />
  {/await}
{/if}

{#if whatLoaded}
  {#await import("../lib/backups/WhatDialog.svelte") then { default: WhatDialog }}
    <WhatDialog bind:open={whatOpen} dests={all.map((p) => p.dest)} sources={choices} out={list.filter((i) => i.state === "out").map((i) => i.id)} failed={cloudSourcesFailed} onchanged={() => void loadAll()} />
  {:catch}
    <LoadError />
  {/await}
{/if}

{#if placeTried?.tried}<TriedDialog bind:open={triedOpen} tried={placeTried.tried} omitted={omittedAtTry(placeTried)} />{/if}

{#if manageLoaded}
  {#await import("../lib/backups/ManageDialogs.svelte")}
    <p role="status">{t("loading")}</p>
  {:then { default: ManageDialogs }}
    <ManageDialogs
      bind:active={manageOpen}
      onbrowse={(share, snapshotName) => {
        manageOpen = null;
        restoreTarget = { kind: "snapshots", share, snapshotName };
        restoreOpen = true;
      }}
      {storage}
      {datasetSnapshots}
      {smartFolders}
      cloudStatus={managedCloud}
      {cloudSources}
      {cloudSourcesFailed}
      {appInventory}
      initialApp={manageApp}
      {appNames}
      {peers}
      {onopenservers}
      {onopenvms}
      {onopenfolder}
      onchanged={() => {
        onchanged();
        void loadAll();
      }}
    />
  {:catch}
    <LoadError />
  {/await}
{/if}

<style>
  .verdict { display: flex; align-items: center; gap: 16px; padding: 18px 20px; border-radius: var(--enz-shape-card); background: var(--enz-surface); }
  .verdict > div { flex: 1; min-width: 0; overflow-wrap: anywhere; }
  h2 { margin: 0; font-size: var(--enz-text-title); font-weight: var(--enz-weight-semibold); }
  .verdict p { margin: 3px 0 0; color: var(--enz-text-muted); }
  .big { display: grid; flex: none; place-items: center; width: 52px; height: 52px; border-radius: 50%; background: var(--enz-accent-soft); color: var(--enz-accent-ink-on-soft); }
  .ok .big { background: var(--enz-success-soft); color: var(--enz-tone-success-fg); }
  .warn .big { background: var(--enz-warning-soft); color: var(--enz-tone-warning-fg); }
  .bad .big { background: var(--enz-danger-soft); color: var(--enz-tone-error-fg); }
  .covers :global(.icon) { color: var(--enz-tone-warning-fg); }
  .note { display: flex; align-items: center; gap: 12px; margin: 0; padding: 10px 14px; border-radius: var(--enz-shape-card); background: var(--enz-warning-soft); color: var(--enz-text); }
  .note span { flex: 1; min-width: 0; }
  .note > :global(.icon) { color: var(--enz-tone-warning-fg); }
  .fine { margin: 0; padding: 6px 10px; font-size: var(--enz-text-footnote); color: var(--enz-text-muted); }
  h3 { margin: 0; padding: 14px 10px 4px; font-size: var(--enz-text-label); font-weight: var(--enz-weight-semibold); color: var(--enz-text-muted); }
  h3:first-child { padding-top: 4px; }
  .line { height: 1px; margin: 8px 10px; background: var(--enz-border); }
  .tile { display: block; width: 24px; height: 24px; border-radius: 6px; }
  .state { display: inline-flex; align-items: center; gap: 6px; color: var(--enz-text-muted); }
  .ok > :global(.icon) { color: var(--enz-tone-success-fg); }
  .state.missed { color: var(--enz-tone-error-fg); font-weight: var(--enz-weight-semibold); }
  @media (max-width: 640px) { .verdict { align-items: flex-start; flex-wrap: wrap; } .note { flex-wrap: wrap; } }
</style>
