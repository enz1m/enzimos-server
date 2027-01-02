<script lang="ts">
  import { backupHomes, equivalent } from "../storage/homes";
  import { untrack } from "svelte";
  import { api, files, keepAsking, type FileEntry, type FileSnapshot, type SnapshotWithSize } from "../api/client";
  import type { Peer } from "../api/generated/Peer";
  import type { StorageOverview } from "../api/generated/StorageOverview";
  import { describe } from "../errors";
  import { bytes } from "../format";
  import { currentLocale, t } from "../i18n";
  import { homeLabel, homeOptions } from "../storage/WorkloadHomes.svelte";
  import { targetOptions } from "./targets";
  import { restoreChoices, type Source } from "../settings/cloudRestore";
  import ChangeDialog from "../storage/ChangeDialog.svelte";
  import { Badge, Button, Dialog, Icon, Question, Row, Segmented, SelectField, TextField, showToast } from "../ui";
  import {
    smartHistory,
    cloudDestinations,
    type AppBackupInventory,
    type AppBackupPoint,
    type AppArchivePage,
    type CloudEntry,
    type CloudSnapshot,
    type CloudStatus,
    type DestinationKind,
    type ReplicationInventory,
    type SmartFolderSnapshots,
  } from "./model";
  import { appDisplayName, cloudTitle } from "./names";

  export type RestoreTarget = {
    kind?: DestinationKind;
    share?: string;
    snapshotName?: string;
    cloudDestination?: string;
    cloudSnapshotId?: string;
    appPointId?: string;
    appTarget?: string;
    replicationTargetId?: string;
    replicationPointId?: string;
    dayLabel?: string;
  };

  let {
    open = $bindable(false),
    initial = null,
    storage,
    datasetSnapshots,
    smartFolders,
    appInventory,
    appPoints,
    appNames,
    localCopies,
    appPools,
    cloudStatus,
    cloudSnapshots = $bindable<CloudSnapshot[]>([]),
    cloudSources,
    replication,
    peers,
    browseInFiles,
    onwhole,
    onchanged,
    demoCloudEntries,
    demoLocalEntries,
  }: {
    open: boolean;
    initial?: RestoreTarget | null;
    storage: StorageOverview | null;
    datasetSnapshots: Record<string, SnapshotWithSize[]>;
    smartFolders: SmartFolderSnapshots[];
    appInventory: AppBackupInventory | null;
    appPoints: AppBackupPoint[];
    appNames: Record<string, string>;
    /** The apps whose data browsers and phones keep too. */
    localCopies: string[];
    appPools: Record<string, string>;
    cloudStatus: CloudStatus | null;
    cloudSnapshots?: CloudSnapshot[];
    cloudSources: Source[];
    replication: ReplicationInventory | null;
    peers: Peer[];
    browseInFiles?: (share: string, snapshot: FileSnapshot) => void;
    onwhole?: (place: string, snapshot: string) => void;
    onchanged?: () => void;
    demoCloudEntries?: CloudEntry[];
    demoLocalEntries?: FileEntry[];
  } = $props();

  let tab = $state<DestinationKind>("snapshots");
  let busy = $state(false);
  let error = $state("");
  let notice = $state("");

  // --- 1. Local snapshots browser state ---
  type ShareOption = { value: string; label: string; snapshots: FileSnapshot[] };
  const shareOptions = $derived.by<ShareOption[]>(() => {
    const list: ShareOption[] = [];
    for (const s of storage?.shares ?? []) {
      const snaps = (datasetSnapshots[s.source] ?? []).map((sn) => ({
        name: sn.name,
        createdAt: sn.createdAt,
      }));
      if (snaps.length) {
        list.push({ value: s.name, label: s.name, snapshots: snaps });
      }
    }
    for (const sf of smartFolders) {
      if (!sf.snapshotHint && (sf.folder.history?.length ?? 0) > 0) {
        list.push({
          value: sf.share,
          label: sf.folder.name,
          snapshots: smartHistory(sf),
        });
      }
    }
    return list;
  });

  let localShare = $state("");
  let localSnap = $state("");
  let localPath = $state("");
  let localEntries = $state<FileEntry[]>([]);
  let localNextCursor = $state<string | null>(null);
  let localSelected = $state<string[]>([]);
  const selectedNames = $derived(new Set(localSelected));
  const allShown = $derived(localEntries.length > 0 && localEntries.every((e) => selectedNames.has(e.name)));
  let localLoading = $state(false);
  let localLoadingMore = $state(false);
  let localReqId = 0;

  let localRestoreJob = $state<{ share: string; id: string; bytes?: number; files?: number } | null>(null);

  const currentShareOption = $derived(shareOptions.find((s) => s.value === localShare));
  const localSnapOptions = $derived(
    (currentShareOption?.snapshots ?? []).map((s) => ({
      value: s.name,
      label: new Date(s.createdAt * 1000).toLocaleString(currentLocale(), {
        month: "short",
        day: "numeric",
        hour: "2-digit",
        minute: "2-digit",
        hour12: false,
      }),
    })),
  );

  async function loadLocalDir(share: string, snap: string, path: string, cursor?: string) {
    const req = ++localReqId;
    if (!cursor) {
      localSelected = [];
      localNextCursor = null;
    }
    if (!share || !snap) {
      localEntries = [];
      localLoading = false;
      localLoadingMore = false;
      return;
    }
    if (demoLocalEntries) {
      localEntries = demoLocalEntries;
      localNextCursor = null;
      return;
    }
    if (cursor) localLoadingMore = true;
    else {
      localLoading = true;
      localEntries = [];
    }
    error = "";
    try {
      const listing = await files.list(share, path, snap, cursor);
      if (req !== localReqId) return;
      localEntries = cursor ? [...localEntries, ...listing.entries] : listing.entries;
      localNextCursor = listing.next ?? null;
    } catch (e) {
      if (req !== localReqId) return;
      error = describe(e);
      if (!cursor) localEntries = [];
    } finally {
      if (req === localReqId) {
        localLoading = false;
        localLoadingMore = false;
      }
    }
  }

  function restoredNotice(paths: string[], restored: string[]): string {
    const requested = new Set(paths);
    const renamed = restored.filter((name) => !requested.has(name));
    const done = t("backups-restored", { count: restored.length });
    return renamed.length ? `${done} ${t("backups-restored-renamed", { count: renamed.length, names: renamed.join(", ") })}` : done;
  }

  async function restoreLocalSelected() {
    if (!localShare || !localSnap || !localSelected.length || localLoading) return;
    busy = true;
    error = "";
    notice = "";
    const share = localShare;
    const paths = localSelected.map((name) => (localPath ? `${localPath}/${name}` : name));
    try {
      const res = await files.restore(share, localSnap, paths);
      localSelected = [];
      if ("restored" in res) {
        notice = restoredNotice(paths, res.restored);
        showToast("success", notice);
        onchanged?.();
      } else if ("job" in res) {
        localRestoreJob = { share, id: res.job, bytes: res.bytes, files: res.files };
        while (open && localRestoreJob && localRestoreJob.id === res.job) {
          await new Promise((r) => setTimeout(r, 800));
          const st = await keepAsking(() => files.restoreStatus(share, res.job));
          if ("restored" in st) {
            localRestoreJob = null;
            notice = restoredNotice(paths, st.restored);
            showToast("success", notice);
            onchanged?.();
            break;
          }
          localRestoreJob = { share, id: res.job, bytes: st.bytes, files: st.files };
          if (st.error) {
            localRestoreJob = null;
            error = st.error;
            break;
          }
          if (st.done) {
            localRestoreJob = null;
            notice = restoredNotice(paths, paths);
            showToast("success", notice);
            onchanged?.();
            break;
          }
        }
      }
    } catch (e) {
      localRestoreJob = null;
      error = describe(e);
    } finally {
      busy = false;
    }
  }

  async function cancelLocalRestore() {
    if (!localRestoreJob) return;
    const current = localRestoreJob;
    try {
      await files.cancelRestore(current.share, current.id);
      localRestoreJob = null;
      notice = t("backups-restore-cancelled");
    } catch (e) {
      error = describe(e);
    }
  }

  function toggleLocalSelect(name: string) {
    if (localSelected.includes(name)) localSelected = localSelected.filter((n) => n !== name);
    else localSelected = [...localSelected, name];
  }

  // --- 2. Cloud backup browser & folder/file restore state ---
  const clouds = $derived(cloudDestinations(cloudStatus));
  const cloudId = (dest: CloudStatus) => dest.id ?? "default";
  let cloudFrom = $state("");
  const cloud = $derived(clouds.find((d) => cloudId(d) === cloudFrom) ?? clouds[0]);
  // The page keeps the snapshots of the first destination only.
  let otherSnapshots = $state<CloudSnapshot[]>([]);
  const snapshots = $derived(cloud === clouds[0] ? cloudSnapshots : otherSnapshots);

  const keptFor = $derived(snapshots.find((s) => s.id === cloudSnapId)?.kept ?? []);

  const cloudCall = (action: string, params: object = {}) =>
    api.cloudBackup<CloudStatus>(action, { ...params, destinationId: cloudFrom });

  function useCloud(id: string) {
    cloudFrom = id;
    otherSnapshots = [];
    cloudEntries = [];
    cloudSnapId = prevCloudSnapId = loadedCloudKey = cloudChosenPath = "";
    cloudFolder = "/";
    void fetchCloudSnapshots();
  }

  let cloudSnapId = $state("");
  let cloudFolder = $state("/");
  let cloudEntries = $state<CloudEntry[]>([]);
  let cloudChosenPath = $state("");
  let cloudDest = $state("");
  let cloudName = $state("");
  let cloudLoading = $state(false);
  let loadedCloudKey = "";

  const restoreLabels = $derived({
    original: t("ui-cloud-original-location"),
    choose: t("ui-cloud-choose-location"),
    shared: (folder: string) => t("backups-shared-folder", { folder }),
  });
  const cloudRestoringFolder = $derived(!!cloudChosenPath && cloudChosenPath === cloudFolder);
  const cloudChoices = $derived(restoreChoices(cloudChosenPath, cloudSources, cloudRestoringFolder, restoreLabels));
  const cloudInvalidFolder = $derived(
    cloudRestoringFolder && (!cloudName.trim() || cloudName.includes("/") || cloudName === "." || cloudName === ".."),
  );
  const cloudSamePath = $derived(
    !cloudRestoringFolder && cloudSources.some((s) => s.id === cloudDest && s.path + "/" + cloudName === cloudChosenPath),
  );

  async function waitForCloudJob(initialStatus: CloudStatus): Promise<{ status: CloudStatus; completed: boolean }> {
    let cur = initialStatus;
    while (cur.job && !cur.job.done) {
      if (!open) return { status: cur, completed: false };
      await new Promise((r) => setTimeout(r, 1000));
      cur = await keepAsking(() => cloudCall("status"));
    }
    return { status: cur, completed: !!cur.job?.done };
  }

  async function fetchCloudSnapshots() {
    if (!cloud || cloudLoading) return;
    if (demoCloudEntries && cloudSnapshots.length) return;
    cloudLoading = true;
    error = "";
    try {
      const { status: st, completed } = await waitForCloudJob(await cloudCall("snapshots"));
      if (!completed) return;
      if (st.job?.error) {
        error = st.job.error;
      } else if (Array.isArray(st.job?.data)) {
        const loaded = st.job.data as CloudSnapshot[];
        if (cloud === clouds[0]) cloudSnapshots = loaded;
        else otherSnapshots = loaded;
        if (!cloudSnapId && loaded.length) {
          cloudSnapId = loaded[0].id;
          await browseCloud(cloudSnapId, "/");
        }
      }
    } catch (e) {
      error = describe(e);
    } finally {
      cloudLoading = false;
    }
  }

  async function browseCloud(id: string, path: string, force = false) {
    const key = `${id}:${path}`;
    if (!force && loadedCloudKey === key) return;
    loadedCloudKey = key;
    cloudSnapId = id;
    cloudFolder = path;
    cloudChosenPath = "";
    if (demoCloudEntries) {
      cloudEntries = demoCloudEntries;
      return;
    }
    cloudLoading = true;
    error = "";
    try {
      const { status: st, completed } = await waitForCloudJob(
        await cloudCall("browse", { snapshot: id, path }),
      );
      if (!completed) return;
      if (st.job?.error) {
        error = st.job.error;
        cloudEntries = [];
        loadedCloudKey = "";
      } else if (Array.isArray(st.job?.data)) {
        cloudEntries = st.job.data as CloudEntry[];
      }
    } catch (e) {
      error = describe(e);
      cloudEntries = [];
      loadedCloudKey = "";
    } finally {
      cloudLoading = false;
    }
  }

  function chooseCloudItem(path: string) {
    cloudChosenPath = path;
    const isFolder = path === cloudFolder;
    const c = restoreChoices(path, cloudSources, isFolder, restoreLabels);
    cloudDest = c.destination;
    cloudName = c.name;
  }

  async function runCloudRestore() {
    if (!cloudSnapId || !cloudChosenPath || !cloudDest) return;
    busy = true;
    error = "";
    notice = "";
    try {
      const { status: st, completed } = await waitForCloudJob(
        await cloudCall("restore", {
          snapshot: cloudSnapId,
          path: cloudChosenPath,
          destination: cloudDest,
          name: cloudName,
          folder: cloudRestoringFolder,
        }),
      );
      if (!completed) {
        notice = t("backups-restore-still");
      } else if (st.job?.error) {
        error = st.job.error;
      } else {
        const restored = (st.job?.data as { restored?: string } | undefined)?.restored ?? cloudName;
        notice = t("backups-restore-done", { path: String(restored) });
        showToast("success", notice);
        cloudChosenPath = "";
        onchanged?.();
      }
    } catch (e) {
      error = describe(e);
    } finally {
      busy = false;
    }
  }

  let appPointId = $state("");
  let appTargetPool = $state("");
  const homes = $derived($backupHomes);
  let foreignTarget = $state("");
  let foreignKey = $state("");
  let foreignPoints = $state<AppBackupPoint[] | null>(null);
  let archiveNext = $state<Record<string, NonNullable<AppArchivePage["next"]>>>({});
  let foreignUnreadable = $state(0);
  let foreignNewer = $state(0);
  let foreignEmpty = $state(false);
  let foreignLoading = $state(false);
  let showForeignKey = $state(false);
  let vmPlan = $state<{ operation: string; params: Record<string, unknown> } | null>(null);
  let vmReviewOpen = $state(false);
  let archiveErrors = $state<Record<string, string>>({});
  let foreignReqId = 0;

  const visibleAppPoints = $derived(foreignPoints !== null ? foreignPoints : appPoints);
  const selectedAppPoint = $derived(visibleAppPoints.find((p) => p.id === appPointId) ?? visibleAppPoints[0]);

  function pointName(point: AppBackupPoint) {
    return point.config?.name || appDisplayName(point.item, appNames);
  }
  const custom = $derived(selectedAppPoint?.item.startsWith("custom:"));
  const removed = $derived(custom && !appInventory?.items.includes(selectedAppPoint.item));
  const customId = $derived(custom ? selectedAppPoint.item.slice(7) : "");
  const boundPool = $derived(custom
    ? appInventory?.customPools[customId] ?? appInventory?.keptPools?.[customId]
    : appPools[selectedAppPoint?.item]);
  const restorePool = $derived(boundPool ?? appTargetPool);
  const closed = $derived(appInventory?.closedPools?.includes(restorePool) || homes.some(h => h.name === restorePool && !h.available));
  const missingDefinition = $derived(custom && !selectedAppPoint.config?.name);
  const unavailable = $derived(closed || missingDefinition);

  async function loadForeignArchives(targetDataset: string, key: string, more = false) {
    const req = ++foreignReqId;
    const trimmed = key.trim();
    if (!more) {
      archiveNext = {};
      archiveErrors = {};
      foreignPoints = null;
      foreignUnreadable = foreignNewer = 0;
      foreignEmpty = false;
    }
    if (trimmed && (trimmed.length !== 64 || !targetDataset)) {
      foreignPoints = [];
      foreignLoading = false;
      return;
    }
    const targets = more ? Object.keys(archiveNext)
      : (appInventory?.targets ?? []).filter(target => !trimmed || equivalent(homes, target, targetDataset));
    if (!targets.length) return;
    foreignLoading = true;
    error = "";
    try {
      const results = await Promise.allSettled(targets.map(async (target) => {
        const res = await api.appBackup<AppArchivePage>("archives", {
          target, key: trimmed, after: more ? archiveNext[target] : undefined,
        });
        return { target, res };
      }));
      if (req !== foreignReqId) return;
      const loaded = results.flatMap((result) => result.status === "fulfilled" ? [result.value] : []);
      results.forEach((result, index) => {
        const target = targets[index];
        if (result.status === "rejected") archiveErrors[target] = describe(result.reason);
        else delete archiveErrors[target];
      });
      const next = { ...archiveNext };
      for (const { target, res } of loaded) {
        if (res.next) next[target] = res.next;
        else delete next[target];
      }
      archiveNext = next;
      const points = loaded.flatMap(({ target, res }) => res.points.map((point) => ({ ...point, target })));
      foreignPoints = [...(more ? foreignPoints ?? [] : []), ...points].sort((a, b) => b.at - a.at);
      if (!more) {
        foreignUnreadable = loaded.reduce((sum, { res }) => sum + res.unreadable, 0);
        foreignNewer = loaded.reduce((sum, { res }) => sum + res.newer, 0);
        foreignEmpty = !Object.keys(archiveErrors).length && !points.length && !foreignUnreadable && !foreignNewer;
        if (!foreignPoints.some((p) => p.id === appPointId)) appPointId = foreignPoints[0]?.id ?? "";
      }
    } catch (e) {
      if (req !== foreignReqId) return;
      error = describe(e);
      if (!more) foreignPoints = [];
    } finally {
      if (req === foreignReqId) foreignLoading = false;
    }
  }

  type AppJob = { id: string; phase: string; done: boolean };
  let appReviewOpen = $state(false);

  async function restoreAppPoint() {
    if (!selectedAppPoint || !restorePool || unavailable) return;
    const targetDataset = selectedAppPoint.target ?? foreignTarget ?? appInventory?.targets[0] ?? "";
    if (!targetDataset) return;
    busy = true;
    error = "";
    notice = "";
    try {
      const params = {
        item: selectedAppPoint.item,
        target: targetDataset,
        key: foreignKey.trim(),
        pool: restorePool,
        id: selectedAppPoint.id,
        confirm: true,
      };
      if (selectedAppPoint.item.startsWith("vm:")) {
        vmPlan = await api.appBackup<{ operation: string; params: Record<string, unknown> }>("definition", params);
        vmReviewOpen = true;
      } else {
        const name = pointName(selectedAppPoint);
        const recreate = removed;
        let job = await api.appBackup<AppJob>("restore", {
          ...params,
          ...(recreate && { recreate }),
        });
        const id = job.id;
        notice = t("backups-app-restoring", { name });
        while (open && !job.done) {
          await new Promise((r) => setTimeout(r, 1000));
          const now = await keepAsking(() => api.appBackup<AppJob | null>("status"));
          if (now?.id !== id) break;
          job = now;
        }
        if (job.done) {
          notice = "";
          if (job.phase === "complete") {
            notice = t("backups-app-restored", { name }) + (recreate ? " " + t("bring-app-off") : "");
            showToast("success", notice);
          } else error = job.phase;
        }
        onchanged?.();
      }
    } catch (e) {
      error = describe(e);
    } finally {
      busy = false;
    }
  }

  const sortedReplicaPoints = $derived.by(() => {
    const rows: {
      targetId: string;
      peer: string;
      dataset: string;
      pointId: string;
      created: number;
      guid: string;
      highlighted: boolean;
    }[] = [];
    for (const target of replication?.targets ?? []) {
      for (const pt of target.points) {
        const highlighted =
          !!initial?.replicationTargetId &&
          target.id === initial.replicationTargetId &&
          (!initial.replicationPointId || pt.id === initial.replicationPointId);
        rows.push({
          targetId: target.id,
          peer: target.peer,
          dataset: target.dataset,
          pointId: pt.id,
          created: pt.created,
          guid: pt.guid,
          highlighted,
        });
      }
    }
    rows.sort((a, b) => {
      if (a.highlighted !== b.highlighted) return a.highlighted ? -1 : 1;
      return b.created - a.created;
    });
    return rows;
  });

  const peerName = (id: string) => peers.find((p) => p.id === id)?.name ?? t("backups-linked");

  async function cloneReplicaPoint(targetId: string, peer: string, pointId: string, guid: string) {
    busy = true;
    error = "";
    notice = "";
    try {
      const out = await api.replication<{ clone?: string } | null>({
        action: "clone",
        id: targetId,
        peer,
        point: pointId,
        guid,
        confirmed: false,
      });
      notice = t("backups-restore-cloned", { name: out?.clone ?? "" });
      showToast("success", notice);
      onchanged?.();
    } catch (e) {
      error = describe(e);
    } finally {
      busy = false;
    }
  }

  // Build available tabs (App Vault shown whenever targets exist so foreign keys work)
  const tabs = $derived.by(() => {
    const items: { value: DestinationKind; label: string }[] = [];
    items.push({ value: "snapshots", label: t("snapshots-title") });
    if (cloud) items.push({ value: "cloud", label: clouds.length > 1 ? t("backups-off-site") : cloudTitle(cloud, $backupHomes) });
    if (appPoints.length || appInventory?.targets.length) items.push({ value: "apps", label: "App Vault" });
    if (sortedReplicaPoints.length) items.push({ value: "replication", label: t("backups-restore-tab-copies") });
    return items;
  });

  let prevTab = "";
  let prevLocalShare = "";
  let prevLocalSnap = "";
  let prevCloudSnapId = "";

  $effect(() => {
    if (!open) {
      loadedCloudKey = "";
      localRestoreJob = null;
      return;
    }
    untrack(() => {
      error = "";
      notice = "";
      loadedCloudKey = "";
      const initKind = initial?.kind ?? "snapshots";
      tab = tabs.some((t) => t.value === initKind) ? initKind : (tabs[0]?.value ?? "snapshots");
      prevTab = tab;

      localShare = initial?.share ?? shareOptions[0]?.value ?? "";
      const opt = shareOptions.find((s) => s.value === localShare);
      localSnap = initial?.snapshotName ?? opt?.snapshots[0]?.name ?? "";
      localPath = "";
      localSelected = [];
      prevLocalShare = localShare;
      prevLocalSnap = localSnap;

      cloudFrom = initial?.cloudDestination ?? (clouds[0] ? cloudId(clouds[0]) : "");
      otherSnapshots = [];
      cloudSnapId = initial?.cloudSnapshotId ?? snapshots[0]?.id ?? "";
      cloudFolder = "/";
      cloudChosenPath = "";
      prevCloudSnapId = cloudSnapId;

      appPointId = initial?.appPointId ?? appPoints[0]?.id ?? "";
      appTargetPool = homeOptions(homes, appInventory?.pools ?? [])[0]?.value ?? "";
      foreignTarget = initial?.appTarget ?? appInventory?.targets[0] ?? "";
      foreignKey = "";
      foreignPoints = null;
      foreignUnreadable = foreignNewer = 0;
      showForeignKey = appPoints.length === 0;

      if (tab === "snapshots" && localShare && localSnap) {
        void loadLocalDir(localShare, localSnap, "");
      } else if (tab === "cloud") {
        if (cloudSnapId) void browseCloud(cloudSnapId, "/", true);
        else void fetchCloudSnapshots();
      }
    });
  });

  $effect(() => {
    if (!open) return;
    if (tab !== prevTab) {
      prevTab = tab;
      error = "";
      notice = "";
      if (tab === "snapshots" && localShare && localSnap && !localEntries.length) {
        void loadLocalDir(localShare, localSnap, localPath);
      } else if (tab === "cloud") {
        if (cloudSnapId) void browseCloud(cloudSnapId, cloudFolder);
        else if (!snapshots.length) void fetchCloudSnapshots();
      }
    }
  });

  $effect(() => {
    if (!open || tab !== "snapshots") return;
    if (localShare && localShare !== prevLocalShare) {
      prevLocalShare = localShare;
      const opt = shareOptions.find((s) => s.value === localShare);
      if (opt && !opt.snapshots.some((s) => s.name === localSnap)) {
        localSnap = opt.snapshots[0]?.name ?? "";
        prevLocalSnap = localSnap;
      }
      localPath = "";
      if (localSnap) void loadLocalDir(localShare, localSnap, "");
    }
  });

  $effect(() => {
    if (!open || tab !== "snapshots") return;
    if (localSnap && localSnap !== prevLocalSnap) {
      prevLocalSnap = localSnap;
      localPath = "";
      if (localShare) void loadLocalDir(localShare, localSnap, "");
    }
  });

  $effect(() => {
    if (!open || tab !== "cloud") return;
    if (cloudSnapId && cloudSnapId !== prevCloudSnapId) {
      prevCloudSnapId = cloudSnapId;
      void browseCloud(cloudSnapId, "/");
    }
  });

  // A refreshed inventory must not load the list again: that clears the result of a restore.
  const hasVault = $derived(!!appInventory?.targets.length);
  $effect(() => {
    if (!open || tab !== "apps") return;
    const target = foreignTarget, key = foreignKey;
    if (hasVault) untrack(() => void loadForeignArchives(target, key));
  });

  const when = (seconds: number) =>
    new Date(seconds * 1000).toLocaleString(currentLocale(), { month: "short", day: "numeric", hour: "2-digit", minute: "2-digit", hour12: false });
  const restoreFacts = $derived.by(() => {
    const facts = [{ label: t("backups-restore-from"), value: tabs.find((s) => s.value === tab)?.label ?? "–" }];
    if (tab === "snapshots") {
      const point = localSnapOptions.find((o) => o.value === localSnap);
      if (point) facts.push({ label: t("backups-restore-point"), value: point.label });
    } else if (tab === "cloud") {
      const point = snapshots.find((s) => s.id === cloudSnapId);
      if (point) facts.push({ label: t("backups-restore-point"), value: when(Date.parse(point.time) / 1000) });
    } else if (tab === "apps" && selectedAppPoint) {
      facts.push(
        { label: t("ui-cloud-app-prefix"), value: pointName(selectedAppPoint) },
        { label: t("backups-restore-point"), value: when(selectedAppPoint.at) },
      );
    }
    return facts;
  });

  function displayPath(path: string) {
    return path.replace(/^\/srv\/pools\/(smart-[a-f0-9]{24})(?=\/|$)/i, (_, name) => "/" + homeLabel(homes, name));
  }
  function leaf(path: string): string {
    return displayPath(path).split("/").pop() || "/";
  }
</script>

<Dialog bind:open title={initial?.dayLabel ? t("backups-restore-title-day", { day: initial.dayLabel }) : t("backups-restore-title")} icon="history" facts={restoreFacts}>
  <div class="restore-body">
    {#if tabs.length > 1}
      <div class="tab-scroll">
        <Segmented label={t("backups-restore-source")} bind:value={tab} options={tabs} />
      </div>
    {/if}

    {#if error}<p class="alert" role="alert">{error}</p>{/if}
    {#if notice}<p class="notice" role="status">{notice}</p>{/if}

    {#if tab === "snapshots"}
      {#if localRestoreJob}
        <div class="job-progress" role="status">
          <span>
            {t("backups-restoring")} {localRestoreJob.files ? `${t("backups-tried-files", { count: localRestoreJob.files })} · ` : ""}{localRestoreJob.bytes ? bytes(localRestoreJob.bytes) : ""}
          </span>
          <Button onclick={cancelLocalRestore}>{t("cancel")}</Button>
        </div>
      {/if}
      {#if !shareOptions.length}
        <p class="empty">{t("backups-restore-no-snaps")}</p>
      {:else}
        <div class="picker-row">
          <SelectField
            label={t("ui-cloud-share-prefix")}
            bind:value={localShare}
            options={shareOptions.map((s) => ({ value: s.value, label: s.label }))}
          />
          <SelectField
            label={t("backups-restore-point")}
            bind:value={localSnap}
            options={localSnapOptions}
          />
        </div>

        <div class="browser-box">
          <div class="browser-bar">
            <span class="crumb">
              {#if localPath}
                <button
                  type="button"
                  class="crumb-up"
                  disabled={localLoading}
                  onclick={() => {
                    const up = localPath.includes("/") ? localPath.slice(0, localPath.lastIndexOf("/")) : "";
                    localPath = up;
                    void loadLocalDir(localShare, localSnap, up);
                  }}
                >
                  <Icon name="chevron-left" size={14} /> {t("backups-restore-up")}
                </button>
              {/if}
              <span>{currentShareOption?.label}{localPath ? "/" + localPath : ""}</span>
            </span>
            {#if browseInFiles && currentShareOption && localSnap}
              {@const found = currentShareOption.snapshots.find((s) => s.name === localSnap)}
              {#if found}
                <Button
                  variant="ghost"
                  onclick={() => {
                    open = false;
                    browseInFiles?.(localShare, found);
                  }}>{t("backups-restore-in-files")}</Button
                >
              {/if}
            {/if}
          </div>

          {#if localLoading}
            <p class="browser-empty">{t("loading")}</p>
          {:else if !localEntries.length}
            <p class="browser-empty">{t("files-empty")}</p>
          {:else}
            <div class="entry-row selection-row">
              <label class="entry-check">
                <input type="checkbox" checked={allShown} indeterminate={!allShown && localSelected.length > 0}
                  disabled={busy || localLoadingMore}
                  onchange={() => localSelected = allShown ? [] : localEntries.map((e) => e.name)} />
                <span>{t("files-select-all")}</span>
              </label>
              {#if localEntries.some((e) => e.kind === "folder")}
                <span class="entry-meta">{t("backups-folder-contents")}</span>
              {/if}
            </div>
            <div class="entry-list">
              {#each localEntries as entry (entry.name)}
                {@const checked = selectedNames.has(entry.name)}
                <div class="entry-row" class:selected={checked}>
                  <label class="entry-check">
                    <input type="checkbox" {checked} disabled={busy} onchange={() => toggleLocalSelect(entry.name)} />
                    <Icon name={entry.kind === "folder" ? "folder" : "file"} size={16} />
                    <span class="entry-name">{entry.name}</span>
                  </label>
                  <span class="entry-meta">
                    {entry.kind === "folder" ? t("snapshots-dataset") : bytes(entry.size)}
                  </span>
                  {#if entry.kind === "folder"}
                    <Button
                      variant="ghost"
                      target={entry.name}
                      disabled={localLoading}
                      onclick={() => {
                        localPath = localPath ? `${localPath}/${entry.name}` : entry.name;
                        void loadLocalDir(localShare, localSnap, localPath);
                      }}>{t("apps-open")}</Button
                    >
                  {/if}
                </div>
              {/each}
              {#if localNextCursor}
                <div class="load-more">
                  <Button
                    disabled={localLoadingMore}
                    onclick={() => loadLocalDir(localShare, localSnap, localPath, localNextCursor ?? undefined)}
                  >
                    {t(localLoadingMore ? "loading" : "files-load-more")}
                  </Button>
                </div>
              {/if}
            </div>
          {/if}
        </div>
      {/if}

    {:else if tab === "cloud"}
      {#if !cloud}
        <p class="empty">{t("backups-restore-no-place")}</p>
      {:else}
        {#if onwhole}<Row icon="rotate-ccw" title={t("bring-whole")} subtitle={t("bring-whole-help")} onclick={() => onwhole?.(cloudId(cloud), cloudSnapId)} />{/if}
        {#if clouds.length > 1}
          <SelectField
            label={t("backups-restore-from")}
            disabled={cloudLoading || busy}
            bind:value={() => cloudId(cloud), useCloud}
            options={clouds.map((d) => ({ value: cloudId(d), label: cloudTitle(d, $backupHomes) }))}
          />
        {/if}
        <div class="picker-row">
          <SelectField
            label={t("backups-restore-point")}
            disabled={cloudLoading || busy}
            bind:value={cloudSnapId}
            options={snapshots.map((s) => ({
              value: s.id,
              label: `${new Date(s.time).toLocaleString(currentLocale(), { month: "short", day: "numeric", hour: "2-digit", minute: "2-digit", hour12: false })} · ${s.kept?.length ? t("backups-copy-kept") : s.id.slice(0, 8)}`,
            }))}
            hint={keptFor.length ? t("backups-copy-kept-help", { names: new Intl.ListFormat(currentLocale()).format(keptFor) }) : undefined}
          />
          <div class="picker-btn">
            <Button disabled={cloudLoading || busy} onclick={fetchCloudSnapshots}>{t("backups-restore-refresh")}</Button>
          </div>
        </div>

        {#if cloudSnapId}
          <div class="browser-box">
            <div class="browser-bar">
              <span class="crumb">
                {#if cloudFolder !== "/"}
                  <button
                    type="button"
                    class="crumb-up"
                    disabled={cloudLoading}
                    onclick={() => {
                      const up = cloudFolder.slice(0, cloudFolder.lastIndexOf("/")) || "/";
                      void browseCloud(cloudSnapId, up);
                    }}
                  >
                    <Icon name="chevron-left" size={14} /> {t("backups-restore-up")}
                  </button>
                {/if}
                <span>{displayPath(cloudFolder)}</span>
              </span>
              {#if cloudFolder !== "/"}
                <Button disabled={cloudLoading || busy} onclick={() => chooseCloudItem(cloudFolder)}>
                  {t("backups-restore-this-folder")}
                </Button>
              {/if}
            </div>

            {#if cloudLoading}
              <p class="browser-empty">{t("loading")}</p>
            {:else if !cloudEntries.length}
              <p class="browser-empty">{t("files-empty")}</p>
            {:else}
              <div class="entry-list">
                {#each cloudEntries as entry (entry.path)}
                  {@const picked = cloudChosenPath === entry.path}
                  <div class="entry-row" class:selected={picked}>
                    <div class="entry-check">
                      <Icon name={entry.type === "dir" ? "folder" : "file"} size={16} />
                      <span class="entry-name">{leaf(entry.path)}</span>
                    </div>
                    <span class="entry-meta">{entry.type === "dir" ? t("snapshots-dataset") : bytes(entry.size || 0)}</span>
                    {#if entry.type === "dir"}
                      <Button target={leaf(entry.path)} variant="ghost" disabled={cloudLoading} onclick={() => browseCloud(cloudSnapId, entry.path)}>
                        {t("apps-open")}
                      </Button>
                    {:else}
                      <Button target={leaf(entry.path)} variant={picked ? "primary" : "default"} disabled={busy} onclick={() => chooseCloudItem(entry.path)}>
                        {t(picked ? "backups-restore-picked" : "ui-custom-apps-select")}
                      </Button>
                    {/if}
                  </div>
                {/each}
              </div>
            {/if}
          </div>

          {#if cloudChosenPath}
            <div class="dest-box">
              <div class="dest-title">
                {t(cloudRestoringFolder ? "backups-restore-folder-named" : "backups-restore-file-named", { name: leaf(cloudChosenPath) })}
              </div>
              {#if cloudChoices.options.length}
                <div class="picker-row">
                  <SelectField
                    label={t("ui-cloud-restore-to")}
                    need={!cloudDest} bind:value={cloudDest}
                    options={cloudChoices.options.map((o) => (o.value !== cloudDest && cloudChoices.closed.includes(o.value) ? { ...o, label: t("backups-no-access", { place: o.label }) } : o))}
                    hint={[cloudDest === "original" && t("backups-restore-original-hint"), cloudChoices.closed.includes(cloudDest) && t("backups-no-access-hint", { shares: t("nav-shares") })].filter(Boolean).join(" ")}
                  />
                  {#if cloudDest && cloudDest !== "original"}
                    <TextField
                      label={t(cloudRestoringFolder ? "backups-restore-new-folder" : "backups-restore-new-path")}
                      need={!cloudName || cloudSamePath || cloudInvalidFolder} bind:value={cloudName}
                      error={cloudInvalidFolder
                        ? t("backups-restore-bad-folder")
                        : cloudSamePath
                          ? t("ui-cloud-same-path")
                          : undefined}
                    />
                  {/if}
                </div>
              {:else}
                <p class="empty">{t("backups-restore-no-share")}</p>
              {/if}
            </div>
          {/if}
        {:else if !cloudLoading}
          <p class="empty">{t("backups-restore-press-refresh", { name: cloudTitle(cloud, $backupHomes) })}</p>
        {/if}
      {/if}

    {:else if tab === "apps"}
      {#if foreignLoading}
        <p class="empty">{t("loading")}</p>
      {:else if !visibleAppPoints.length}
        {#if Object.keys(archiveErrors).length}
          {#each Object.entries(archiveErrors) as [target, reason]}
            <p class="alert" role="alert">{homeLabel(homes, target)} · {reason}</p>
          {/each}
        {:else}
          <p class="empty">
            {t(!foreignKey.trim() ? "backups-restore-no-apps" : foreignEmpty ? "backups-restore-empty" : "backups-restore-wrong-key")}
          </p>
        {/if}
      {:else}
        <div class="picker-row">
          <SelectField
            label={t("backups-restore-archive")}
            bind:value={appPointId}
            options={visibleAppPoints.map((p) => {
              const size = p.bytes !== null && p.bytes !== undefined ? ` · ${bytes(p.bytes)}` : "";
              const when = new Date(p.at * 1000).toLocaleString(currentLocale(), {
                month: "short",
                day: "numeric",
                hour: "2-digit",
                minute: "2-digit",
                hour12: false,
              });
              return { value: p.id, label: `${pointName(p)} · ${when}${size}` };
            })}
          />
          <SelectField
            label={t("backups-restore-pool")}
            disabled={!!boundPool}
            bind:value={() => restorePool, (pool) => appTargetPool = pool}
            options={homeOptions(homes, appInventory?.pools ?? [], boundPool ? [boundPool] : [])}
          />
        </div>
      {/if}

      {#if closed || missingDefinition}
        <p role="alert">{t(closed ? "backups-open-pool" : "backups-app-missing")}</p>
      {:else if removed}
        <p>{t("backups-app-first")}</p>
      {/if}
      {#if Object.keys(archiveNext).length}
        <Button disabled={foreignLoading} onclick={() => loadForeignArchives(foreignTarget, foreignKey, true)}>{t("files-load-more")}</Button>
      {/if}
      <details class="advanced" bind:open={showForeignKey}>
        <summary>{t("backups-restore-foreign")}</summary>
        <div class="advanced-body">
          {#if (appInventory?.targets.length ?? 0) > 1}
            <SelectField
              label={t("backups-vault-target")}
              bind:value={foreignTarget}
              options={targetOptions(appInventory, homes, [foreignTarget])}
            />
          {/if}
          {#if visibleAppPoints.length && archiveErrors[foreignTarget]}
            <p class="alert" role="alert">{homeLabel(homes, foreignTarget)} · {archiveErrors[foreignTarget]}</p>
          {/if}
          <TextField
            label={t("backups-restore-foreign-key")}
            type="password"
            autocomplete="off"
            bind:value={foreignKey}
            hint={[
              foreignUnreadable && t("app-backup-unreadable", { count: foreignUnreadable }),
              foreignNewer && t("app-backup-newer", { count: foreignNewer }),
            ]
              .filter(Boolean)
              .join(" ") || undefined}
          />
        </div>
      </details>

    <!-- TAB 4: INCOMING REPLICA -->
    {:else if tab === "replication"}
      {#if !sortedReplicaPoints.length}
        <p class="empty">{t("backups-restore-no-copies")}</p>
      {:else}
        <div class="entry-list boxed">
          {#each sortedReplicaPoints as row (row.targetId + ":" + row.pointId)}
            {@const created = new Date(row.created * 1000).toLocaleString(currentLocale(), { month: "short", day: "numeric", hour: "2-digit", minute: "2-digit", hour12: false })}
            <div class="entry-row" class:selected={row.highlighted}>
              <div class="entry-check">
                <Icon name="server" size={16} />
                <div>
                  <div class="entry-name">
                    {peerName(row.peer)} · {row.dataset}
                    {#if row.highlighted}<Badge tone="accent">{t("backups-restore-day")}</Badge>{/if}
                  </div>
                  <div class="entry-sub">
                    {created}
                  </div>
                </div>
              </div>
              <Button target={`${peerName(row.peer)} · ${row.dataset} · ${created}`} disabled={busy} onclick={() => cloneReplicaPoint(row.targetId, row.peer, row.pointId, row.guid)}>
                {t("backups-restore-clone")}
              </Button>
            </div>
          {/each}
        </div>
      {/if}
    {/if}
  </div>

  {#snippet actions()}
    <Button onclick={() => (open = false)}>{t("close")}</Button>
    {#if tab === "snapshots"}
      <Button
        variant="primary"
        disabled={busy || localLoading} invalid={!localSelected.length && t("form-restore")}
        onclick={restoreLocalSelected}
      >
        {t("backups-restore-selected", { count: localSelected.length })}
      </Button>
    {:else if tab === "cloud" && cloudChosenPath}
      <Button
        variant="primary"
        disabled={busy} invalid={!cloudDest || cloudInvalidFolder || cloudSamePath || (cloudDest !== "original" && !cloudName)}
        onclick={runCloudRestore}
      >
        {t(cloudRestoringFolder ? "backups-restore-folder" : "backups-restore-file")}
      </Button>
    {:else if tab === "apps" && selectedAppPoint}
      <Button
        variant="destructive"
        disabled={busy || !restorePool || unavailable}
        onclick={() => (selectedAppPoint.item.startsWith("vm:") ? restoreAppPoint() : (appReviewOpen = true))}
      >
        {t(selectedAppPoint.item.startsWith("vm:") ? "backups-restore-vm-settings" : "backups-restore-app")}
      </Button>
    {/if}
  {/snippet}
</Dialog>

<Question
  bind:open={appReviewOpen}
  icon="archive"
  title={selectedAppPoint ? t("backups-app-ask", { name: pointName(selectedAppPoint), when: when(selectedAppPoint.at) }) : ""}
  text={!removed ? t("app-backup-replace") : boundPool ? t("backups-app-recreate") : t("backups-app-recreate-on", { pool: homeLabel(homes, restorePool) })}
  confirm={t("app-backup-restore")}
  destructive
  onconfirm={() => {
    appReviewOpen = false;
    void restoreAppPoint();
  }}
>
  {#if localCopies.some((id) => selectedAppPoint?.item === "app:" + id)}<p>{t("app-backup-local-copies")}</p>{/if}
</Question>

<ChangeDialog
  datasetName={name => homeLabel(homes, name)}
  bind:open={vmReviewOpen}
  title={t("backups-restore-vm-settings")}
  icon="monitor"
  confirm={t("backups-restore-vm")}
  done={t("backups-restore-vm-done")}
  request={() => vmPlan}
  ondone={() => onchanged?.()}
/>

<style>
  .restore-body {
    display: flex;
    flex-direction: column;
    gap: var(--enz-space-6);
    min-width: 0;
  }

  .tab-scroll {
    overflow-x: auto;
    max-width: 100%;
    padding-bottom: 2px;
  }

  .job-progress {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 10px;
    padding: 8px 12px;
    border-radius: var(--enz-radius-md);
    background: var(--enz-accent-soft);
    font-size: var(--enz-text-footnote);
  }

  .picker-row {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(min(100%, 200px), 1fr));
    gap: var(--enz-space-5);
    align-items: end;
  }

  .picker-btn {
    display: flex;
    justify-content: flex-end;
  }

  .browser-box {
    border: 1px solid var(--enz-border);
    border-radius: var(--enz-shape-card);
    overflow: hidden;
    background: var(--enz-background);
  }

  .browser-bar {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--enz-space-4);
    padding: 8px 12px;
    border-bottom: 1px solid var(--enz-border);
    background: var(--enz-surface);
    font-size: var(--enz-text-footnote);
    font-weight: var(--enz-weight-semibold);
  }

  .crumb {
    display: inline-flex;
    align-items: center;
    gap: 8px;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .crumb-up {
    appearance: none;
    border: 1px solid var(--enz-border);
    background: var(--enz-button-bg);
    color: var(--enz-text);
    border-radius: var(--enz-shape-button);
    padding: 2px 8px;
    font: inherit;
    font-size: var(--enz-text-label);
    display: inline-flex;
    align-items: center;
    gap: 2px;
    cursor: pointer;
  }

  .entry-list {
    max-height: 250px;
    overflow-y: auto;
    display: flex;
    flex-direction: column;
  }

  .entry-list.boxed {
    border: 1px solid var(--enz-border);
    border-radius: var(--enz-shape-card);
  }

  .entry-row {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--enz-space-4);
    padding: 9px 12px;
    border-bottom: 1px solid var(--enz-border);
    background: var(--enz-surface);
    min-height: 44px;
  }

  .selection-row .entry-meta {
    max-width: 55%;
    white-space: normal;
    text-align: end;
  }

  .entry-row:last-child {
    border-bottom: 0;
  }

  .entry-row.selected {
    background: var(--enz-accent-soft);
  }

  .entry-check {
    display: flex;
    align-items: center;
    gap: 8px;
    min-width: 0;
    flex: 1;
    cursor: pointer;
  }

  .entry-name {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    font-weight: var(--enz-weight-medium);
    overflow: hidden;
    overflow-wrap: anywhere;
    white-space: normal;
  }

  .entry-sub {
    font-size: var(--enz-text-footnote);
    color: var(--enz-text-muted);
  }

  .entry-meta {
    font-size: var(--enz-text-footnote);
    color: var(--enz-text-muted);
    white-space: nowrap;
  }

  .load-more {
    display: flex;
    justify-content: center;
    padding: 10px;
    background: var(--enz-surface);
  }

  .dest-box {
    border: 1px solid var(--enz-border);
    border-radius: var(--enz-shape-card);
    padding: 12px 14px;
    display: flex;
    flex-direction: column;
    gap: var(--enz-space-4);
    background: var(--enz-surface-elevated);
  }

  .dest-title {
    font-size: var(--enz-text-body);
    font-weight: var(--enz-weight-semibold);
  }

  .advanced {
    border: 1px solid var(--enz-border);
    border-radius: var(--enz-shape-card);
    padding: 8px 12px;
    font-size: var(--enz-text-footnote);
    color: var(--enz-text-muted);
  }

  .advanced summary {
    cursor: pointer;
    font-weight: var(--enz-weight-medium);
    color: var(--enz-text);
  }

  .advanced-body {
    margin-top: 10px;
    display: grid;
    gap: var(--enz-space-4);
  }

  .browser-empty,
  .empty {
    margin: 0;
    padding: 18px 12px;
    text-align: center;
    color: var(--enz-text-muted);
    font-size: var(--enz-text-footnote);
  }

  .alert {
    margin: 0;
    padding: 8px 12px;
    border-radius: var(--enz-radius-md);
    background: var(--enz-danger-soft);
    color: var(--enz-tone-error-fg);
    font-size: var(--enz-text-footnote);
  }

  .notice {
    margin: 0;
    padding: 8px 12px;
    border-radius: var(--enz-radius-md);
    background: var(--enz-success-soft);
    color: var(--enz-tone-success-fg);
    font-size: var(--enz-text-footnote);
  }
</style>
