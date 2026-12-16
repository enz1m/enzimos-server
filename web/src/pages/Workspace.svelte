<script lang="ts">
  // The administrator pages that need the storage overview or the account
  // list, loaded when shown and again after every change.
  import { api } from "../lib/api/client";
  import type { Account } from "../lib/api/generated/Account";
  import type { Snapshot } from "../lib/api/generated/Snapshot";
  import type { StorageOverview } from "../lib/api/generated/StorageOverview";
  import { describe } from "../lib/errors";
  import { t } from "../lib/i18n";
  import { Row, Section } from "../lib/ui";
  import Disks from "./storage/Disks.svelte";
  import Import from "./storage/Import.svelte";
  import Pools from "./storage/Pools.svelte";
  import Shares from "./storage/Shares.svelte";
  import Snapshots from "./storage/Snapshots.svelte";
  import Settings from "./Settings.svelte";
  import Users from "./Users.svelte";
  import type { ServerSettings } from "../lib/api/generated/ServerSettings";

  let {
    page,
    me,
    server,
    loadStorage = api.storage,
    loadAccounts = api.accounts,
    loadSnapshots = api.snapshots,
    loadSettings = api.settings,
  }: {
    page: string;
    me: string;
    server: string;
    loadStorage?: () => Promise<StorageOverview>;
    loadAccounts?: () => Promise<Account[]>;
    loadSnapshots?: (dataset: string) => Promise<Snapshot[]>;
    loadSettings?: () => Promise<ServerSettings>;
  } = $props();

  let storage = $state<StorageOverview | null>(null);
  let accounts = $state<Account[]>([]);
  let error = $state("");

  async function refresh() {
    try {
      [storage, accounts] = await Promise.all([loadStorage(), loadAccounts()]);
      error = "";
    } catch (e) {
      error = describe(e);
    }
  }
  $effect(() => {
    void page;
    refresh();
  });
</script>

{#if page === "settings"}
  <Settings load={loadSettings} />
{:else if error && !storage}
  <Section><Row icon="triangle-alert" title={t("storage-unavailable")} subtitle={error} /></Section>
{:else if page === "users"}
  <Users {accounts} {me} onchanged={refresh} />
{:else if !storage}
  <p class="loading">{t("loading")}</p>
{:else if page === "disks"}
  <Disks {storage} />
{:else if page === "pools"}
  <Pools {storage} onchanged={refresh} />
{:else if page === "shares"}
  <Shares {storage} {accounts} {server} onchanged={refresh} />
{:else if page === "import"}
  <Import {storage} account={me} onchanged={refresh} />
{:else if page === "snapshots"}
  <Snapshots {storage} onchanged={refresh} {loadSnapshots} />
{/if}

<style>
  .loading { color: var(--enz-text-muted); }
</style>
