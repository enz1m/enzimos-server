<script lang="ts">
  import { untrack } from "svelte";
  // The administrator pages that need the storage overview or the account
  // list, loaded when shown and again after every change.
  import { api, ApiFailure, type FileSnapshot } from "../lib/api/client";
  import type { Account } from "../lib/api/generated/Account";
  import type { Snapshot } from "../lib/api/generated/Snapshot";
  import type { StorageOverview } from "../lib/api/generated/StorageOverview";
  import type { SystemStats } from "../lib/api/generated/SystemStats";
  import { describe } from "../lib/errors";
  import { t } from "../lib/i18n";
  import { Button, Row, Section } from "../lib/ui";
  import Import from "./storage/Import.svelte";
  import Pools from "./storage/Pools.svelte";
  import Shares from "./storage/Shares.svelte";
  import Backups, { type BackupsDemoData } from "./Backups.svelte";
  import Settings from "./Settings.svelte";
  import Apps from "./apps/Apps.svelte";
  import type { AppsOverview } from "../lib/api/generated/AppsOverview";
  import type { AppDetails } from "../lib/api/generated/AppDetails";
  import Users from "./Users.svelte";
  import type { ServerSettings } from "../lib/api/generated/ServerSettings";
  import Vms from "./vms/Vms.svelte";
  import SystemDevices from "./vms/SystemDevices.svelte";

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
    poolPreview,
    diskPreview,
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
    openShare?: string;
    onnavigate?: (page: string) => void;
    /** The signed-in account changed (its password or two-step sign-in). */
    onaccount?: () => void;
    /** The pools page's view: its pools or the disks. */
    poolTab?: string;
    /** Opens a pool change at once (screenshots). */
    poolPreview?: string;
    /** Opens a disk's details at once (screenshots). */
    diskPreview?: string;
    /** Optional fixture data for screenshots/demo mode. */
    backupsDemo?: BackupsDemoData;
  } = $props();
  const me = $derived(account.name);

  let storage = $state<StorageOverview | null>(null);
  let accounts = $state<Account[]>([]);
  let error = $state("");
  let apps = $state<AppsOverview | null>(null);
  let appsError = $state("");

  async function refreshApps(fresh = false) {
    appsError = "";
    try {
      apps = await loadApps(fresh);
    } catch (e) {
      appsError = describe(e);
    }
  }

  let generation = 0;
  let retry: ReturnType<typeof setTimeout> | undefined;
  function cancelRefresh() {
    generation++;
    clearTimeout(retry);
  }

  async function refresh(attempt = 0) {
    cancelRefresh();
    const request = generation;
    try {
      const result = await Promise.all([loadStorage(), loadAccounts()]);
      if (request !== generation) return;
      [storage, accounts] = result;
      error = "";
    } catch (e) {
      if (request !== generation) return;
      // A Smart pool change briefly locks the inventory. Retry reads only.
      if (e instanceof ApiFailure && e.code === "storage-state-unavailable" && attempt < 60) {
        retry = setTimeout(() => refresh(attempt + 1), Math.min(500 * 2 ** attempt, 10000));
        if (attempt < 3) return;
      }
      error = describe(e);
    }
  }
  $effect(() => {
    if (page === "settings" || page === "system-devices" || page === "vms" || page.startsWith("vm:")) return;
    refresh();
    return cancelRefresh;
  });
  $effect(() => {
    // The first visit fetches the catalogue; later ones use the last one.
    if (page === "apps" || page === "app-store") refreshApps(untrack(() => apps === null));
  });
</script>

{#if page === "settings"}
  <Settings load={loadSettings} {server} {stats} {onnavigate} />
{:else if page === "vms" || page.startsWith("vm:")}
  <Vms open={page.startsWith("vm:") ? page.slice(3) : undefined} {onnavigate} />
{:else if page === "system-devices"}
  <SystemDevices />
{:else if error && !storage}
  <Section>
    <Row icon="triangle-alert" title={t("storage-unavailable")} subtitle={error}>
      {#snippet trailing()}<Button onclick={() => refresh()}>{t("startup-retry")}</Button>{/snippet}
    </Row>
  </Section>
{:else if page === "users"}
  <Users {account} admin {accounts} shares={storage?.shares ?? []} onchanged={() => { refresh(); onaccount?.(); }} open={openUser} />
{:else if !storage}
  <p class="loading">{t("loading")}</p>
{:else if page === "apps" || page === "app-store"}
  {#if apps}
    <Apps mode={page === "app-store" ? "store" : "installed"} {apps} {storage} onchanged={(fresh) => { refresh(); refreshApps(fresh); }} loadDetails={loadAppDetails} loadLogs={loadAppLogs} loadHistory={loadAppHistory} {loadRestore} {showRestoreFailure} show={showApp} installId={installApp} manageId={manageApp} {onnavigate} />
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
  <Pools openShares={onnavigate ? () => onnavigate?.("shares") : undefined} {storage} {accounts} {loadStorage} onchanged={refresh} bind:tab={poolTab} preview={poolPreview} openDisk={diskPreview} />
{:else if page === "shares"}
  <Shares openPools={onnavigate?()=>{poolTab="pools";onnavigate?.("pools")}:undefined} {storage} {accounts} {server} onchanged={refresh} open={openShare} />
{:else if page === "import"}
  <Import {storage} account={me} onchanged={refresh} />
{:else if page === "snapshots" || page === "backups"}
  <Backups {browse} {storage} onchanged={refresh} {loadSnapshots} demoData={backupsDemo} />
{/if}

<style>
  .loading { color: var(--enz-text-muted); }
</style>
