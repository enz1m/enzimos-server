<script lang="ts">
  import { untrack } from "svelte";
  import { api, type SnapshotWithSize } from "../api/client";
  import type { Peer } from "../api/generated/Peer";
  import type { StorageOverview } from "../api/generated/StorageOverview";
  import { describe } from "../errors";
  import { t } from "../i18n";
  import { bytes } from "../format";
  import type { Source } from "../settings/cloudRestore";
  import ChangeDialog from "../storage/ChangeDialog.svelte";
  import DatasetActions from "../storage/DatasetActions.svelte";
  import AppKey from "./AppKey.svelte";
  import SourceList from "./SourceList.svelte";
  import { targetOptions } from "./targets";
  import Replication from "../../pages/Replication.svelte";
  import { Button, Dialog, SelectField, TextField, showToast } from "../ui";
  import {
    appDisplayName,
    smartHistory,
    hasSchedule,
    snapshotFolders,
    snapshotKeep,
    cloudTitle,
    pickedSources,
    withPicked,
    type AppBackupInventory,
    type CloudPolicy,
    type CloudStatus,
    type SmartFolderSnapshots,
    unsharedFolders,
  } from "./model";

  export type ManageKind = null | "cloud" | "snapshots" | "apps" | "replication";

  let {
    active = $bindable<ManageKind>(null),
    storage,
    datasetSnapshots = {},
    smartFolders,
    cloudStatus,
    cloudSources,
    cloudSourcesFailed = false,
    appInventory,
    initialApp = "",
    appNames,
    peers,
    onchanged,
    onopenservers,
    onopenvms,
    onbrowse,
  }: {
    active: ManageKind;
    storage: StorageOverview | null;
    datasetSnapshots?: Record<string, SnapshotWithSize[]>;
    smartFolders: SmartFolderSnapshots[];
    cloudStatus: CloudStatus | null;
    cloudSources: Source[];
    cloudSourcesFailed?: boolean;
    appInventory: AppBackupInventory | null;
    initialApp?: string;
    appNames: Record<string, string>;
    peers: Peer[];
    onchanged: () => void;
    onbrowse: (share: string, snapshot: string) => void;
    onopenservers?: () => void;
    onopenvms?: () => void;
  } = $props();

  let busy = $state(false);
  let error = $state("");
  let notice = $state("");

  // --- Cloud Backup state ---
  let cCurrentPassword = $state("");
  // Until someone changes the ticks, they follow the plan and what there is.
  let cPicked = $state<string[] | null>(null);
  const cSelected = $derived(cPicked ?? (cloudStatus?.plan ? pickedSources(cloudStatus.plan.policy, cloudSources) : []));
  let cKeep = $state("14");
  let cLimit = $state("0");
  let cHour = $state("3");
  let cDisconnecting = $state(false);

  const cloudHours = [
    { value: "off", label: "Manual only" },
    ...Array.from({ length: 24 }, (_, h) => ({ value: String(h), label: `${String(h).padStart(2, "0")}:00` })),
  ];

  const cKeepNum = $derived(Number(String(cKeep).trim()));
  const cKeepValid = $derived(
    String(cKeep).trim() !== "" && Number.isInteger(cKeepNum) && cKeepNum >= 1 && cKeepNum <= 3650,
  );
  const cKeepError = $derived(cKeepValid ? "" : t("backups-keep-invalid"));

  const cLimitNum = $derived(Number(String(cLimit).trim()));
  const cLimitValid = $derived(
    String(cLimit).trim() !== "" && Number.isInteger(cLimitNum) && cLimitNum >= 0 && cLimitNum <= 1_000_000,
  );
  const cLimitError = $derived(cLimitValid ? "" : t("backups-limit-invalid"));

  function buildCloudPolicy(): CloudPolicy {
    const plan = cloudStatus!.plan!.policy;
    const changed = withPicked(plan, cSelected, cloudSources);
    return { ...changed, keep: cKeepValid ? cKeepNum : plan.keep, limit: cLimitValid ? cLimitNum : 0, hour: cHour === "off" ? null : Number(cHour) };
  }

  async function cloudSend(action: string, args: object = {}) {
    const params = { destinationId: cloudStatus?.id, ...args };
    if (busy) return;
    busy = true;
    error = "";
    notice = "";
    try {
      await api.cloudBackup<CloudStatus>(action, params);
      if (action === "policy") notice = "Backup plan saved.";
      else if (action === "backup") notice = "Cloud backup started.";
      else if (action === "check") notice = "Verification started.";
      else if (action === "disconnect") {
        cDisconnecting = false;
        notice = "Repository disconnected.";
      }
      if (notice) showToast("success", notice);
      onchanged();
      if (["disconnect", "policy"].includes(action)) {
        cCurrentPassword = "";
        active = null;
      }
    } catch (e) {
      error = describe(e);
    } finally {
      busy = false;
    }
  }

  // --- Local Snapshots state ---
  const KINDS = ["hourly", "daily", "weekly", "monthly"] as const;
  const datasets = $derived(snapshotFolders(storage));
  let snapDataset = $state("");
  let keep = $state<Record<string, string>>(snapshotKeep());
  let policyReviewOpen = $state(false);
  let policyAllOpen = $state(false);
  let takeSnapName = $state("");
  let takeReviewOpen = $state(false);
  let smartSnapTarget = $state<SmartFolderSnapshots | null>(null);
  let smartSnapConfirm = $state("");
  let smartReviewOpen = $state(false);
  let smartClearOpen = $state(false);
  let smartClearTarget = $state<SmartFolderSnapshots | null>(null);

  const snapCounts = $derived(Object.fromEntries(KINDS.map((k) => [k, Number(keep[k])])));
  const snapSmart = $derived(smartFolders.find((sf) => sf.folder.id === snapDataset));
  const snapPolicy = $derived(snapSmart?.folder.snapshotPolicy ?? datasets.find((d) => d.name === snapDataset)?.snapshotPolicy);
  const snapTotalOk = $derived(!snapSmart || KINDS.reduce((sum, k) => sum + snapCounts[k], 0) <= 200);
  const snapCountsOk = $derived(snapTotalOk && KINDS.every((k) => Number.isInteger(snapCounts[k]) && snapCounts[k] >= 0 && snapCounts[k] <= 1000));
  const SNAP_NAME = /^[a-z][a-z0-9_-]{0,31}$/;

  const automaticCount = (sf: SmartFolderSnapshots) => sf.folder.history?.filter((s) => s.automatic?.length).length ?? 0;

  function syncDatasetPolicy() {
    keep = snapshotKeep(snapPolicy);
  }

  // --- App Vault state ---
  let appItem = $state("");
  let appTarget = $state("");
  let appHour = $state("3");
  let appDaily = $state("7");
  let appWeekly = $state("4");
  const appHours = Array.from({ length: 24 }, (_, h) => ({
    value: String(h),
    label: `${String(h).padStart(2, "0")}:00`,
  }));
  const allAppItems = $derived([
    ...new Set([...(appInventory?.items ?? []), ...Object.keys(appInventory?.settings.schedules ?? {})]),
  ]);

  const snapshotFacts = $derived.by(() => {
    const smart = smartFolders.find((sf) => sf.folder.id === snapDataset);
    return [
      { label: t("snapshots-dataset"), value: smart?.label ?? (snapDataset || "–") },
      { label: t("snapshots-title"), value: String(smart?.folder.snapshots ?? (datasetSnapshots[snapDataset] ?? []).length) },
    ];
  });
  // What is saved now, beside the fields that change it.
  const appFacts = $derived.by(() => {
    const saved = appInventory?.settings.schedules[appItem];
    return [
      { label: t("ui-cloud-app-prefix"), value: appItem ? appDisplayName(appItem, appNames) : "–" },
      { label: t("app-backup-schedule"), value: saved ? (appHours[saved.hour]?.label ?? "–") : t("app-backup-off") },
    ];
  });

  function syncAppSchedule(item: string) {
    const sc = appInventory?.settings.schedules[item];
    appTarget = sc?.target ?? appInventory?.targets[0] ?? "";
    appHour = String(sc?.hour ?? 3);
    appDaily = String(sc?.daily ?? 7);
    appWeekly = String(sc?.weekly ?? 4);
  }

  async function saveAppSchedule(enable: boolean) {
    if (busy || !appItem) return;
    busy = true;
    error = "";
    try {
      await api.appBackup("schedule", {
        item: appItem,
        schedule: enable ? { target: appTarget, daily: Number(appDaily), weekly: Number(appWeekly), hour: Number(appHour) } : null,
      });
      showToast("success", enable ? "App backup schedule saved." : "App backup schedule disabled.");
      onchanged();
    } catch (e) {
      error = describe(e);
    } finally {
      busy = false;
    }
  }

  async function runAppBackupNow() {
    if (busy || !appItem || !appTarget) return;
    busy = true;
    error = "";
    try {
      await api.appBackup("backup", { item: appItem, target: appTarget });
      showToast("success", `Started backup for ${appDisplayName(appItem, appNames)}.`);
      onchanged();
    } catch (e) {
      error = describe(e);
    } finally {
      busy = false;
    }
  }

  // Initialize dialog fields when opened
  $effect(() => {
    const kind = active;
    if (!kind) return;
    untrack(() => {
      error = "";
      notice = "";
      cDisconnecting = false;
      if (kind === "cloud") {
        cPicked = null;
        cCurrentPassword = "";
        cKeep = String(cloudStatus?.plan?.policy.keep ?? 14);
        cLimit = String(cloudStatus?.plan?.policy.limit ?? 0);
        cHour = String(cloudStatus?.plan?.policy.hour ?? "off");
      } else if (kind === "snapshots") {
        snapDataset =
          (datasets.find((d) => !hasSchedule(d.snapshotPolicy)) ?? datasets[0])?.name ??
          (smartFolders.find((sf) => !hasSchedule(sf.folder.snapshotPolicy)) ?? smartFolders[0])?.folder.id ??
          "";
        if (snapDataset) syncDatasetPolicy();
        takeSnapName = "";
      } else if (kind === "apps") {
        appItem = initialApp || (allAppItems[0] ?? "");
        if (appItem) syncAppSchedule(appItem);
      }
    });
  });

  let cloudOpen = $state(false);
  let snapshotsOpen = $state(false);
  let appsOpen = $state(false);
  let replOpen = $state(false);

  $effect(() => {
    cloudOpen = active === "cloud";
    snapshotsOpen = active === "snapshots";
    appsOpen = active === "apps";
    replOpen = active === "replication";
  });

  $effect(() => {
    if (active === "cloud" && !cloudOpen) active = null;
  });
  $effect(() => {
    if (active === "snapshots" && !snapshotsOpen) active = null;
  });
  $effect(() => {
    if (active === "apps" && !appsOpen) active = null;
  });
  $effect(() => {
    if (active === "replication" && !replOpen) active = null;
  });
  $effect(() => {
    if (active === "snapshots" && snapDataset) {
      syncDatasetPolicy();
    }
  });
  $effect(() => {
    if (active === "apps" && appItem) {
      syncAppSchedule(appItem);
    }
  });

  const cloudDialogTitle = $derived(cloudStatus?.plan ? `Manage ${cloudTitle(cloudStatus)}` : "");
</script>

<!-- 1. CLOUD BACKUP DIALOG -->
<Dialog
  bind:open={cloudOpen}
  title={cloudDialogTitle}
  wide
>
  <div class="dlg-body">
    {#if error}<p class="alert" role="alert">{error}</p>{/if}

    {#if cloudStatus?.plan}
      <div class="endpoint-pill">{cloudStatus.plan.endpoint}</div>
      <SourceList bind:selected={() => cSelected, (ids) => (cPicked = ids)} sources={cloudSources} unshared={unsharedFolders(smartFolders.map((sf) => sf.folder))} failed={cloudSourcesFailed} />

      <div class="grid three">
        <SelectField label="Daily schedule" bind:value={cHour} options={cloudHours} />
        {#if !cloudStatus.plan.policy.all}<TextField label="Keep snapshots" inputmode="numeric" error={cKeepError} bind:value={cKeep} />{/if}
        <TextField label="Bandwidth cap (KiB/s, 0 = none)" inputmode="numeric" error={cLimitError} bind:value={cLimit} />
      </div>
      {#if cloudStatus.plan.policy.all}<p class="muted">{t("backup-setup-kept")}</p>{/if}

      <div class="row-actions">
        <Button disabled={busy || !cSelected.length} onclick={() => cloudSend("backup")}>{t("ui-cloud-backup-now")}</Button>
        <Button disabled={busy} onclick={() => cloudSend("check")}>Verify repository</Button>
        <Button variant="ghost" disabled={busy} onclick={() => { cDisconnecting = !cDisconnecting; cCurrentPassword = ""; }}>
          {cDisconnecting ? "Cancel disconnect" : "Disconnect…"}
        </Button>
      </div>

      {#if cDisconnecting}
        <div class="danger-box">
          <TextField
            label="Dashboard password to disconnect"
            type="password"
            autocomplete="current-password"
            bind:value={cCurrentPassword}
            hint="Removes local credentials only. Remote snapshots remain intact."
          />
          <div>
            <Button variant="destructive" disabled={busy || !cCurrentPassword} onclick={() => cloudSend("disconnect", { currentPassword: cCurrentPassword })}>
              Disconnect repository
            </Button>
          </div>
        </div>
      {/if}
    {/if}
  </div>

  {#snippet actions()}
    <Button onclick={() => (active = null)}>Close</Button>
      <Button variant="primary" disabled={busy || !cSelected.length || !cKeepValid || !cLimitValid} onclick={() => cloudSend("policy", { policy: buildCloudPolicy() })}>
        Save plan
      </Button>
  {/snippet}
</Dialog>

<!-- 2. LOCAL SNAPSHOTS DIALOG -->
<Dialog bind:open={snapshotsOpen} title="Local snapshots & schedules" icon="camera" facts={datasets.length ? snapshotFacts : []}>
  <div class="dlg-body">
    {#if datasets.length || smartFolders.length}
      <SelectField
        label={t("snapshots-dataset")}
        bind:value={snapDataset}
        options={[
          ...datasets.map((d) => ({ value: d.name, label: d.name })),
          ...smartFolders.map((sf) => ({ value: sf.folder.id, label: sf.label })),
        ]}
      />
      <div class="grid">
        {#each KINDS as kind (kind)}
          <TextField
            type="number"
            label={`Keep ${kind}`}
            bind:value={keep[kind]}
          />
        {/each}
      </div>
      {#if !hasSchedule(snapPolicy)}<p class="muted">{t("snapshots-suggested")}</p>{/if}
      {#if !snapTotalOk}<p class="muted">{t("snapshots-smart-most")}</p>{/if}
      <div class="row-actions">
        <Button variant="primary" disabled={!snapCountsOk} onclick={() => (policyReviewOpen = true)}>
          Save schedule
        </Button>
        {#if datasets.length > 1 && !snapSmart}
          <Button disabled={!snapCountsOk || KINDS.every((k) => !snapCounts[k])} onclick={() => (policyAllOpen = true)}>
            Use for all folders…
          </Button>
        {/if}
      </div>

      {#if !snapSmart}
        <div class="divider"></div>
        <div class="section-label">Take manual snapshot</div>
        <div class="inline-field">
          <TextField label="Snapshot name" placeholder="before-upgrade" bind:value={takeSnapName} />
          <Button
            disabled={!SNAP_NAME.test(takeSnapName) || takeSnapName.startsWith("auto-")}
            onclick={() => (takeReviewOpen = true)}
          >
            Take snapshot
          </Button>
        </div>
      {/if}

      {#if (datasetSnapshots[snapDataset] ?? []).length}
        <div class="divider"></div>
        <div class="section-label">Snapshots ({(datasetSnapshots[snapDataset] ?? []).length})</div>
        <div class="snap-list">
          {#each (datasetSnapshots[snapDataset] ?? []).slice(0, 30) as snap (snap.name)}
            <div class="snap-row">
              <div class="snap-info">
                <span class="snap-name">{snap.name}</span>
                <span class="snap-sub">
                  {new Date(snap.createdAt * 1000).toLocaleString(undefined, { dateStyle: "medium", timeStyle: "short" })}
                  {#if snap.referencedBytes !== null && snap.referencedBytes !== undefined}
                    · {bytes(snap.referencedBytes)}
                  {/if}
                </span>
              </div>
              <DatasetActions dataset={snapDataset} snapshot={snap.name} zfs={false} {onchanged} />
            </div>
          {/each}
        </div>
      {/if}
    {/if}

    {#if smartFolders.length}
      <div class="divider"></div>
      <div class="section-label">Smart pool folders</div>
      {#each smartFolders as sf (sf.folder.id)}
        <div class="smart-row">
          <span>{sf.label} ({sf.folder.snapshots} snapshots)</span>
          <Button
            disabled={sf.folder.snapshots >= 256}
            onclick={() => {
              smartSnapTarget = sf;
              smartSnapConfirm = "";
              smartReviewOpen = true;
            }}
          >
            Take snapshot
          </Button>
        </div>
        {#if sf.folder.snapshotWaiting}<p class="muted">{t(`snapshots-waiting-${sf.folder.snapshotWaiting}`)}</p>{/if}
        {#if sf.folder.snapshotsTrimmedAt}
          <p class="muted">{t("snapshots-trimmed", { date: new Date(sf.folder.snapshotsTrimmedAt * 1000).toLocaleDateString(undefined, { dateStyle: "medium" }) })}</p>
        {/if}
        {#if sf.folder.snapshotsClearing}
          <p class="muted">{t("snapshots-clearing")}</p>
        {:else if !hasSchedule(sf.folder.snapshotPolicy) && automaticCount(sf)}
          <div class="smart-row">
            <p class="muted">{t("snapshots-left", { count: automaticCount(sf) })}</p>
            <Button
              onclick={() => {
                smartClearTarget = sf;
                smartClearOpen = true;
              }}
            >
              {t("snapshots-clear")}
            </Button>
          </div>
        {/if}
        {#if sf.folder.history?.length}
          {#if !sf.accessible}<p class="muted">{t("smart-history-private")}</p>{/if}
          <div class="snap-list">
            {#each smartHistory(sf) as snap (snap.name)}
              <div class="snap-row">
                <div class="snap-info">
                  <span class="snap-name">{t(snap.automatic?.length ? "snapshot-automatic" : "snapshot-by-hand")}</span>
                  <span class="snap-sub">{new Date(snap.createdAt * 1000).toLocaleString(undefined, { dateStyle: "medium", timeStyle: "short" })}</span>
                </div>
                {#if sf.accessible}
                  <Button onclick={() => onbrowse(sf.share, snap.name)}>{t("smart-history-open")}</Button>
                {/if}
              </div>
            {/each}
          </div>
        {/if}
      {/each}
    {/if}

    {#if !datasets.length && !smartFolders.length}
      <p class="muted">{t("snapshots-no-datasets")}</p>
    {/if}
  </div>
  {#snippet actions()}
    <Button onclick={() => (active = null)}>Close</Button>
  {/snippet}
</Dialog>

<ChangeDialog
  bind:open={policyReviewOpen}
  title={`Update snapshot schedule for ${snapSmart?.folder.name ?? snapDataset}`}
  confirm="Save schedule"
  icon="calendar-clock"
  done="Snapshot schedule saved."
  request={() =>
    !snapCountsOk || !snapDataset
      ? null
      : snapSmart
        ? { operation: "smart-folder-snapshot-policy-set", params: { pool: snapSmart.pool, folder: snapSmart.folder.id, policy: snapCounts } }
        : { operation: "snapshot-policy-set", params: { dataset: snapDataset, policy: snapCounts } }}
  ondone={onchanged}
/>

<ChangeDialog
  bind:open={smartClearOpen}
  title={t("snapshots-clear-title", { count: smartClearTarget ? automaticCount(smartClearTarget) : 0, name: smartClearTarget?.folder.name ?? "" })}
  confirm={t("snapshots-clear")}
  destructive
  done={t("snapshots-clearing")}
  request={() =>
    smartClearTarget
      ? {
          operation: "smart-folder-snapshot-policy-set",
          params: { pool: smartClearTarget.pool, folder: smartClearTarget.folder.id, policy: { hourly: 0, daily: 0, weekly: 0, monthly: 0 }, remove: true },
        }
      : null}
  ondone={onchanged}
/>

<ChangeDialog
  bind:open={policyAllOpen}
  title={`Use this schedule for all ${datasets.length} folders?`}
  confirm="Use for all folders"
  icon="calendar-clock"
  done={`Snapshot schedule saved for ${datasets.length} folders.`}
  request={() => (snapCountsOk ? { operation: "snapshot-policy-set", params: { datasets: datasets.map((d) => d.name), policy: snapCounts } } : null)}
  ondone={onchanged}
/>

<ChangeDialog
  bind:open={takeReviewOpen}
  title="Take snapshot"
  icon="camera"
  confirm="Create snapshot"
  done={`Snapshot ${takeSnapName} created.`}
  request={() =>
    SNAP_NAME.test(takeSnapName) && !takeSnapName.startsWith("auto-") && snapDataset
      ? { operation: "snapshot-create", params: { dataset: snapDataset, name: takeSnapName } }
      : null}
  ondone={() => {
    takeSnapName = "";
    onchanged();
  }}
/>

<ChangeDialog
  bind:open={smartReviewOpen}
  title="Take Smart folder snapshot"
  icon="camera"
  confirm="Create snapshot"
  done="Smart folder snapshot created."
  request={() =>
    smartSnapTarget && smartSnapConfirm === smartSnapTarget.folder.name
      ? { operation: "smart-folder-snapshot", params: { pool: smartSnapTarget.pool, folder: smartSnapTarget.folder.id, confirm: smartSnapConfirm } }
      : null}
  ondone={onchanged}
>
  {#snippet form()}
    <TextField label="Type folder name to confirm" hint={smartSnapTarget?.folder.name} bind:value={smartSnapConfirm} />
  {/snippet}
</ChangeDialog>

<!-- 3. APP VAULT DIALOG -->
<Dialog bind:open={appsOpen} title="App Vault schedules" icon="archive" facts={allAppItems.length ? appFacts : []}>
  <div class="dlg-body">
    {#if error}<p class="alert" role="alert">{error}</p>{/if}
    {#if allAppItems.length}
      <div class="grid">
        <SelectField
          label="App"
          bind:value={appItem}
          options={allAppItems.map((i) => ({ value: i, label: appDisplayName(i, appNames) }))}
        />
        <SelectField
          label="Backup target"
          bind:value={appTarget}
          options={targetOptions(appInventory)}
          hint={appInventory?.shared?.[appTarget] ? t("backups-shared-warning") : ""}
        />
      </div>
      {#if appInventory && !appInventory.keySaved}{@render appKey(false)}{/if}
      <div class="grid short">
        <SelectField label="Daily time" bind:value={appHour} options={appHours} />
        <TextField label="Keep daily" type="number" bind:value={appDaily} />
        <TextField label="Keep weekly" type="number" bind:value={appWeekly} />
      </div>
      <div class="row-actions">
        <Button disabled={busy || !appTarget || !appInventory?.keySaved} onclick={runAppBackupNow}>Back up now</Button>
        {#if appInventory?.settings.schedules[appItem]}
          <Button variant="ghost" disabled={busy} onclick={() => saveAppSchedule(false)}>Disable</Button>
        {/if}
      </div>
      {#if appInventory?.keySaved}
        <div class="divider"></div>
        {@render appKey(true)}
      {/if}
    {:else}
      <p class="muted">No apps are available for backup yet.</p>
    {/if}
    <div class="row-actions">
      <p class="muted">{t("backups-vms-own")}</p>
      {#if onopenvms}<Button onclick={() => { active = null; onopenvms(); }}>{t("backups-vms-open")}</Button>{/if}
    </div>
  </div>
  {#snippet actions()}
    <Button onclick={() => (active = null)}>Close</Button>
    {#if allAppItems.length}
      <Button variant="primary" disabled={busy || !appTarget || !appInventory?.keySaved} onclick={() => saveAppSchedule(true)}>Save schedule</Button>
    {/if}
  {/snippet}
</Dialog>

{#snippet appKey(saved: boolean)}
  <AppKey {saved} disabled={busy} onsaved={onchanged} onerror={(e) => (error = describe(e))} />
{/snippet}

<!-- 4. REPLICATION DIALOG -->
<Dialog bind:open={replOpen} title="Server replication" wide>
  <div class="dlg-body">
    <Replication {peers} onopenservers={onopenservers ? () => { active = null; onopenservers(); } : undefined} />
  </div>
  {#snippet actions()}
    <Button onclick={() => { active = null; onchanged(); }}>Close</Button>
  {/snippet}
</Dialog>

<style>
  .dlg-body {
    display: flex;
    flex-direction: column;
    gap: var(--enz-space-6);
  }

  .grid {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(min(100%, 200px), 1fr));
    gap: var(--enz-space-5);
  }

  .grid.three {
    grid-template-columns: repeat(auto-fit, minmax(min(100%, 150px), 1fr));
  }

  .grid.short {
    grid-template-columns: repeat(auto-fit, minmax(min(100%, 130px), 1fr));
  }

  .endpoint-pill {
    font-family: var(--enz-font-mono);
    font-size: var(--enz-text-footnote);
    padding: 8px 12px;
    border-radius: var(--enz-radius-md);
    background: var(--enz-background);
    border: 1px solid var(--enz-border);
    overflow-wrap: anywhere;
  }

  .section-label {
    font-size: var(--enz-text-footnote);
    font-weight: var(--enz-weight-semibold);
    color: var(--enz-text-muted);
    text-transform: uppercase;
    letter-spacing: 0.03em;
  }

  .row-actions {
    display: flex;
    flex-wrap: wrap;
    gap: var(--enz-space-4);
    align-items: center;
  }

  .inline-field {
    display: flex;
    align-items: flex-end;
    gap: var(--enz-space-4);
  }

  .inline-field > :global(:first-child) {
    flex: 1;
    min-width: 0;
  }

  .smart-row {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--enz-space-4);
    padding: 8px 0;
    border-bottom: 1px solid var(--enz-border);
  }

  .divider {
    height: 1px;
    background: var(--enz-border);
  }

  .danger-box {
    padding: 12px;
    border-radius: var(--enz-shape-card);
    border: 1px solid color-mix(in srgb, var(--enz-danger) 40%, var(--enz-border));
    background: var(--enz-danger-soft);
    display: flex;
    flex-direction: column;
    gap: var(--enz-space-4);
  }

  .alert {
    margin: 0;
    padding: 8px 12px;
    border-radius: var(--enz-radius-md);
    background: var(--enz-danger-soft);
    color: var(--enz-tone-error-fg);
    font-size: var(--enz-text-footnote);
  }

  .muted {
    margin: 0;
    color: var(--enz-text-muted);
    font-size: var(--enz-text-footnote);
  }

  .snap-list {
    max-height: 220px;
    overflow-y: auto;
    border: 1px solid var(--enz-border);
    border-radius: var(--enz-shape-card);
  }

  .snap-row {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 10px;
    padding: 8px 12px;
    border-bottom: 1px solid var(--enz-border);
  }

  .snap-row:last-child {
    border-bottom: 0;
  }

  .snap-info {
    display: flex;
    flex-direction: column;
    min-width: 0;
  }

  .snap-name {
    font-size: var(--enz-text-body);
    font-weight: var(--enz-weight-medium);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .snap-sub {
    font-size: var(--enz-text-label);
    color: var(--enz-text-muted);
  }
</style>
