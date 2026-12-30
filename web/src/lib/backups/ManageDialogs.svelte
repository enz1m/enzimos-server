<script lang="ts">
  import { wholeNumberError } from "../ui/validation";
  import { untrack } from "svelte";
  import { api, type SnapshotWithSize } from "../api/client";
  import type { Peer } from "../api/generated/Peer";
  import type { StorageOverview } from "../api/generated/StorageOverview";
  import { describe } from "../errors";
  import { currentLocale, t } from "../i18n";
  import { bytes } from "../format";
  import type { Source } from "../settings/cloudRestore";
  import ChangeDialog from "../storage/ChangeDialog.svelte";
  import DatasetActions from "../storage/DatasetActions.svelte";
  import SmartSnapshots from "../storage/SmartSnapshots.svelte";
  import AppKey from "./AppKey.svelte";
  import SourceList from "./SourceList.svelte";
  import { backupHomes } from "../storage/homes";
  import { retention, targetOptions } from "./targets";
  import Replication from "../../pages/Replication.svelte";
  import { Button, Dialog, Row, Switch, SelectField, TextField, showToast } from "../ui";
  import {
    hasSchedule,
    snapshotFolders,
    snapshotKeep,
    pickedSources,
    withPicked,
    type AppBackupInventory,
    type CloudPolicy,
    type CloudStatus,
    type SmartFolderSnapshots,
  } from "./model";
  import { appDisplayName, cloudTitle } from "./names";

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
    onopenfolder,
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
    onopenfolder?: (pool: string, folder: string) => void;
  } = $props();

  let busy = $state(false);
  let error = $state("");
  let notice = $state("");

  let cCurrentPassword = $state("");
  let cPicked = $state<string[] | null>(null);
  const cSelected = $derived(cPicked ?? (cloudStatus?.plan ? pickedSources(cloudStatus.plan.policy, cloudSources) : []));
  let cKeep = $state("14");
  let cLimit = $state("0");
  let cHour = $state("3");
  let cDisconnecting = $state(false);

  const cloudHours = $derived([
    { value: "off", label: t("backups-only-by-hand") },
    ...Array.from({ length: 24 }, (_, h) => ({ value: String(h), label: `${String(h).padStart(2, "0")}:00` })),
  ]);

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
      if (action === "policy") notice = t("backups-plan-saved");
      else if (action === "backup") notice = t("backups-started");
      else if (action === "check") notice = t("backups-check-started");
      else if (action === "disconnect") {
        cDisconnecting = false;
        notice = t("backups-disconnected");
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
  const snapErrors = $derived(Object.fromEntries(KINDS.map((k) => [k, wholeNumberError(snapCounts[k], 0, snapSmart ? 200 : 1000)])));
  const snapCountsOk = $derived(snapTotalOk && !KINDS.some((k) => snapErrors[k]));
  const scheduleError = $derived(!snapTotalOk && t("snapshots-smart-most"));
  const SNAP_NAME = /^[a-z][a-z0-9_-]{0,31}$/;

  const automaticCount = (sf: SmartFolderSnapshots) => sf.folder.history?.filter((s) => s.automatic?.length).length ?? 0;

  function syncDatasetPolicy() {
    keep = snapshotKeep(snapPolicy);
  }

  let appItem = $state("");
  let appTarget = $state("");
  let scheduled = $state(false);
  let appHour = $state("3");
  let appDaily = $state("7");
  let appWeekly = $state("4");
  const counts = $derived(retention(appDaily, appWeekly));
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
  const appFacts = $derived.by(() => {
    const saved = appInventory?.settings.schedules[appItem];
    return [
      { label: t("ui-cloud-app-prefix"), value: appItem ? appDisplayName(appItem, appNames) : "–" },
      { label: t("app-backup-schedule"), value: saved ? (appHours[saved.hour]?.label ?? "–") : t("app-backup-off") },
    ];
  });

  function syncAppSchedule(item: string) {
    const sc = appInventory?.settings.schedules[item];
    appTarget = sc?.target ?? targetOptions(appInventory, $backupHomes)[0]?.value ?? "";
    scheduled = !!sc;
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
      showToast("success", t(enable ? "backups-vault-saved" : "backups-vault-off"));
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
      showToast("success", t("backups-vault-started", { name: appDisplayName(appItem, appNames) }));
      onchanged();
    } catch (e) {
      error = describe(e);
    } finally {
      busy = false;
    }
  }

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

  const cloudDialogTitle = $derived(cloudStatus?.plan ? t("backups-manage-title", { name: cloudTitle(cloudStatus, $backupHomes) }) : "");
</script>

<Dialog
  bind:open={cloudOpen}
  title={cloudDialogTitle}
  wide
>
  <div class="dlg-body">
    {#if error}<p class="alert" role="alert">{error}</p>{/if}

    {#if cloudStatus?.plan}
      <div class="endpoint-pill">{cloudStatus.plan.endpoint}</div>
      <SourceList bind:selected={() => cSelected, (ids) => (cPicked = ids)} sources={cloudSources} failed={cloudSourcesFailed} stops={cloudStatus.plan.policy.all} />

      <div class="grid three">
        <SelectField label={t("backups-daily-time")} bind:value={cHour} options={cloudHours} />
        {#if !cloudStatus.plan.policy.all}<TextField label={t("backups-keep-count")} inputmode="numeric" error={cKeepError} bind:value={cKeep} />{/if}
        <TextField label={t("backups-limit")} inputmode="numeric" error={cLimitError} bind:value={cLimit} />
      </div>
      {#if cloudStatus.plan.policy.all}<p class="muted">{t("backup-setup-kept")}</p>{/if}

      <div class="row-actions">
        <Button disabled={busy} invalid={!cSelected.length && t("form-backup-what")} onclick={() => cloudSend("backup")}>{t("ui-cloud-backup-now")}</Button>
        <Button disabled={busy} onclick={() => cloudSend("check")}>{t("backups-verify")}</Button>
        <Button variant="ghost" disabled={busy} onclick={() => { cDisconnecting = !cDisconnecting; cCurrentPassword = ""; }}>
          {t(cDisconnecting ? "cancel" : "mount-disconnect")}
        </Button>
      </div>

      {#if cDisconnecting}
        <div class="danger-box">
          <TextField
            label={t("backups-disconnect-password")}
            type="password"
            autocomplete="current-password"
            bind:value={cCurrentPassword}
            hint={t("backups-disconnect-help")}
          />
          <div>
            <Button variant="destructive" disabled={busy || !cCurrentPassword} onclick={() => cloudSend("disconnect", { currentPassword: cCurrentPassword })}>
              {t("mount-disconnect")}
            </Button>
          </div>
        </div>
      {/if}
    {/if}
  </div>

  {#snippet actions()}
    <Button onclick={() => (active = null)}>{t("close")}</Button>
      <Button variant="primary" disabled={busy} invalid={!cSelected.length ? t("form-backup-what") : !cKeepValid || !cLimitValid} onclick={() => cloudSend("policy", { policy: buildCloudPolicy() })}>
        {t("ui-cloud-save-plan")}
      </Button>
  {/snippet}
</Dialog>

<Dialog bind:open={snapshotsOpen} title={t("backups-snap-title")} icon="camera" facts={datasets.length || smartFolders.length ? snapshotFacts : []}>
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
            label={t(`backups-keep-${kind}`)}
            need={snapErrors[kind]}
            bind:value={keep[kind]}
          />
        {/each}
      </div>
      {#if !hasSchedule(snapPolicy)}<p class="muted">{t("snapshots-suggested")}</p>{/if}
      {#if !snapTotalOk}<p class="muted">{t("snapshots-smart-most")}</p>{/if}
      <div class="row-actions">
        <Button variant="primary" invalid={scheduleError || !snapCountsOk} onclick={() => (policyReviewOpen = true)}>
          {t("app-backup-save")}
        </Button>
        {#if datasets.length > 1 && !snapSmart}
          <Button invalid={!snapCountsOk || KINDS.every((k) => !snapCounts[k])} onclick={() => (policyAllOpen = true)}>
            {t("backups-use-for-all")}
          </Button>
        {/if}
      </div>

      {#if !snapSmart}
        <div class="divider"></div>
        <div class="section-label">{t("backups-snap-now")}</div>
        <div class="inline-field" data-form>
          <TextField label={t("backups-snap-name")} placeholder="before-upgrade" need={!takeSnapName ? t("form-snapshot") : !SNAP_NAME.test(takeSnapName) || takeSnapName.startsWith("auto-") ? t("form-snapshot-format") : undefined} bind:value={takeSnapName} />
          <Button
            target={snapDataset}
            invalid={!SNAP_NAME.test(takeSnapName) || takeSnapName.startsWith("auto-")}
            onclick={() => (takeReviewOpen = true)}
          >
            {t("vm-snap-take")}
          </Button>
        </div>
      {/if}

      {#if (datasetSnapshots[snapDataset] ?? []).length}
        <div class="divider"></div>
        <div class="section-label">{t("backups-snap-list", { count: datasetSnapshots[snapDataset].length })}</div>
        <div class="snap-list">
          {#each (datasetSnapshots[snapDataset] ?? []).slice(0, 30) as snap (snap.name)}
            <div class="snap-row">
              <div class="snap-info">
                <span class="snap-name">{snap.name}</span>
                <span class="snap-sub">
                  {new Date(snap.createdAt * 1000).toLocaleString(currentLocale(), { dateStyle: "medium", timeStyle: "short" })}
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
      <div class="section-label">{t("backups-smart-folders")}</div>
      {#each smartFolders as sf (sf.folder.id)}
        <div class="smart-row">
          <span>{t("backups-smart-count", { name: sf.label, count: sf.folder.snapshots })}</span>
          <Button
            target={sf.label}
            disabled={sf.folder.snapshots >= 256}
            onclick={() => {
              smartSnapTarget = sf;
              smartSnapConfirm = "";
              smartReviewOpen = true;
            }}
          >
            {t("vm-snap-take")}
          </Button>
        </div>
        {#if sf.folder.snapshotWaiting}
          <p class="muted">
            {t(`snapshots-waiting-${sf.folder.snapshotWaitingFor ?? sf.folder.snapshotWaiting}`)}
            {#if sf.waitingTime} · {t("pool-progress-left", { time: sf.waitingTime })}{/if}
          </p>
        {/if}
        {#if sf.folder.snapshotsTrimmedAt}
          <p class="muted">{t("snapshots-trimmed", { date: new Date(sf.folder.snapshotsTrimmedAt * 1000).toLocaleDateString(currentLocale(), { dateStyle: "medium" }) })}</p>
        {/if}
        {#if sf.folder.snapshotsClearing}
          <p class="muted">{t("snapshots-clearing")}</p>
        {:else if !hasSchedule(sf.folder.snapshotPolicy) && automaticCount(sf)}
          <div class="smart-row">
            <p class="muted">{t("snapshots-left", { count: automaticCount(sf) })}</p>
            <Button
              target={sf.label}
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
          {#if sf.snapshotHint}
            {@const [before, after = ""] = t(sf.snapshotHint, { folder: "\n" }).split("\n")}
            <p class="muted">{before}{#if sf.snapshotHint !== "smart-history-private"}{#if onopenfolder}<button type="button" class="link" onclick={() => { active = null; onopenfolder(sf.pool, sf.folder.id); }}>{sf.label}</button>{:else}{sf.label}{/if}{/if}{after}</p>
          {/if}
          <SmartSnapshots pool={sf.pool} folder={sf.folder} label={sf.label} onbrowse={!sf.snapshotHint ? (name) => onbrowse(sf.share, name) : undefined} {onchanged} />
        {/if}
      {/each}
    {/if}

    {#if !datasets.length && !smartFolders.length}
      <p class="muted">{t("snapshots-no-datasets")}</p>
    {/if}
  </div>
  {#snippet actions()}
    <Button onclick={() => (active = null)}>{t("close")}</Button>
  {/snippet}
</Dialog>

<ChangeDialog
  bind:open={policyReviewOpen}
  title={t("backups-snap-plan-title", { name: snapSmart?.folder.name ?? snapDataset })}
  confirm={t("app-backup-save")}
  icon="calendar-clock"
  done={t("backups-snap-plan-saved")}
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
  title={t("backups-snap-plan-all", { count: datasets.length })}
  confirm={t("backups-use-for-all")}
  icon="calendar-clock"
  done={t("backups-snap-plan-saved")}
  request={() => (snapCountsOk ? { operation: "snapshot-policy-set", params: { datasets: datasets.map((d) => d.name), policy: snapCounts } } : null)}
  ondone={onchanged}
/>

<ChangeDialog
  bind:open={takeReviewOpen}
  title={t("vm-snap-take")}
  icon="camera"
  confirm={t("backups-snap-create")}
  done={t("backups-snap-created", { name: takeSnapName })}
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
  title={t("backups-smart-snap-title")}
  icon="camera"
  confirm={t("backups-snap-create")}
  done={t("backups-smart-snap-done")}
  request={() =>
    smartSnapTarget && smartSnapConfirm === smartSnapTarget.folder.name
      ? { operation: "smart-folder-snapshot", params: { pool: smartSnapTarget.pool, folder: smartSnapTarget.folder.id, confirm: smartSnapConfirm } }
      : null}
  ondone={onchanged}
>
  {#snippet form()}
    <TextField label={t("backups-confirm-folder")} hint={smartSnapTarget?.folder.name} bind:value={smartSnapConfirm} />
  {/snippet}
</ChangeDialog>

<Dialog bind:open={appsOpen} title={t("backups-vault-title")} icon="archive" facts={allAppItems.length ? appFacts : []}>
  <div class="dlg-body">
    {#if error}<p class="alert" role="alert">{error}</p>{/if}
    {#if allAppItems.length}
      <div class="grid">
        <SelectField
          label={t("ui-cloud-app-prefix")}
          bind:value={appItem}
          options={allAppItems.map((i) => ({ value: i, label: appDisplayName(i, appNames) }))}
        />
        <SelectField
          label={t("backups-vault-target")}
          bind:value={appTarget}
          options={targetOptions(appInventory, $backupHomes, [appTarget])}
          hint={appInventory?.shared?.[appTarget] ? t("backups-shared-warning") : ""}
        />
      </div>
      {#if appInventory && !appInventory.keySaved}{@render appKey(false)}{/if}
      <Row title={t("app-backup-schedule")}>
        {#snippet trailing()}<Switch label={t("app-backup-schedule")} bind:checked={scheduled} disabled={busy} />{/snippet}
      </Row>
      {#if scheduled}
        <div class="grid short">
          <SelectField label={t("backups-daily-time")} bind:value={appHour} options={appHours} />
          <TextField label={t("backups-keep-daily")} type="number" need={counts.daily && t("form-copies")} bind:value={appDaily} />
          <TextField label={t("backups-keep-weekly")} type="number" need={counts.weekly && t("form-copies")} bind:value={appWeekly} />
        </div>
      {/if}
      <div class="row-actions">
        <Button disabled={busy || !appTarget || !appInventory?.keySaved} onclick={runAppBackupNow}>{t("backups-now")}</Button>
      </div>
      {#if appInventory?.keySaved}
        <div class="divider"></div>
        {@render appKey(true)}
      {/if}
    {:else}
      <p class="muted">{t("backups-vault-none")}</p>
    {/if}
    <div class="row-actions">
      <p class="muted">{t("backups-vms-own")}</p>
      {#if onopenvms}<Button onclick={() => { active = null; onopenvms(); }}>{t("backups-vms-open")}</Button>{/if}
    </div>
  </div>
  {#snippet actions()}
    <Button onclick={() => (active = null)}>{t("close")}</Button>
    {#if allAppItems.length}
      <Button variant="primary" invalid={scheduled && (counts.daily || counts.weekly)} disabled={busy || (scheduled ? !appTarget || !appInventory?.keySaved : !appInventory?.settings.schedules[appItem])} onclick={() => saveAppSchedule(scheduled)}>{t(!scheduled && appInventory?.settings.schedules[appItem] ? "app-backup-stop" : "app-backup-save")}</Button>
    {/if}
  {/snippet}
</Dialog>

{#snippet appKey(saved: boolean)}
  <AppKey {saved} disabled={busy} onsaved={onchanged} onerror={(e) => (error = describe(e))} />
{/snippet}

<Dialog bind:open={replOpen} title={t("backups-servers-title")} wide>
  <div class="dlg-body">
    <Replication {peers} onopenservers={onopenservers ? () => { active = null; onopenservers(); } : undefined} />
  </div>
  {#snippet actions()}
    <Button onclick={() => { active = null; onchanged(); }}>{t("close")}</Button>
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

  .smart-row > span { overflow-wrap: anywhere; text-wrap: pretty; }
  .smart-row {
    display: flex;
    flex-wrap: wrap;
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

  .link { padding: 0; border: 0; background: none; color: var(--enz-accent); font: inherit; text-align: start; cursor: pointer; }
  .link:hover { text-decoration: underline; }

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
