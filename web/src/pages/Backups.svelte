<script lang="ts">
  import LoadError from "../lib/LoadError.svelte";
  import { onMount, untrack } from "svelte";
  import { api, files, type FileEntry, type FileSnapshot, type SnapshotWithSize } from "../lib/api/client";
  import type { Peer } from "../lib/api/generated/Peer";
  import type { StorageOverview } from "../lib/api/generated/StorageOverview";
  import type { CloudPreset, ManageKind } from "../lib/backups/ManageDialogs.svelte";
  import {
    appDisplayName,
    buildTimeline,
    cloudDestinations,
    cloudTitle,
    computeHealth,
    defaultSelectedDayKey,
    describeCron,
    formatShortTime,
    formatDayLabel,
    dayKey,
    formatSnapshotScheduleSummary,
    snapshotFolders,
    type AppBackupInventory,
    type AppBackupJob,
    type AppBackupPoint,
    type CloudHealth,
    type CloudEntry,
    type CloudSnapshot,
    type CloudStatus,
    type DayEntry,
    sharedAppBackups,
    type DestinationKind,
    type ReplicationInventory,
    type SmartFolderSnapshots,
  } from "../lib/backups/model";
  import type { RestoreTarget } from "../lib/backups/RestoreDialog.svelte";
  import Timeline from "../lib/backups/Timeline.svelte";
  import { describe } from "../lib/errors";
  import { bytes } from "../lib/format";
  import { t } from "../lib/i18n";
  import type { Source } from "../lib/settings/cloudRestore";
  import { status as parseSmartPools } from "../lib/storage/smart";
  import { Badge, Button, Icon, TextField, showToast } from "../lib/ui";
  import { pollVisible } from "../lib/poll";

  export type BackupsDemoData = {
    nowSec: number;
    datasetSnapshots: Record<string, SnapshotWithSize[]>;
    smartFolders: SmartFolderSnapshots[];
    appInventory: AppBackupInventory;
    appPoints: AppBackupPoint[];
    appNames: Record<string, string>;
    cloudStatus: CloudStatus;
    cloudSnapshots: CloudSnapshot[];
    cloudSources: Source[];
    replication: ReplicationInventory;
    peers: Peer[];
    selectedDayKey?: string;
    openRestore?: RestoreTarget | null;
    openFixExpanded?: boolean;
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
    onopenvms,
  }: {
    storage: StorageOverview;
    onchanged: () => void;
    loadSnapshots?: (dataset: string) => Promise<SnapshotWithSize[]>;
    browse?: (share: string, snapshot: FileSnapshot) => void;
    demoData?: BackupsDemoData;
    onopenservers?: () => void;
    onopenvms?: () => void;
  } = $props();

  let nowSec = $state(Math.floor(Date.now() / 1000));
  let datasetSnapshots = $state<Record<string, SnapshotWithSize[]>>({});
  let smartFolders = $state<SmartFolderSnapshots[]>([]);
  let appInventory = $state<AppBackupInventory | null>(null);
  let appPoints = $state<AppBackupPoint[]>([]);
  let appJob = $state<AppBackupJob | null>(null);
  let catalogueNames = $state<Record<string, string>>({});
  const appNames = $derived(
    Object.keys(catalogueNames).length ? { "": t("backups-app-removed"), ...catalogueNames, ...appInventory?.customNames } : {},
  );
  let cloudStatus = $state<CloudStatus | null>(null);
  let cloudSnapshots = $state<CloudSnapshot[]>([]);
  let cloudSources = $state<Source[]>([]);
  let cloudSourcesFailed = $state(false);
  let replication = $state<ReplicationInventory | null>(null);
  let peers = $state<Peer[]>([]);
  let loadErrors = $state<Partial<Record<DestinationKind, string>>>({});

  let loading = $state(true);
  let runningAll = $state(false);
  let selectedDayKey = $state("");

  // Dialog states
  let restoreOpen = $state(false);
  let restoreTarget = $state<RestoreTarget | null>(null);
  let manageOpen = $state<ManageKind>(null);
  let manageApp = $state("");
  let cloudPreset = $state<CloudPreset | null>(null);
  let cloudMode = $state<"manage" | "add">("manage");
  let cloudManaged = $state("");
  // Keep dialogs mounted after first use so native close and focus restoration run.
  let restoreLoaded = $state(false);
  let manageLoaded = $state(false);
  $effect(() => {
    if (restoreOpen) restoreLoaded = true;
    if (manageOpen) manageLoaded = true;
    else manageApp = "";
  });

  // Inline cloud credential fix state (uses update-credentials — no passwords needed!)
  let fixDest = $state("");
  let fixAccess = $state("");
  let fixSecret = $state("");
  let fixExpanded = $state(false);
  let fixBusy = $state(false);
  let fixError = $state("");

  const datasets = $derived(snapshotFolders(storage));

  async function loadAll() {
    if (demoData) {
      nowSec = demoData.nowSec;
      datasetSnapshots = demoData.datasetSnapshots;
      smartFolders = demoData.smartFolders;
      appInventory = demoData.appInventory;
      appPoints = demoData.appPoints;
      catalogueNames = demoData.appNames;
      cloudStatus = demoData.cloudStatus;
      cloudSnapshots = demoData.cloudSnapshots;
      cloudSources = demoData.cloudSources;
      replication = demoData.replication;
      peers = demoData.peers;
      loadErrors = {};
      loading = false;
      if (demoData.selectedDayKey) selectedDayKey = demoData.selectedDayKey;
      if (demoData.openFixExpanded) openFix("default");
      if (demoData.openRestore) {
        restoreTarget = demoData.openRestore;
        restoreOpen = true;
      }
      return;
    }

    nowSec = Math.floor(Date.now() / 1000);
    const nextErrors: Partial<Record<DestinationKind, string>> = {};

    await Promise.all([
      // 1. Single batch local snapshot query (GET /api/v1/storage/snapshots)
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

      // 1b. Smart pool folders
      api
        .smartPools()
        .then(async (raw) => {
          const parsed = parseSmartPools(raw).pools;
          const grants = parsed.length ? await files.shares().catch(() => []) : [];
          smartFolders = parsed.flatMap((p) =>
            (p.inventory?.folders ?? [])
              .filter((f) => !f.retainedUntil)
              .map((folder) => {
                const share = "sp-" + folder.id;
                return {
                  pool: p.pool,
                  folder,
                  share,
                  label: `${p.inventory?.name ?? p.pool} / ${folder.name}`,
                  accessible: grants.some((s) => s.name === share),
                };
              }),
          );
        })
        .catch(() => {
          smartFolders = [];
        }),

      api
        .appBackup<AppBackupInventory>("list")
        .then(async (inv) => {
          appInventory = inv;
          const perTarget = await Promise.all(
            inv.targets.map(async (target) => {
              const arch = await api
                .appBackup<{ points: AppBackupPoint[]; unreadable: number }>("archives", { target, key: "" })
                .catch(() => ({ points: [] as AppBackupPoint[], unreadable: 0 }));
              return arch.points.map((pt) => ({ ...pt, target }));
            }),
          );
          appPoints = perTarget.flat().sort((a, b) => b.at - a.at);
          appJob = await api.appBackup<AppBackupJob | null>("status").catch(() => null);
        })
        .catch((e) => {
          appInventory = null;
          appPoints = [];
          nextErrors.apps = describe(e);
        }),

      api
        .apps(false)
        .then((overview) => {
          catalogueNames = Object.fromEntries([...overview.catalogue, ...overview.installed].map((a) => [a.id, a.name]));
        })
        .catch(() => {}),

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
          cloudSources = sources;
          cloudSourcesFailed = false;
        })
        .catch(() => {
          cloudSourcesFailed = true;
        }),

      // 4. Replication (includes outgoing jobs[].history[])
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
      if (cloudJob || appBusy) {
        void loadAll();
      }
    }, 3000);
  });

  const modelInput = $derived({
    nowSec,
    days: 10,
    storage,
    datasetSnapshots,
    smartFolders,
    appInventory,
    appPoints,
    appNames,
    cloudStatus,
    cloudSnapshots,
    cloudSources,
    replication,
    peers,
    loadErrors,
  });

  const timeline = $derived(buildTimeline(modelInput));
  const health = $derived(computeHealth(modelInput));

  $effect(() => {
    if (loading || !timeline.length) return;
    const current = untrack(() => selectedDayKey);
    if (!current || !timeline.some((d) => d.key === current)) {
      selectedDayKey = defaultSelectedDayKey(timeline);
    }
  });

  const selectedDay = $derived(timeline.find((d) => d.key === selectedDayKey) ?? timeline[timeline.length - 1]);
  const dayFailures = $derived(selectedDay?.entries.filter((e) => e.status === "failed").length ?? 0);
  const loadErrorList = $derived(Object.entries(loadErrors) as [DestinationKind, string][]);

  // Helper summaries for right-rail cards
  const SNAPSHOT_BADGE = {
    off: ["neutral", "Off"],
    partial: ["warning", "Partial"],
    scheduled: ["neutral", "Scheduled"],
    healthy: ["success", "Healthy"],
    overdue: ["warning", "Overdue"],
  } as const;
  const snapshotBadge = $derived(
    loadErrors.snapshots ? (["warning", "Unavailable"] as const) : SNAPSHOT_BADGE[health.snapshotCoverage.status],
  );
  const snapshotScheduleSummary = $derived.by(() => {
    const base = formatSnapshotScheduleSummary(datasets, Boolean(loadErrors.snapshots));
    if (loadErrors.snapshots) return base;
    const { covered, total, status, lastManual } = health.snapshotCoverage;
    if (status === "off") return lastManual ? `Last taken by hand: ${formatDayLabel(lastManual * 1000, dayKey(nowSec * 1000)).shortLabel}, ${formatShortTime(lastManual)}` : base;
    const summary = covered < total ? `${covered} of ${total} folders scheduled` : base;
    if (status === "overdue") return `${summary} · a scheduled snapshot is missing`;
    return status === "scheduled" ? `No snapshots yet · ${summary}` : summary;
  });
  // Says nothing while a part of the answer is unknown.
  const backupGap = $derived(
    loading || loadErrorList.length || !health.snapshotCoverage.total
      ? null
      : !health.automatic
        ? "automatic"
        : !health.secondCopy
          ? "copy"
          : null,
  );

  const sharedBackups = $derived(sharedAppBackups(appInventory, appPoints));
  // Backups made before the destination changed stay where they are.
  const olderShared = $derived(
    [...new Set(appPoints.flatMap((p) => (p.target && appInventory?.shared?.[p.target] ? [p.target] : [])))]
      .filter((target) => !sharedBackups.some((b) => b.target === target)),
  );
  const scheduledApps = $derived(Object.keys(appInventory?.settings.schedules ?? {}));
  const appVaultBadge = $derived.by(() => {
    if (loadErrors.apps) return ["warning", "Unavailable"] as const;
    if (health.failedAppItems.length) return ["error", "Failed"] as const;
    if (health.overdueAppItems.length) return ["warning", t("backups-overdue")] as const;
    if (health.appsHasRun) return ["success", "Healthy"] as const;
    return ["neutral", scheduledApps.length ? "Scheduled" : "Off"] as const;
  });
  const appVaultSummary = $derived.by(() => {
    if (loadErrors.apps) return "Unavailable";
    const nameList = (items: string[]) => items.map((i) => appDisplayName(i, appNames)).join(", ");
    if (health.failedAppItems.length) return t("backups-apps-failed", { names: nameList(health.failedAppItems) });
    if (health.overdueAppItems.length) return t("backups-apps-overdue", { names: nameList(health.overdueAppItems) });
    if (!scheduledApps.length && !appPoints.length) return "Not scheduled";
    if (health.newAppItems.length) {
      const waiting = health.newAppItems;
      const firstHour = appInventory?.settings.schedules[waiting[0]]?.hour;
      const when = firstHour !== undefined ? `First backup at ${String(firstHour).padStart(2, "0")}:00` : "No backup yet";
      return `${waiting.length === 1 ? appDisplayName(waiting[0], appNames) : `${waiting.length} apps`} · ${when}`;
    }
    const names = scheduledApps.slice(0, 3).map((i) => appDisplayName(i, appNames));
    const suffix = scheduledApps.length > 3 ? ` +${scheduledApps.length - 3}` : "";
    return names.length
      ? names.join(", ") + suffix
      : `No schedule · ${appPoints.length} ${appPoints.length === 1 ? "archive" : "archives"}`;
  });

  const peerName = (id: string) => peers.find((p) => p.id === id)?.name ?? "Linked server";
  const replicationSummary = $derived.by(() => {
    if (loadErrors.replication) return "Unavailable";
    const jobs = replication?.jobs ?? [];
    const targets = replication?.targets ?? [];
    if (!jobs.length && !targets.length) return "No linked replicas";
    const job = jobs[0];
    if (job) {
      const when = job.lastSuccess ? `Synced ${formatShortTime(job.lastSuccess)}` : describeCron(job.cron);
      return `${when} · ${job.pinned} ${job.pinned === 1 ? "point" : "points"}`;
    }
    const t = targets[0];
    return `${t.points.length} verified ${t.points.length === 1 ? "point" : "points"}`;
  });

  const replicationTitle = $derived.by(() => {
    const job = replication?.jobs[0];
    if (job) return `${peerName(job.peer)} (Replica)`;
    const target = replication?.targets[0];
    if (target) return `${peerName(target.peer)} (Incoming)`;
    return "Server replication";
  });

  const destId = (dest: CloudStatus | null | undefined) => dest?.id ?? "default";
  // The server runs one off-site job at a time.
  const cloudJob = $derived(cloudDestinations(cloudStatus).find((d) => d.job && !d.job.done));
  const managedCloud = $derived(cloudDestinations(cloudStatus).find((d) => destId(d) === cloudManaged) ?? cloudStatus);
  const appRunning = $derived(!!appJob && !appJob.done);

  // Actions
  function openRestoreForDay(entry?: DayEntry) {
    if (entry) {
      restoreTarget = {
        kind: entry.kind,
        share: entry.share,
        snapshotName: entry.snapshotName,
        cloudDestination: entry.cloudDestination,
        cloudSnapshotId: entry.cloudSnapshotId,
        appPointId: entry.appPointId,
        appTarget: entry.appTarget,
        replicationTargetId: entry.replicationTargetId,
        replicationPointId: entry.replicationPointId,
        dayLabel: selectedDay?.label,
      };
    } else {
      const firstRestorable = selectedDay?.entries.find((e) => e.restorable);
      restoreTarget = {
        kind: firstRestorable?.kind ?? "snapshots",
        share: firstRestorable?.share,
        snapshotName: firstRestorable?.snapshotName,
        cloudDestination: firstRestorable?.cloudDestination,
        cloudSnapshotId: firstRestorable?.cloudSnapshotId,
        appPointId: firstRestorable?.appPointId,
        appTarget: firstRestorable?.appTarget,
        replicationTargetId: firstRestorable?.replicationTargetId,
        replicationPointId: firstRestorable?.replicationPointId,
        dayLabel: selectedDay?.label,
      };
    }
    restoreOpen = true;
  }

  function openAddCloud(preset: CloudPreset | null) {
    cloudMode = "add";
    cloudPreset = preset;
    manageOpen = "cloud";
  }

  function openManageCloud(dest?: CloudStatus) {
    cloudMode = dest ? "manage" : "add";
    cloudManaged = destId(dest);
    cloudPreset = null;
    manageOpen = "cloud";
  }

  function openFix(dest: string) {
    if (fixDest !== dest) fixAccess = fixSecret = fixError = "";
    fixDest = dest;
    fixExpanded = true;
  }

  async function waitForAppJobDone(id: string) {
    while (true) {
      await new Promise((r) => setTimeout(r, 1500));
      const cur = await api.appBackup<AppBackupJob | null>("status");
      appJob = cur;
      if (!cur || cur.id !== id) return false;
      if (cur.done) return cur.phase === "complete";
    }
  }

  async function runAllNow() {
    if (runningAll || demoData) {
      if (demoData) showToast("info", "Triggered backup check for configured destinations.");
      return;
    }
    runningAll = true;
    const started: string[] = [];
    const failed: string[] = [];
    try {
      const clouds = cloudDestinations(cloudStatus).filter((d) => d.plan?.policy.sources.length);
      if (clouds.length) {
        await api
          .cloudBackup<CloudStatus>("backup-all")
          .then((st) => {
            cloudStatus = st;
            started.push(...clouds.map(cloudTitle));
          })
          .catch(() => failed.push(...clouds.map(cloudTitle)));
      }
      for (const job of replication?.jobs ?? []) {
        if (job.enabled) {
          await api.replication({ action: "run", id: job.id, peer: job.peer }).then(() => started.push(peerName(job.peer))).catch(() => failed.push(peerName(job.peer)));
        }
      }
      const appQueue = scheduledApps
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
        showToast("error", "Could not confirm all backups", failed.join(", "));
      } else if (started.length) {
        showToast("success", `Started: ${started.join(", ")}`);
      } else {
        showToast("info", "No scheduled backup jobs are ready to run.");
      }
      await loadAll();
    } finally {
      runningAll = false;
    }
  }

  async function retryCloudNow(dest: CloudStatus) {
    if (fixBusy || demoData) {
      if (demoData) showToast("info", "Retrying cloud backup…");
      return;
    }
    fixBusy = true;
    fixDest = destId(dest);
    fixError = "";
    try {
      await api.cloudBackup("backup", { destinationId: destId(dest) });
      showToast("success", "Cloud backup retry started.");
      await loadAll();
    } catch (e) {
      fixError = describe(e);
    } finally {
      fixBusy = false;
    }
  }

  async function saveCloudKeyAndRetry(dest: CloudStatus) {
    if (fixBusy) return;
    const destinationId = destId(dest);
    if (demoData) {
      showToast("success", "Credentials verified. Starting cloud backup retry…");
      fixAccess = "";
      fixSecret = "";
      return;
    }
    if (!fixAccess.trim() || !fixSecret.trim()) {
      openFix(destinationId);
      fixError =
        dest.plan?.kind === "sftp"
          ? "Enter both the SSH username and private key."
          : "Enter both the Access key ID and Secret key.";
      return;
    }
    fixBusy = true;
    fixDest = destinationId;
    fixError = "";
    try {
      let st = await api.cloudBackup<CloudStatus>("update-credentials", {
        destinationId,
        access: fixAccess.trim(),
        secret: fixSecret,
      });
      while (st.job && !st.job.done) {
        await new Promise((r) => setTimeout(r, 1000));
        st = await api.cloudBackup<CloudStatus>("status", { destinationId });
      }
      if (st.job?.error) {
        fixError = st.job.error;
        return;
      }
      fixAccess = "";
      fixSecret = "";
      fixExpanded = false;
      await api.cloudBackup("backup", { destinationId });
      showToast("success", "Credentials updated. Retrying cloud backup…");
      await loadAll();
    } catch (e) {
      fixError = describe(e);
    } finally {
      fixBusy = false;
    }
  }

  function layerIcon(kind: DestinationKind): string {
    switch (kind) {
      case "snapshots":
        return "database";
      case "apps":
        return "package";
      case "replication":
        return "server";
      case "cloud":
        return "archive";
    }
  }
</script>

{#snippet failedCloud(cloud: CloudHealth)}
  {@const dest = cloud.dest}
  <div class="dest-card failed-card" role="alert">
    <div class="dest-top">
      <span class="dest-badge-icon failed">
        <Icon name="triangle-alert" size={18} />
      </span>
      <div class="dest-meta">
        <div class="dest-name">{cloudTitle(dest)}</div>
        <div class="dest-sub mono">
          {dest.plan?.endpoint}{dest.last ? ` · Last good backup ${formatShortTime(dest.last)}` : ""}{dest.repositoryBytes != null ? ` · ${bytes(dest.repositoryBytes)}` : ""}
        </div>
      </div>
      <Badge tone="error">Failed</Badge>
    </div>

    <p class="fail-msg">
      {#if cloud.authError}
        Key expired or rejected. Update credentials below to resume encrypted off-site backups.
      {:else}
        {cloud.message}
      {/if}
    </p>

    {#if cloud.authError || (fixExpanded && fixDest === destId(dest))}
      {#if dest.plan?.kind === "sftp"}
        <div class="fix-stack">
          <TextField label="SSH username" bind:value={fixAccess} />
          <label class="textarea-field">
            <span>Dedicated private key</span>
            <textarea rows="3" bind:value={fixSecret} spellcheck="false" autocomplete="off" placeholder="-----BEGIN OPENSSH PRIVATE KEY-----"></textarea>
          </label>
          <div class="fail-actions">
            <Button variant="destructive" disabled={fixBusy || !fixAccess.trim() || !fixSecret.trim()} onclick={() => saveCloudKeyAndRetry(dest)}>
              Save &amp; Retry
            </Button>
          </div>
        </div>
      {:else}
        <div class="fix-stack">
          <TextField label="Access key ID" placeholder="Key ID…" bind:value={fixAccess} />
          <div class="inline-fix">
            <TextField
              label="New secret key"
              type="password"
              autocomplete="off"
              placeholder="Paste new key…"
              bind:value={fixSecret}
            />
            <Button
              variant="destructive"
              disabled={fixBusy || !fixSecret.trim()}
              onclick={() => saveCloudKeyAndRetry(dest)}
            >
              Save &amp; Retry
            </Button>
          </div>
        </div>
      {/if}
    {:else}
      <div class="fail-actions">
        <Button variant="destructive" disabled={fixBusy} onclick={() => retryCloudNow(dest)}>Retry backup</Button>
        <Button onclick={() => openFix(destId(dest))}>Update key</Button>
        <Button variant="ghost" onclick={() => openManageCloud(dest)}>Manage</Button>
      </div>
    {/if}

    {#if fixError && fixDest === destId(dest)}<p class="fix-err">{fixError}</p>{/if}
  </div>
{/snippet}

<div class="backups-page">
  <!-- Header: calm hierarchy, no busy subtext -->
  <header class="page-head">
    <div class="title-group">
      <h1>Backups &amp; Replication</h1>
      {#if !loading && health.total > 0}
        {#if health.issues > 0}
          <Badge tone="warning">
            {health.healthy > 0 ? `${health.healthy} healthy · ` : ""}{health.issues} {health.issues === 1 ? "issue" : "issues"}
          </Badge>
        {:else if backupGap === "copy"}
          <Badge tone="neutral">No second copy</Badge>
        {:else if health.healthy > 0}
          <Badge tone="success">{health.healthy} healthy</Badge>
        {:else if health.scheduled > 0}
          <Badge tone="neutral">{health.scheduled} scheduled</Badge>
        {/if}
      {/if}
    </div>
    <div class="head-actions">
      <Button icon="refresh-cw" disabled={runningAll || loading} onclick={runAllNow}>Run all now</Button>
      <Button variant="primary" icon="plus" onclick={() => openAddCloud(null)}>
        Add destination
      </Button>
    </div>
  </header>

  {#if !loading && loadErrorList.length > 0}
    <div class="warn-bar" role="alert">
      <div class="job-info">
        <Icon name="triangle-alert" size={16} />
        <span>
          Some backup history could not be loaded ({loadErrorList.map(([k]) => k).join(", ")}).
        </span>
      </div>
      <Button onclick={() => { loading = true; void loadAll(); }}>Retry</Button>
    </div>
  {/if}

  {#if backupGap}
    <div class="warn-bar">
      <div class="job-info">
        <Icon name="triangle-alert" size={16} />
        <span>
          {#if backupGap === "copy"}
            <strong>There is no second copy of your files.</strong>
            Snapshots and app archives stay on this server's disks.
          {:else}
            <strong>No automatic backup is set up.</strong>
            {#if health.snapshotCoverage.lastManual}
              Snapshots taken by hand don't repeat and stay on the same disks.
            {/if}
          {/if}
        </span>
      </div>
      {#if backupGap === "automatic" && datasets.length}
        <Button onclick={() => (manageOpen = "snapshots")}>Set a schedule</Button>
      {:else}
        <Button onclick={() => openAddCloud(null)}>Add destination</Button>
      {/if}
    </div>
  {/if}

  {#if appInventory && !appInventory.keySaved && (scheduledApps.length || appPoints.length)}
    <div class="warn-bar">
      <div class="job-info">
        <Icon name="triangle-alert" size={16} />
        <span><strong>{t("app-key-missing")}</strong> {t("app-key-body")}</span>
      </div>
      <Button onclick={() => (manageOpen = "apps")}>{t("app-key-save")}</Button>
    </div>
  {/if}

  {#if sharedBackups.length}
    <div class="warn-bar">
      <div class="job-info">
        <Icon name="triangle-alert" size={16} />
        <span>
          <strong>{t("backups-shared-title", { folder: [...new Set(sharedBackups.map((b) => b.target))].join(", ") })}</strong>
          {t("backups-shared-warning")}
        </span>
      </div>
      <Button onclick={() => { manageApp = sharedBackups[0].item; manageOpen = "apps"; }}>{t("backups-shared-change")}</Button>
    </div>
  {/if}

  {#if olderShared.length}
    <p class="older-note">{t("backups-shared-older", { folder: olderShared.join(", ") })}</p>
  {/if}

  <!-- Concept 4 Recovery Timeline (desktop rail + thumb-friendly mobile strip) -->
  <Timeline days={timeline} bind:selectedKey={selectedDayKey} />

  <!-- Active background job progress -->
  {#if cloudJob?.job}
    <div class="job-bar" role="status">
      <div class="job-info">
        <Icon name="refresh-cw" size={16} />
        <strong>{cloudTitle(cloudJob)}</strong>
        <span>{cloudJob.job.phase || cloudJob.job.action}</span>
        {#if cloudJob.job.bytes}
          <span class="muted">
            {bytes(cloudJob.job.bytes)}{cloudJob.job.total ? ` of ${bytes(cloudJob.job.total)}` : ""}
          </span>
        {/if}
      </div>
      <Button onclick={() => api.cloudBackup("cancel").then(loadAll)}>Cancel</Button>
    </div>
  {:else if appRunning && appJob}
    <div class="job-bar" role="status">
      <div class="job-info">
        <Icon name="refresh-cw" size={16} />
        <strong>{appDisplayName(appJob.item, appNames)}</strong>
        <span>{appJob.phase} · {bytes(appJob.bytes)}</span>
      </div>
      <Button onclick={() => api.appBackup("cancel", { id: appJob?.id }).then(loadAll)}>Cancel</Button>
    </div>
  {/if}

  <!-- Two-column workspace: Selected-day summary (left) + Destinations & failure fixes (right) -->
  <div class="workspace-grid">
    <!-- LEFT: Selected-day compact recovery summary -->
    <section class="summary-card" aria-label="Selected day summary">
      <div class="summary-head">
        <div>
          <div class="summary-kicker">
            {#if selectedDay}
              {selectedDay.isToday ? "Today" : selectedDay.label}
            {:else}
              Selected day
            {/if}
          </div>
          <div class="summary-meta">
            {#if selectedDay && selectedDay.entries.length}
              {selectedDay.totalPoints} recovery {selectedDay.totalPoints === 1 ? "point" : "points"} saved{dayFailures
                ? ` · ${t("backups-day-failed", { count: dayFailures })}`
                : ""}
            {:else}
              {t("backups-no-recovery-points")}
            {/if}
          </div>
        </div>
        <Button
          variant="primary"
          icon="rotate-ccw"
          disabled={loading}
          onclick={() => openRestoreForDay()}
        >
          Restore…
        </Button>
      </div>

      {#if loading}
        <p class="empty-state">Loading backup history…</p>
      {:else if !selectedDay || selectedDay.entries.length === 0}
        <div class="empty-state">
          <p>{t("backups-no-day-records")}</p>
          {#if timeline.some((d) => d.totalPoints > 0)}
            <Button
              onclick={() => {
                const latest = [...timeline].reverse().find((d) => d.totalPoints > 0);
                if (latest) selectedDayKey = latest.key;
              }}
            >
              Jump to latest backup
            </Button>
          {/if}
        </div>
      {:else}
        <div class="day-list">
          {#each selectedDay.entries as entry (entry.id)}
            <div class="day-row" class:failed-row={entry.status === "failed"}>
              <span class="layer-icon {entry.kind}" class:failed={entry.status === "failed"}>
                <Icon name={entry.status === "failed" ? "triangle-alert" : layerIcon(entry.kind)} size={16} />
              </span>
              <div class="row-body">
                <div class="row-top">
                  <span class="row-title">{entry.missed ? t("backups-incomplete") : entry.title}</span>
                  <span class="dest-tag {entry.kind}" class:failed={entry.status === "failed"}>
                    {entry.destinationLabel}
                  </span>
                </div>
                <div class="row-detail">{#if entry.missed}{t("backups-missed", { names: entry.missed.join(", ") })} · {/if}{entry.detail}</div>
              </div>
              <div class="row-trailing">
                {#if entry.status === "failed" && entry.kind === "cloud" && !entry.restorable}
                  <Button variant="destructive" onclick={() => openFix(entry.cloudDestination ?? destId(cloudStatus))}>Fix</Button>
                {:else if entry.restorable}
                  <Button onclick={() => openRestoreForDay(entry)}>Restore</Button>
                {:else}
                  <span class="time-stamp">{formatShortTime(entry.at)}</span>
                {/if}
              </div>
            </div>
          {/each}
        </div>
      {/if}
    </section>

    <!-- RIGHT: Destinations & prominent inline failure fixes -->
    <aside class="destinations-rail" aria-label="Backup destinations">
      <!-- Off-site destinations -->
      {#each loadErrors.cloud ? [] : health.clouds as cloud (destId(cloud.dest))}
        {#if cloud.failed}
          {@render failedCloud(cloud)}
        {:else}
          {@const dest = cloud.dest}
          <button type="button" class="dest-card clickable" onclick={() => openManageCloud(dest)}>
            <div class="dest-top">
              <span class="dest-badge-icon cloud"><Icon name="archive" size={18} /></span>
              <div class="dest-meta">
                <div class="dest-name">{cloudTitle(dest)}</div>
                <div class="dest-sub">
                  {#if cloud.missed.length}
                    {t("backups-missed", { names: cloud.missed.join(", ") })}
                  {:else}
                    {dest.last ? `Last backup ${formatShortTime(dest.last)}` : "Connected · ready"}
                    {dest.repositoryBytes != null ? ` · ${bytes(dest.repositoryBytes)}` : ""}
                  {/if}
                </div>
              </div>
              <Badge tone={cloud.missed.length ? "warning" : cloud.hasRun && cloud.automatic ? "success" : "neutral"}>
                {cloud.missed.length ? t("backups-incomplete-badge") : !cloud.automatic ? "By hand" : cloud.hasRun ? "Healthy" : "Scheduled"}
              </Badge>
            </div>
          </button>
        {/if}
      {:else}
        <button type="button" class="dest-card clickable" onclick={() => openManageCloud()}>
          <div class="dest-top">
            <span class="dest-badge-icon cloud"><Icon name="archive" size={18} /></span>
            <div class="dest-meta">
              <div class="dest-name">Off-site backup</div>
              <div class="dest-sub">{loadErrors.cloud ? "Unavailable" : "USB disk, pool, S3 or SFTP"}</div>
            </div>
            <Badge tone={loadErrors.cloud ? "warning" : "neutral"}>{loadErrors.cloud ? "Unavailable" : "Set up"}</Badge>
          </div>
        </button>
      {/each}

      <!-- Replication card -->
      <button
        type="button"
        class="dest-card clickable"
        class:failed-card={health.failedReplicationJobs.length > 0}
        onclick={() => (manageOpen = "replication")}
      >
        <div class="dest-top">
          <span class="dest-badge-icon replication" class:failed={health.failedReplicationJobs.length > 0}>
            <Icon name="server" size={18} />
          </span>
          <div class="dest-meta">
            <div class="dest-name">{replicationTitle}</div>
            <div class="dest-sub">{replicationSummary}</div>
          </div>
          <Badge
            tone={loadErrors.replication
              ? "warning"
              : health.failedReplicationJobs.length > 0
                ? "error"
                : health.replicationHasRun
                  ? "success"
                  : "neutral"}
          >
            {loadErrors.replication
              ? "Unavailable"
              : health.failedReplicationJobs.length > 0
                ? "Failed"
                : health.replicationHasRun
                  ? "Healthy"
                  : (replication?.jobs.length || replication?.targets.length)
                    ? "Scheduled"
                    : "Off"}
          </Badge>
        </div>
      </button>

      <!-- App Vault card -->
      <button
        type="button"
        class="dest-card clickable"
        class:failed-card={health.failedAppItems.length > 0}
        onclick={() => (manageOpen = "apps")}
      >
        <div class="dest-top">
          <span class="dest-badge-icon apps" class:failed={health.failedAppItems.length > 0}>
            <Icon name="package" size={18} />
          </span>
          <div class="dest-meta">
            <div class="dest-name">
              App Vault{scheduledApps.length ? ` (${scheduledApps.length})` : ""}
            </div>
            <div class="dest-sub">{appVaultSummary}</div>
          </div>
          <Badge tone={appVaultBadge[0]}>{appVaultBadge[1]}</Badge>
        </div>
      </button>

      <!-- Local Snapshots card -->
      <button type="button" class="dest-card clickable" onclick={() => (manageOpen = "snapshots")}>
        <div class="dest-top">
          <span class="dest-badge-icon snapshots"><Icon name="database" size={18} /></span>
          <div class="dest-meta">
            <div class="dest-name">Local snapshots</div>
            <div class="dest-sub">{snapshotScheduleSummary}</div>
            <div class="dest-sub">Kept on the same disks</div>
          </div>
          <Badge tone={snapshotBadge[0]}>
            {snapshotBadge[1]}
          </Badge>
        </div>
      </button>

      <!-- Compact Add Destination strip -->
      <div class="add-strip">
        <div class="add-title">Add destination</div>
        <div class="add-chips">
          <button type="button" class="chip" onclick={() => openAddCloud("local")}>{t("backups-kind-local")}</button>
          <button type="button" class="chip" onclick={() => openAddCloud("r2")}>Cloudflare R2</button>
          <button type="button" class="chip" onclick={() => openAddCloud("s3")}>Amazon S3</button>
          <button type="button" class="chip" onclick={() => openAddCloud("b2")}>Backblaze B2</button>
          <button type="button" class="chip" onclick={() => openAddCloud("sftp")}>SFTP</button>
          <button type="button" class="chip" onclick={() => (manageOpen = "replication")}>Second Server</button>
        </div>
      </div>
    </aside>
  </div>
</div>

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
      {cloudStatus}
      bind:cloudSnapshots
      {cloudSources}
      {replication}
      {peers}
      browseInFiles={browse}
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
      {cloudPreset}
      {cloudMode}
      {storage}
      {datasetSnapshots}
      {smartFolders}
      cloudStatus={cloudMode === "manage" ? managedCloud : cloudStatus}
      {cloudSources}
      {cloudSourcesFailed}
      {appInventory}
      initialApp={manageApp}
      {appNames}
      {peers}
      {onopenservers}
      {onopenvms}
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
  .older-note {
    margin: 0;
    color: var(--enz-text-muted);
    font-size: var(--enz-text-footnote);
  }

  .backups-page {
    display: flex;
    flex-direction: column;
    gap: 18px;
    width: 100%;
    max-width: 1120px;
    min-width: 0;
  }

  .page-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 12px;
    flex-wrap: wrap;
  }

  .title-group {
    display: flex;
    align-items: center;
    gap: 12px;
    flex-wrap: wrap;
  }

  .title-group h1 {
    margin: 0;
    font-size: var(--enz-text-title1);
    font-weight: var(--enz-weight-extrabold);
    letter-spacing: -0.02em;
  }

  .head-actions {
    display: flex;
    align-items: center;
    gap: 8px;
    flex-wrap: wrap;
  }

  .job-bar,
  .warn-bar {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 12px;
    padding: 10px 14px;
    border-radius: var(--enz-shape-card);
    font-size: var(--enz-text-footnote);
  }

  .job-bar {
    background: var(--enz-accent-soft);
    border: 1px solid color-mix(in srgb, var(--enz-accent) 28%, transparent);
  }

  .warn-bar {
    background: var(--enz-warning-soft);
    border: 1px solid color-mix(in srgb, var(--enz-warning) 35%, transparent);
    color: var(--enz-tone-warning-fg);
  }

  .job-info {
    display: flex;
    align-items: center;
    gap: 8px;
    flex-wrap: wrap;
    color: inherit;
  }

  .warn-bar .job-info {
    flex-wrap: nowrap;
  }

  .job-info .muted {
    color: var(--enz-text-muted);
  }

  /* Two-column main workspace */
  .workspace-grid {
    display: grid;
    grid-template-columns: minmax(0, 1.35fr) minmax(300px, 0.95fr);
    gap: 18px;
    align-items: start;
    min-width: 0;
  }

  .workspace-grid > * {
    min-width: 0;
  }

  /* Left card: Selected-day recovery summary */
  .summary-card {
    background: var(--enz-surface);
    border: 1px solid var(--enz-border);
    border-radius: var(--enz-shape-card);
    overflow: hidden;
    min-width: 0;
  }

  .summary-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 12px;
    padding: 14px 18px;
    border-bottom: 1px solid var(--enz-border);
  }

  .summary-kicker {
    font-size: var(--enz-text-title3);
    font-weight: var(--enz-weight-bold);
    color: var(--enz-text);
  }

  .summary-meta {
    font-size: var(--enz-text-footnote);
    color: var(--enz-text-muted);
    margin-top: 2px;
  }

  .day-list {
    display: flex;
    flex-direction: column;
  }

  .day-row {
    display: flex;
    align-items: center;
    gap: 12px;
    padding: 12px 18px;
    min-height: 58px;
    border-bottom: 1px solid var(--enz-border);
  }

  .day-row:last-child {
    border-bottom: 0;
  }

  .day-row.failed-row {
    background: color-mix(in srgb, var(--enz-danger-soft) 55%, var(--enz-surface));
  }

  .layer-icon {
    width: 34px;
    height: 34px;
    border-radius: var(--enz-radius-md);
    display: grid;
    place-items: center;
    flex: none;
  }
  .layer-icon.snapshots {
    background: var(--enz-accent-soft);
    color: var(--enz-accent-ink-on-soft);
  }
  .layer-icon.apps {
    background: color-mix(in srgb, #7c3aed 14%, transparent);
    color: #7c3aed;
  }
  .layer-icon.replication {
    background: color-mix(in srgb, #0f766e 14%, transparent);
    color: #0f766e;
  }
  .layer-icon.cloud {
    background: var(--enz-success-soft);
    color: var(--enz-tone-success-fg);
  }
  .layer-icon.failed {
    background: var(--enz-danger-soft);
    color: var(--enz-tone-error-fg);
  }

  .row-body {
    flex: 1;
    min-width: 0;
  }

  .row-top {
    display: flex;
    align-items: center;
    gap: 8px;
    flex-wrap: wrap;
  }

  .row-title {
    font-weight: var(--enz-weight-semibold);
    color: var(--enz-text);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .dest-tag {
    font-size: var(--enz-text-label);
    font-weight: var(--enz-weight-semibold);
    padding: 1px 7px;
    border-radius: 9999px;
    white-space: nowrap;
  }
  .dest-tag.snapshots { background: var(--enz-accent-soft); color: var(--enz-accent-ink-on-soft); }
  .dest-tag.apps { background: color-mix(in srgb, #7c3aed 14%, transparent); color: #7c3aed; }
  .dest-tag.replication { background: color-mix(in srgb, #0f766e 14%, transparent); color: #0f766e; }
  .dest-tag.cloud { background: var(--enz-success-soft); color: var(--enz-tone-success-fg); }
  .dest-tag.failed { background: var(--enz-danger-soft); color: var(--enz-tone-error-fg); }

  .row-detail {
    font-size: var(--enz-text-footnote);
    color: var(--enz-text-muted);
    margin-top: 2px;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .row-trailing {
    flex: none;
  }

  .time-stamp {
    font-size: var(--enz-text-footnote);
    color: var(--enz-text-muted);
    font-variant-numeric: tabular-nums;
  }

  .empty-state {
    padding: 32px 18px;
    text-align: center;
    color: var(--enz-text-muted);
    font-size: var(--enz-text-body);
    display: flex;
    flex-direction: column;
    align-items: center;
    gap: 12px;
  }

  .empty-state p {
    margin: 0;
  }

  /* Right rail: Destinations */
  .destinations-rail {
    display: flex;
    flex-direction: column;
    gap: 10px;
  }

  .dest-card {
    background: var(--enz-surface);
    border: 1px solid var(--enz-border);
    border-radius: var(--enz-shape-card);
    padding: 13px 15px;
    text-align: left;
    font: inherit;
    color: inherit;
    width: 100%;
    display: flex;
    flex-direction: column;
    gap: 10px;
  }

  .dest-card.clickable {
    cursor: pointer;
    transition: background var(--enz-motion-fast) ease, border-color var(--enz-motion-fast) ease;
  }

  .dest-card.clickable:hover {
    background: var(--enz-surface-elevated);
    border-color: var(--enz-border-strong);
  }

  .dest-card.clickable:focus-visible {
    outline: var(--enz-stroke-focus-ring) solid var(--enz-focus-ring);
    outline-offset: 1px;
  }

  .dest-card.failed-card {
    border-color: color-mix(in srgb, var(--enz-danger) 55%, var(--enz-border));
    background: color-mix(in srgb, var(--enz-danger-soft) 28%, var(--enz-surface));
  }

  .dest-top {
    display: flex;
    align-items: center;
    gap: 12px;
    min-width: 0;
  }

  .dest-badge-icon {
    width: 36px;
    height: 36px;
    border-radius: var(--enz-radius-md);
    display: grid;
    place-items: center;
    flex: none;
  }
  .dest-badge-icon.snapshots { background: var(--enz-accent); color: #ffffff; }
  .dest-badge-icon.apps { background: #7c3aed; color: #ffffff; }
  .dest-badge-icon.replication { background: #0f766e; color: #ffffff; }
  .dest-badge-icon.cloud { background: var(--enz-success); color: #ffffff; }
  .dest-badge-icon.failed { background: var(--enz-danger); color: #ffffff; }

  .dest-meta {
    flex: 1;
    min-width: 0;
  }

  .dest-name {
    font-weight: var(--enz-weight-semibold);
    color: var(--enz-text);
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }

  .dest-sub {
    font-size: var(--enz-text-footnote);
    color: var(--enz-text-muted);
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
    margin-top: 1px;
  }

  .dest-sub.mono {
    font-family: var(--enz-font-mono);
    font-size: var(--enz-text-label);
  }

  .fail-msg {
    margin: 0;
    font-size: var(--enz-text-footnote);
    color: var(--enz-text);
    line-height: 1.45;
  }

  .fix-stack {
    display: flex;
    flex-direction: column;
    gap: 8px;
    min-width: 0;
  }

  .inline-fix {
    display: flex;
    align-items: flex-end;
    gap: 8px;
    min-width: 0;
  }

  .inline-fix > :global(:first-child) {
    flex: 1;
    min-width: 0;
  }

  .textarea-field {
    display: flex;
    flex-direction: column;
    gap: 4px;
    font-size: var(--enz-text-footnote);
    font-weight: var(--enz-weight-medium);
    color: var(--enz-text-muted);
  }

  .textarea-field textarea {
    width: 100%;
    padding: 8px 10px;
    border: 1px solid var(--enz-field-border);
    border-radius: var(--enz-shape-field);
    background: var(--enz-field);
    color: var(--enz-text);
    font-family: var(--enz-font-mono);
    font-size: var(--enz-text-footnote);
    resize: vertical;
  }

  .fail-actions {
    display: flex;
    gap: 8px;
    flex-wrap: wrap;
  }

  .fix-err {
    margin: 0;
    font-size: var(--enz-text-footnote);
    color: var(--enz-tone-error-fg);
  }

  .add-strip {
    border: 1px dashed var(--enz-border-strong);
    border-radius: var(--enz-shape-card);
    padding: 12px 14px;
    display: flex;
    flex-direction: column;
    gap: 8px;
  }

  .add-title {
    font-size: var(--enz-text-footnote);
    font-weight: var(--enz-weight-semibold);
    color: var(--enz-text-muted);
  }

  .add-chips {
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
  }

  .chip {
    appearance: none;
    border: 1px solid var(--enz-border);
    background: var(--enz-surface);
    color: var(--enz-text);
    border-radius: var(--enz-shape-button);
    padding: 5px 11px;
    font: inherit;
    font-size: var(--enz-text-footnote);
    font-weight: var(--enz-weight-medium);
    cursor: pointer;
    transition: background var(--enz-motion-fast) ease, border-color var(--enz-motion-fast) ease;
  }

  .chip:hover {
    background: var(--enz-button-hover-bg);
    border-color: var(--enz-border-strong);
  }

  @media (max-width: 960px) {
    .workspace-grid {
      grid-template-columns: minmax(0, 1fr);
    }
  }

  @media (max-width: 720px) {
    .page-head {
      align-items: flex-start;
    }

    .summary-head {
      padding: 12px 14px;
    }

    .day-row {
      padding: 10px 14px;
      gap: 10px;
    }

    .row-detail {
      white-space: normal;
      overflow-wrap: anywhere;
    }

    .inline-fix {
      flex-direction: column;
      align-items: stretch;
    }
  }
</style>
