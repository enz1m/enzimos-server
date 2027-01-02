<script lang="ts">
  import { onAssistantChange } from "../lib/assistant/changes";
  import LoadError from "../lib/LoadError.svelte";
  import { pages, preload } from "./routes";
  import { untrack } from "svelte";
  // The administrator pages that need the storage overview or the account
  // list, loaded when shown and again after every change.
  import { api, type FileSnapshot } from "../lib/api/client";
  import type { Account } from "../lib/api/generated/Account";
  import type { Snapshot } from "../lib/api/generated/Snapshot";
  import type { StorageOverview } from "../lib/api/generated/StorageOverview";
  import type { SystemStats } from "../lib/api/generated/SystemStats";
  import { describe, waiting } from "../lib/errors";
  import { t } from "../lib/i18n";
  import { Button, Row, Section } from "../lib/ui";
  import type { BackupsDemoData } from "./Backups.svelte";
  import type { Again, Had } from "../lib/backups/bring";
  import type { AppsOverview } from "../lib/api/generated/AppsOverview";
  import type { AppDetails } from "../lib/api/generated/AppDetails";
  import type { ServerSettings } from "../lib/api/generated/ServerSettings";

  let {
    page,
    account,
    server,
    stats = null,
    loadStorage = api.storage,
    loadAccounts = api.accounts,
    loadSnapshots = api.snapshots, browse,
    loadSettings = api.settings,
    loadApps = api.apps,
    loadAppDetails = api.appDetails,
    loadAppLogs = api.appLogs,
    loadAppHistory = api.appHistory,
    loadRestore = api.restoreStatus,
    showRestoreFailure,
    showApp,
    installApp,
    manageApp,
    openUser,
    openShare,
    onnavigate,
    onaccount,
    poolTab = $bindable("pools"),
    appsReset = 0,
    poolPreview,
    diskPreview,
    openPool,
    openApp,
    openTab,
    backupsDemo,
  }: {
    page: string;
    account: Account;
    server: string;
    stats?: SystemStats | null;
    loadStorage?: () => Promise<StorageOverview>;
    loadAccounts?: () => Promise<Account[]>;
    browse?: (share: string, snapshot: FileSnapshot) => void;
    loadSnapshots?: (dataset: string) => Promise<Snapshot[]>;
    loadSettings?: () => Promise<ServerSettings>;
    loadApps?: (refresh?: boolean) => Promise<AppsOverview>;
    loadAppDetails?: (id: string) => Promise<AppDetails>;
    loadAppLogs?: (id: string) => Promise<{ logs: string }>;
    loadAppHistory?: (id: string, window?: string) => Promise<import("../lib/api/client").HistoryReply>;
    loadRestore?: () => Promise<{ phase: string; apps: Record<string, string> } | null>;
    showRestoreFailure?: string;
    showApp?: string;
    installApp?: string;
    manageApp?: string;
    openUser?: string;
    openShare?: string | { name: string };
    onnavigate?: (page: string) => void;
    /** The signed-in account changed (its password or two-step sign-in). */
    onaccount?: () => void;
    poolTab?: string;
    appsReset?: number;
    poolPreview?: string;
    diskPreview?: string;
    openPool?: { name: string };
    openApp?: { id: string };
    openTab?: { tab: string };
    backupsDemo?: BackupsDemoData;
  } = $props();
  const me = $derived(account.name);
  const developer = $derived(page === "developer" || page.startsWith("sandbox:"));

  let restoreFolder = $state<Again>();
  let openFolder = $state<{ pool: string; folder: string; people?: Had[] }>();
  let storage = $state<StorageOverview | null>(null);
  let accounts = $state<Account[]>([]);
  let accountsLoaded = $state(false);
  let permissionsReady = $state(false);
  let accountsError = $state("");
  let error = $state("");
  let apps = $state<AppsOverview | null>(null);
  let appsError = $state("");
  const onApps = $derived(page === "apps" || page === "app-store");

  let appsCheck: ReturnType<typeof setTimeout> | undefined;
  async function refreshApps(fresh = false) {
    appsError = "";
    clearTimeout(appsCheck);
    try {
      apps = await loadApps(fresh);
      clearTimeout(appsCheck);
      if (apps.catalogueChecking && onApps) appsCheck = setTimeout(refreshApps, 3000);
    } catch (e) {
      appsError = describe(e);
    }
  }

  let generation = 0;
  let retry: ReturnType<typeof setTimeout> | undefined;
  let starting = $state(false);
  function cancelRefresh() {
    generation++;
    clearTimeout(retry);
  }

  async function refresh(attempt = 0) {
    cancelRefresh();
    const request = generation;
    permissionsReady = false;
    const permissions = page === "shares" || page === "users";
    const [storageRes, people] = await Promise.allSettled([
      loadStorage(), page === "pools" ? undefined : loadAccounts(),
    ]);
    if (request !== generation) return;
    accountsError = people.status === "rejected" ? describe(people.reason) : "";
    if (storageRes.status === "fulfilled") {
      if (people.status === "fulfilled" && people.value) {
        accounts = people.value;
        accountsLoaded = permissionsReady = true;
      } else if (permissions) {
        error = "";
        return;
      }
      storage = storageRes.value;
      starting = false;
      error = "";
    } else {
      const e = storageRes.reason;
      // A Smart pool change briefly locks the inventory. Retry reads only.
      starting = waiting(e);
      if (starting) retry = setTimeout(() => refresh(attempt + 1), Math.min(500 * 2 ** attempt, 3000));
      if (starting && attempt < 3) return;
      error = describe(e);
    }
  }
  $effect(() => {
    if (page !== "shares") restoreFolder = undefined;
    if (page !== "pools") openFolder = undefined;
    if (page === "settings" || page === "system-devices" || page === "vms" || page.startsWith("vm:") || developer) return;
    preload(page);
    refresh();
    return cancelRefresh;
  });
  $effect(() => {
    if (!onApps) return;
    void untrack(() => refreshApps(true));
    return () => clearTimeout(appsCheck);
  });
  onAssistantChange(() => { void refresh(); if (onApps) void refreshApps(); });
</script>

{#if page === "settings"}
  {#await pages.settings()}
    <p class="loading" role="status">{t("loading")}</p>
  {:then { default: Settings }}
    <Settings load={loadSettings} {server} {stats} {onnavigate} {openTab} />
  {:catch}
    <LoadError />
  {/await}
{:else if page === "vms" || page.startsWith("vm:")}
  {#await pages.vms()}
    <p class="loading" role="status">{t("loading")}</p>
  {:then { default: Vms }}
    <Vms open={page.startsWith("vm:") ? page.slice(3) : undefined} {onnavigate} />
  {:catch}
    <LoadError />
  {/await}
{:else if developer}
  {#await pages.developer()}
    <p class="loading" role="status">{t("loading")}</p>
  {:then { default: Developer }}
    <Developer open={page.startsWith("sandbox:") ? page.slice(8) : undefined} {onnavigate} />
  {:catch}
    <LoadError />
  {/await}
{:else if page === "system-devices"}
  {#await pages["system-devices"]()}
    <p class="loading" role="status">{t("loading")}</p>
  {:then { default: SystemDevices }}
    <SystemDevices />
  {:catch}
    <LoadError />
  {/await}
{:else if page === "users" || (page === "shares" && !accountsLoaded && !error)}
  {#if accountsError && !accountsLoaded}
    <Section>
      <Row icon="triangle-alert" title={t("users-unavailable")} subtitle={accountsError}>
        {#snippet trailing()}<Button onclick={() => refresh()}>{t("startup-retry")}</Button>{/snippet}
      </Row>
    </Section>
  {:else if !accountsLoaded && error}
    <Section><Row icon="triangle-alert" title={t("storage-unavailable")} subtitle={error}>
      {#snippet trailing()}<Button onclick={() => refresh()}>{t("startup-retry")}</Button>{/snippet}
    </Row></Section>
  {:else if !accountsLoaded}
    <p class="loading" role="status">{t("loading")}</p>
  {:else}
    {#await pages.users()}
      <p class="loading" role="status">{t("loading")}</p>
    {:then { default: Users }}
      <Users
        {account}
        admin
        {accounts}
        shares={storage?.shares ?? []}
        groups={storage?.groups ?? []}
        storageError={error || accountsError}
        {permissionsReady}
        onretrystorage={() => refresh()}
        onchanged={() => { refresh(); onaccount?.(); }}
        open={openUser}
      />
    {:catch}
      <LoadError />
    {/await}
  {/if}
{:else if starting && !storage}
  <Section><Row icon="clock" title={t("storage-starting")} subtitle={t("storage-updates-itself")} /></Section>
{:else if error && !storage}
  <Section>
    <Row icon="triangle-alert" title={t("storage-unavailable")} subtitle={error}>
      {#snippet trailing()}<Button onclick={() => refresh()}>{t("startup-retry")}</Button>{/snippet}
    </Row>
  </Section>
{:else if !storage && page === "pools"}
  <Section><Row icon="clock" title={t("storage-starting")} subtitle={t("storage-updates-itself")} /></Section>
{:else if !storage}
  <p class="loading">{t("loading")}</p>
{:else if page === "apps" || page === "app-store"}
  {#if apps}
    {#await pages.apps()}
      <p class="loading" role="status">{t("loading")}</p>
    {:then { default: Apps }}
      <Apps {server} mode={page === "app-store" ? "store" : "installed"} resetTick={appsReset} {apps} {storage} onchanged={(fresh) => { refresh(); refreshApps(fresh); }} loadDetails={loadAppDetails} loadLogs={loadAppLogs} loadHistory={loadAppHistory} {loadRestore} {showRestoreFailure} show={showApp} installId={installApp} manageId={manageApp} openInstalled={openApp} {onnavigate} />
    {:catch}
      <LoadError />
    {/await}
  {:else if appsError}
    <Section>
      <Row icon="triangle-alert" title={t("catalogue-unavailable")} subtitle={appsError}>
        {#snippet trailing()}<Button onclick={() => refreshApps(true)}>{t("startup-retry")}</Button>{/snippet}
      </Row>
    </Section>
  {:else}
    <p class="loading">{t("loading")}</p>
  {/if}
{:else if page === "pools"}
  {#await pages.pools()}
    <p class="loading" role="status">{t("loading")}</p>
  {:then { default: Pools }}
    <Pools recipient={account.name} {loadAccounts} openBackups={onnavigate ? () => onnavigate?.("snapshots") : undefined} openShares={onnavigate ? () => onnavigate?.("shares") : undefined} openInstalled={onnavigate ? () => onnavigate?.("apps") : undefined} openApps={onnavigate ? () => onnavigate?.("app-store") : undefined} openVms={onnavigate ? () => onnavigate?.("vms") : undefined} {storage} {accounts} {loadStorage} onchanged={refresh} bind:tab={poolTab} preview={poolPreview} openDisk={diskPreview} {openPool} bind:openFolder />
  {:catch}
    <LoadError />
  {/await}
{:else if page === "shares"}
  {#await pages.shares()}
    <p class="loading" role="status">{t("loading")}</p>
  {:then { default: Shares }}
    {#if error || accountsError}
      <Section><Row icon="triangle-alert" title={t(error ? "storage-unavailable" : "users-unavailable")} subtitle={error || accountsError}>
        {#snippet trailing()}<Button onclick={() => refresh()}>{t("startup-retry")}</Button>{/snippet}
      </Row></Section>
    {/if}
    {#key openShare}
      <Shares {permissionsReady} openPools={onnavigate?()=>{poolTab="pools";onnavigate?.("pools")}:undefined}
        manageFolder={onnavigate && ((pool, folder) => { openFolder = { pool, folder }; poolTab = "pools"; onnavigate("pools"); })}
        {storage} {accounts} {server} currentUser={me} onchanged={refresh} open={typeof openShare === "string" ? openShare : openShare?.name} bind:restoreFolder />
    {/key}
  {:catch}
    <LoadError />
  {/await}
{:else if page === "import"}
  {#await pages.import()}
    <p class="loading" role="status">{t("loading")}</p>
  {:then { default: Import }}
    <Import {storage} account={me} onchanged={refresh} />
  {:catch}
    <LoadError />
  {/await}
{:else if page === "snapshots" || page === "backups"}
  {#await pages.snapshots()}
    <p class="loading" role="status">{t("loading")}</p>
  {:then { default: Backups }}
    <Backups {browse} {storage} onchanged={refresh} {loadSnapshots} demoData={backupsDemo} onopenservers={onnavigate ? () => onnavigate("servers") : undefined} onopenstorage={onnavigate && ((next, folder) => { restoreFolder = folder; onnavigate(next); })} onopenvms={onnavigate ? () => onnavigate("vms") : undefined} onopenfolder={onnavigate && ((pool, folder, people) => { openFolder = { pool, folder, people }; poolTab = "pools"; onnavigate("pools"); })} />
  {:catch}
    <LoadError />
  {/await}
{/if}

<style>
  .loading { color: var(--enz-text-muted); }
</style>
