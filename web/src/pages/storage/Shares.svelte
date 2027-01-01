<script lang="ts">
  import { onAssistantChange } from "../../lib/assistant/changes";
  import { onMount, untrack } from "svelte";
  import { api, ApiFailure } from "../../lib/api/client";
  import type { Account } from "../../lib/api/generated/Account";
  import type { Share } from "../../lib/api/generated/Share";
  import type { StorageOverview } from "../../lib/api/generated/StorageOverview";
  import { describe } from "../../lib/errors";
  import { bytes } from "../../lib/format";
  import { t } from "../../lib/i18n";
  import { askBeforeLeaving, holdTab, type Leaving } from "../../lib/leaving.svelte";
  let smbOpen = $state(false);
  import Connect from "../../lib/storage/Connect.svelte";
  import ChangeDialog from "../../lib/storage/ChangeDialog.svelte";
  import { isPoolLocked } from "../../lib/storage/pools";
  import ShareAccessForm from "../../lib/storage/ShareAccessForm.svelte";
  import {
    SHARE_NAME,
    buildFolderShareRequest,
    buildShareRequest,
    draftFromShare,
    shareableDataset,
    filterShares,
    freeFolders,
    hasWriter,
    isShareDirty,
    nfsClientsValid,
    nfsConflict,
    parseNfsClients,
    shareNeedsAttention,
    sharePool,
    sharePoolDown,
    shareUsedBytes,
    gettingReady,
    smartShares,
    stackedAccessUsers,
    suggested,
    timeMachineLimitValid,
    type FreeFolder,
    type ShareDraft,
    type ShareFilter,
    type SmartShare,
  } from "../../lib/storage/shares";
  import { levelName } from "../../lib/storage/accessText";
  import { status } from "../../lib/storage/smart";
  import { pollVisible } from "../../lib/poll";
  import type { Again } from "../../lib/backups/bring";
  import ShareAgain from "../../lib/storage/ShareAgain.svelte";
  import {
    Question,
    Badge,
    Button,
    Icon,
    Row,
    SearchField,
    Section,
    Select,
    SplitView,
    Switch,
    TextField,
    UserAvatar,

  } from "../../lib/ui";

  let {
    storage,
    accounts,
    server,
    currentUser,
    openPools,
    manageFolder,
    onchanged,
    permissionsReady = true,
    open: initiallyOpen,
    restoreFolder = $bindable(),
  }: {
    openPools?: () => void;
    manageFolder?: (pool: string, folder: string) => void;
    storage: StorageOverview;
    accounts: Account[];
    server: string;
    currentUser?: string;
    onchanged: () => void;
    permissionsReady?: boolean;
    open?: string;
    restoreFolder?: Again;
  } = $props();

  let smart = $state(false);
  let poolIds = $state.raw(new Map<string, string>());
  let smartLoading = $state(true);
  let folders = $state<SmartShare[]>([]);
  let free = $state<FreeFolder[]>([]);
  let smartError = $state("");
  let stopRetry: (() => void) | undefined;
  let gone = false;
  async function loadSmart(afterChange = false) {
    let pending = afterChange;
    stopRetry?.();
    try {
      const now = status(await api.smartPools());
      smart = now.supported;
      pending ||= !!(now.busy || now.activity) || gettingReady(now.pools);
      poolIds = new Map(now.pools.flatMap(p => p.inventory ? [[p.inventory.name, p.pool] as const] : []));
      folders = smartShares(now.pools);
      free = freeFolders(now.pools);
      smartError = (now.busy || now.activity) && !now.pools.length ? t("ui-pools-busy") : "";
    } catch (e) {
      smartError = describe(e);
    }
    smartLoading = false;
    // A busy service can return the inventory from before the operation.
    stopRetry?.();
    if (!gone && (pending || smartError)) stopRetry = pollVisible(() => loadSmart(), 5000);
  }
  onMount(() => {
    if (openPools) void loadSmart();
    else smartLoading = false;
    return () => {
      gone = true;
      stopRetry?.();
    };
  });

  const datasets = $derived(storage.pools.flatMap((p) => p.datasets.map((d) => d.name).filter(shareableDataset)));
  const unshared = $derived(datasets.filter((d) => !storage.shares.some((s) => s.source === d)));

  const smartKey = (f: FreeFolder) => `smart:${f.id}`;
  const shareable = $derived([
    ...free.map((f) => ({ value: smartKey(f), label: t("share-folder-on", { folder: f.name, pool: f.poolName }) })),
    ...unshared.map((d) => ({ value: d, label: t("share-folder-on", { folder: d.slice(d.indexOf("/") + 1), pool: d.split("/")[0] }) })),
  ]);
  const firstFree = $derived(shareable[0]?.value ?? "");

  let query = $state("");
  let filter = $state<ShareFilter>("all");
  let selectedName = $state<string | null>(null);
  let mobileInspector = $state(false);

  const nfsCount = $derived(storage.shares.filter((s) => !!s.nfs).length);
  const tmCount = $derived(storage.shares.filter((s) => !!s.timeMachine).length);
  const attentionCount = $derived(storage.shares.filter((s) => shareNeedsAttention(s, storage)).length);
  const visibleShares = $derived(filterShares(storage.shares, storage, query, filter));

  let selectedFolder = $state<string | null>(null);
  const visibleFolders = $derived.by(() => {
    const q = query.trim().toLowerCase();
    if (filter !== "all") return [];
    return folders.filter((f) => [f.name, f.folder, f.pool, ...f.people.map((p) => p.user)].some((text) => text.toLowerCase().includes(q)));
  });
  const folder = $derived(
    folders.find((f) => f.id === selectedFolder) ?? (storage.shares.length === 0 ? (visibleFolders[0] ?? folders[0]) : undefined),
  );

  const selected = $derived(
    storage.shares.find((s) => s.name === selectedName) ?? visibleShares[0] ?? storage.shares[0] ?? null,
  );
  const selectedPool = $derived(selected ? sharePool(selected, storage) : undefined);
  const selectedDown = $derived(!!selected && sharePoolDown(selected, storage));
  const selectedUsed = $derived(selected ? shareUsedBytes(selected, storage) : null);

  let draft = $state<ShareDraft>({
    name: "",
    dataset: "",
    visibility: "restricted",
    levels: {},
    accountIds: {},
    groupLevels: {},
    anyone: "read",
    previousVersions: true,
    recycleDays: "0",
    tmOn: false,
    tmLimit: "",
    nfsOn: false,
    nfsClients: "",
    nfsReadOnly: false,
  });

  function syncDraft(share: Share | null) {
    draft = draftFromShare(share, accounts, unshared[0] ?? "", storage.groups);
  }

  let opened = $state(false);
  $effect(() => {
    if (!initiallyOpen || opened) return;
    const smart = folders.find(f => f.name === initiallyOpen);
    if (!smart && !storage.shares.some(s => s.name === initiallyOpen)) return;
    selectedFolder = smart?.id ?? null;
    selectedName = smart ? null : initiallyOpen;
    mobileInspector = true;
    opened = true;
  });

  $effect(() => {
    const share = selected;
    void accounts;
    void storage.groups;
    untrack(() => syncDraft(share));
  });

  const dirty = $derived(selected ? isShareDirty(selected, draft, accounts, storage.groups) : false);
  const unsaved = (): Leaving | null =>
    dirty && selected && !folder ? { title: t("share-discard-title"), text: t("share-discard-text", { name: selected.name }), confirm: t("ui-automation-discard-confirm") } : null;
  askBeforeLeaving(unsaved);
  $effect(() => {
    if (!dirty) return;
    // A filter must not swap the share that is being changed.
    selectedName = untrack(() => selected?.name ?? null);
    return holdTab();
  });
  let discard = $state<Leaving | null>(null);
  let discarded = () => {};
  function switchTo(then: () => void) {
    discard = unsaved();
    discarded = then;
    if (!discard) then();
  }
  const draftClients = $derived(parseNfsClients(draft.nfsClients));
  const draftClientsOk = $derived(nfsClientsValid(draftClients));
  const draftTmLimitOk = $derived(timeMachineLimitValid(draft.tmLimit));
  const draftHasWriter = $derived(hasWriter(draft, selected, storage.groups));
  const draftWriterMissing = $derived(draft.tmOn && !draftHasWriter && draftTmLimitOk
    ? t(draft.visibility === "public" ? "share-tm-public" : "share-tm-no-writer")
    : undefined);
  const draftRequest = $derived(selected ? buildShareRequest(draft, selected, storage.groups) : null);

  let saveOpen = $state(false);
  let createOpen = $state(false);
  let sharedBefore = $state<{ folder: string; absent: string[] }>();
  let createDraft = $state<ShareDraft>({
    name: "",
    dataset: "",
    visibility: "restricted",
    levels: {},
    accountIds: {},
    groupLevels: {},
    anyone: "read",
    previousVersions: true,
    recycleDays: "0",
    tmOn: false,
    tmLimit: "",
    nfsOn: false,
    nfsClients: "",
    nfsReadOnly: false,
  });
  let removing = $state<Share | null>(null);
  let removeOpen = $state(false);

  const createClients = $derived(parseNfsClients(createDraft.nfsClients));
  const createClientsOk = $derived(nfsClientsValid(createClients));

  const createFolder = $derived(free.find((f) => smartKey(f) === createDraft.dataset));
  /** The files of the folder belong to other people; whom that was found for, and whether they may be changed. */
  let refusedFor = $state("");
  let changeFiles = $state(false);
  const createPeople = $derived(JSON.stringify([createDraft.dataset, createDraft.levels]));
  const createRequest = $derived(
    createFolder
      ? buildFolderShareRequest(createDraft, createFolder, accounts, changeFiles && refusedFor === createPeople)
      : buildShareRequest(createDraft, null, storage.groups),
  );
  // A folder that nobody can edit over the network is shared for reading.
  $effect(() => {
    if (!createFolder || createFolder.canEdit) return;
    for (const [name, level] of Object.entries(createDraft.levels)) if (level === "write") createDraft.levels[name] = "read";
  });
  const createdName = $derived(createFolder?.name ?? createDraft.name);

  let creating = $state(false);
  function openCreate() {
    switchTo(() => {
      creating = true;
      onchanged();
    });
  }
  $effect(() => {
    if (!creating || !permissionsReady || smartLoading) return;
    creating = false;
    const owner = currentUser || accounts.find((a) => a.role === "admin")?.name;
    sharedBefore = undefined;
    createDraft = draftFromShare(null, accounts, firstFree, storage.groups, owner);
    refusedFor = "";
    changeFiles = false;
    createOpen = true;
  });

  $effect(() => {
    if (permissionsReady && restoreFolder && unshared.includes(restoreFolder.folder)) {
      const { folder, name, people } = restoreFolder;
      const { here, absent } = suggested(people, accounts);
      createDraft = draftFromShare(null, accounts, folder, storage.groups, people.length ? undefined : currentUser);
      if (!storage.shares.some((s) => s.name === name)) createDraft.name = name;
      for (const p of here) createDraft.levels[p.name] = p.edit ? "write" : "read";
      sharedBefore = people.length ? { folder, absent } : undefined;
      restoreFolder = undefined;
      createOpen = true;
    }
  });

  // The people of one folder are no suggestion for another.
  $effect(() => {
    if (!sharedBefore || createDraft.dataset === sharedBefore.folder) return;
    sharedBefore = undefined;
    createDraft = draftFromShare(null, accounts, createDraft.dataset, storage.groups, currentUser);
  });

  function selectShare(share: Share) {
    const pick = () => {
      selectedFolder = null;
      if (!dirty || share.name !== selected?.name) onchanged();
      selectedName = share.name;
      mobileInspector = true;
    };
    if (share.name === selected?.name) pick();
    else switchTo(pick);
  }

  function handleListKeydown(event: KeyboardEvent, index: number) {
    if (visibleShares.length === 0) return;
    let next = -1;
    if (event.key === "ArrowDown") next = (index + 1) % visibleShares.length;
    else if (event.key === "ArrowUp") next = (index - 1 + visibleShares.length) % visibleShares.length;
    else if (event.key === "Home") next = 0;
    else if (event.key === "End") next = visibleShares.length - 1;
    if (next < 0) return;
    event.preventDefault();
    const list = (event.currentTarget as HTMLElement).parentElement;
    switchTo(() => {
      selectedFolder = null;
      onchanged();
      selectedName = visibleShares[next].name;
      (list?.children[next] as HTMLElement | undefined)?.focus();
    });
  }

  function rowSubtitle(share: Share): string {
    const pool = sharePool(share, storage);
    if (pool && isPoolLocked(pool)) return `${share.source} · Locked`;
    const tags = [
      share.source,
      sharePoolDown(share, storage) ? t("health-pool-unavailable") : "",
      share.nfs ? t("share-nfs-badge") : "",
      share.timeMachine ? t("share-tm-badge") : "",
      share.guest ? t("share-public") : "",
      share.readOnly ? t("share-read-only") : "",
    ].filter(Boolean);
    return tags.join(" · ");
  }
  onAssistantChange(() => {
    if (openPools) void loadSmart(true);
  });
</script>

{#snippet smartUnknown()}
  {#if smartError}
    <div class="callout warning" role="status">
      <Icon name="triangle-alert" size={16} />
      <div class="callout-body">
        <strong>{t("shares-smart-unknown")}</strong>
        <span>{smartError}</span>
      </div>
      <Button onclick={() => loadSmart()}>{t("ui-pools-retry")}</Button>
    </div>
  {/if}
{/snippet}

{#if initiallyOpen && !opened}
  <p role="status">{smartLoading ? t("loading") : smartError || t("files-share-gone")}</p>
{:else if storage.shares.length === 0 && smartLoading}
  <p class="muted" role="status">{t("loading")}</p>
{:else if storage.shares.length === 0 && folders.length === 0}
  <div class="empty-wrap">
    <div class="empty-head">
      <div>
        <h1>{t("shares-title")}</h1>
        <p>{t("shares-description", { server })}</p>
      </div>
      <Button variant="primary" size="lg" icon="plus" disabled={!permissionsReady} onclick={openCreate}>
        {t("shares-new")}
      </Button>
    </div>

    <div class="multichannel"><Button variant="ghost" onclick={()=>smbOpen=true}>{t("ui-shares-smb-multichannel")} {t(storage.multichannel?"boot-on":"boot-off")}</Button></div>
    {@render smartUnknown()}
    {#if smart && openPools}
      <Section>
        <Row
          title={t("ui-shares-smart-folder-sharing")}
          subtitle={t("ops-smart-access")}
          icon="folder"
          onclick={openPools}
        />
      </Section>
    {/if}

    {#if !smartError}<div class="empty-card">
      <div class="empty-icon"><Icon name="share-2" size={24} /></div>
      <h2>{t("shares-none")}</h2>
      <p>{datasets.length || free.length ? t("shares-none-hint") : t("shares-none-no-datasets")}</p>
      <div class="empty-actions">
        <Button variant="primary" size="lg" icon="plus" disabled={!permissionsReady} onclick={openCreate}>
          {t("shares-new")}
        </Button>
        {#if openPools}
          <Button size="lg" onclick={openPools}>{t("ui-shares-open-pools")}</Button>
        {/if}
      </div>
      {#if shareable.length > 0}
        <div class="ready-list">
          <span>{t("ui-shares-ready-to-share")}</span>
          {#each shareable.slice(0, 4) as ds (ds.value)}
            <span class="ready-pill"><Icon name="folder" size={12} /> {ds.label}</span>
          {/each}
        </div>
      {/if}
    </div>{/if}
  </div>
{:else}
  <SplitView label={t("shares-title")} open={mobileInspector} width="372px">
    {#snippet list()}
      <div class="list-head">
        <div class="list-title-row">
          <h1>{t("shares-title")}</h1>
          <Button variant="primary" icon="plus" disabled={!permissionsReady} onclick={openCreate}>
            {t("shares-new")}
          </Button>
        </div>

        <div class="multichannel"><Button variant="ghost" onclick={()=>smbOpen=true}>{t("ui-shares-smb-multichannel")} {t(storage.multichannel?"boot-on":"boot-off")}</Button></div>
        <SearchField bind:value={query} placeholder={t("ui-shares-filter-shares")} />

        <div class="filters" role="group" aria-label={t("ui-shares-filter-shares-by-type")}>
          <button type="button" class="pill" class:active={filter === "all"} aria-pressed={filter === "all"} onclick={() => (filter = "all")}>
            {t("ui-shares-all")} {storage.shares.length + folders.length}
          </button>
          {#if nfsCount > 0}
            <button type="button" class="pill" class:active={filter === "nfs"} aria-pressed={filter === "nfs"} onclick={() => (filter = "nfs")}>
              {t("share-nfs-badge")} · {nfsCount}
            </button>
          {/if}
          {#if tmCount > 0}
            <button type="button" class="pill" class:active={filter === "timeMachine"} aria-pressed={filter === "timeMachine"} onclick={() => (filter = "timeMachine")}>
              {t("share-tm-badge")} · {tmCount}
            </button>
          {/if}
          {#if attentionCount > 0}
            <button type="button" class="pill warn" class:active={filter === "attention"} aria-pressed={filter === "attention"} onclick={() => (filter = "attention")}>
              {t("ui-shares-attention")} {attentionCount}
            </button>
          {/if}
        </div>

        {@render smartUnknown()}
        {#if smart && openPools}
          <button type="button" class="smart-link" onclick={openPools}>
            <Icon name="folder" size={15} />
            <span>{t("ui-shares-smart-folder-sharing-in-pools")}</span>
            <Icon name="chevron-right" size={14} />
          </button>
        {/if}
      </div>

      <div class="items" role="listbox" aria-label={t("shares-title")}>
        {#if visibleShares.length === 0 && visibleFolders.length === 0}
          <div class="no-matches">{t("ui-shares-no-shares-match-your-filter")}</div>
        {:else}
          {#each visibleShares as share, i (share.name)}
            {@const isSel = !folder && selected?.name === share.name}
            {@const pool = sharePool(share, storage)}
            {@const isLocked = !!pool && isPoolLocked(pool)}
            {@const isDown = sharePoolDown(share, storage)}
            {@const used = shareUsedBytes(share, storage)}
            {@const stack = stackedAccessUsers(share, accounts, 3)}
            <button
              type="button"
              role="option"
              aria-selected={isSel}
              class="item"
              class:selected={isSel}
              class:locked={isLocked}
              onclick={() => selectShare(share)}
              onkeydown={(e) => handleListKeydown(e, i)}
            >
              <span class="item-icon" class:locked={isLocked}>
                <Icon name={isLocked ? "lock" : share.readOnly ? "folder-lock" : "share-2"} size={16} />
              </span>

              <span class="item-body">
                <span class="item-name">{share.name}</span>
                <span class="item-sub">
                  <span
                    class="status-dot"
                    class:locked={isLocked}
                    class:down={isDown}
                    class:readonly={share.readOnly && !isLocked && !isDown}
                    class:online={!isLocked && !isDown && !share.readOnly}
                    aria-hidden="true"
                  ></span>
                  <span class="item-sub-text">{rowSubtitle(share)}</span>
                </span>
              </span>

              <span class="item-meta">
                {#if used !== null}
                  <span class="item-size">{bytes(used)}</span>
                {/if}
                {#if stack.total > 0 || share.guest}
                  <span
                    class="avatar-stack"
                    role="img"
                    aria-label={share.guest ? t("ui-shares-anyone-arg1-arg2", {arg1: String(share.guest), arg2: String(stack.label)}) : stack.label}
                  >
                    {#each stack.visible as entry (entry.name)}
                      <span class="stack-item">
                        <UserAvatar name={entry.name} src={entry.avatarUrl} size={20} />
                      </span>
                    {/each}
                    {#if stack.overflow > 0}
                      <span class="stack-more" aria-hidden="true">+{stack.overflow}</span>
                    {/if}
                  </span>
                {/if}
              </span>
            </button>
          {/each}
          {#each visibleFolders as item (item.id)}
            <button
              type="button"
              role="option"
              aria-selected={folder?.id === item.id}
              class="item"
              class:selected={folder?.id === item.id}
              onclick={() => switchTo(() => { selectedFolder = item.id; mobileInspector = true; })}
            >
              <span class="item-icon"><Icon name="folder" size={16} /></span>
              <span class="item-body">
                <span class="item-name">{item.name}</span>
                <span class="item-sub"><span class="item-sub-text">{t("smart-share-folder", { folder: item.folder, pool: item.pool })}</span></span>
              </span>
            </button>
          {/each}
        {/if}
      </div>
    {/snippet}

    {#if folder}
      {@const poolId = poolIds.get(folder.pool)}
      <section class="inspector" aria-label={folder.name}>
        <button type="button" class="mobile-back" onclick={() => (mobileInspector = false)}>
          <Icon name="chevron-left" size={16} />
          <span>{t("shares-title")}</span>
        </button>
        <header class="insp-head">
          <div class="insp-title-block">
            <div class="insp-title-row"><h2>{folder.name}</h2></div>
            <p class="insp-meta">{t("smart-share-folder", { folder: folder.folder, pool: folder.pool })}</p>
          </div>
          {#if openPools}<Button onclick={manageFolder && poolId ? () => manageFolder?.(poolId, folder.id) : openPools}>{t("smart-share-manage")}</Button>{/if}
        </header>
        {#if folder.name !== folder.folder}<p class="muted">{t("smart-share-renamed", { folder: folder.folder })}</p>{/if}
        <div class="card connect-card">
          <Connect {server} share={folder.name} />
        </div>
        <Section title={t("share-access")}>
          {#each folder.people as person (person.user)}
            <Row title={person.user} subtitle={levelName(person.level)} />
          {/each}
        </Section>
      </section>
    {:else if selected}
      <section data-form class="inspector" inert={!permissionsReady} aria-label={t("share-edit", { name: selected.name })}>
        <button type="button" class="mobile-back" onclick={() => (mobileInspector = false)}>
          <Icon name="chevron-left" size={16} />
          <span>{t("shares-title")}</span>
        </button>

        <header class="insp-head">
          <div class="insp-title-block">
            <div class="insp-title-row">
              <h2>{selected.name}</h2>
              {#if selectedPool && isPoolLocked(selectedPool)}
                <Badge tone="warning">{t("ui-shares-locked")}</Badge>
              {:else if selectedDown}
                <Badge tone="error">{t("health-pool-unavailable")}</Badge>
              {:else if selected.readOnly}
                <Badge>{t("share-read-only")}</Badge>
              {:else}
                <Badge tone="success">{t("ui-shares-online")}</Badge>
              {/if}
              {#if selected.guest}
                <Badge tone="warning">{t("share-public")}</Badge>
              {/if}
              {#if selectedPool?.encrypted && !isPoolLocked(selectedPool)}
                <Badge>{t("ui-shares-encrypted")}</Badge>
              {/if}
            </div>
            <p class="insp-meta">
              <span>{selected.source}</span>
              {#if selectedUsed !== null}
                <span>·</span>
                <span>{bytes(selectedUsed)}</span>
              {/if}
              <span>·</span>
              <span class="mono-path">{selected.path}</span>
            </p>
          </div>
          {#if !selected.readOnly}
            <Button
              variant="destructive"
              icon="trash-2"
              onclick={() => {
                removing = selected;
                removeOpen = true;
              }}
            >
              {t("share-remove")}
            </Button>
          {/if}
        </header>

        {#if selectedPool && isPoolLocked(selectedPool)}
          <div class="callout warning" role="status">
            <Icon name="lock" size={16} />
            <div class="callout-body">
              <strong>{t("ui-custom-apps-pool")} {selectedPool.name} {t("ui-shares-is-locked")}</strong>
              <span>{t("ui-shares-this-share-stays-offline-until-the")}</span>
            </div>
            {#if openPools}
              <Button onclick={openPools}>{t("ui-shares-open-pools")}</Button>
            {/if}
          </div>
        {/if}

        {#if selectedDown && selectedPool}
          <div class="callout warning" role="status">
            <Icon name="triangle-alert" size={16} />
            <div class="callout-body">
              <strong>{t("shares-pool-down", { pool: selectedPool.name })}</strong>
            </div>
            {#if openPools}
              <Button onclick={openPools}>{t("ui-shares-open-pools")}</Button>
            {/if}
          </div>
        {/if}

        <div class="card connect-card">
          <Connect {server} share={selected.name} guest={!!selected.guest} timeMachine={!!selected.timeMachine} />
        </div>

        <div class="card">
          <div class="card-head">
            <h3>{t("share-access")}</h3>
          </div>

          <ShareAccessForm bind:draft share={selected} {accounts} groups={storage.groups} saved={!dirty} />
        </div>

        {#if !selected.readOnly}
          <div class="toggles-grid">
            <div class="card toggle-card">
              <div class="toggle-top">
                <h3>{t("share-previous-versions")}</h3>
                <Switch label={t("share-previous-versions")} bind:checked={draft.previousVersions} />
              </div>
              <p class="muted">{t("share-previous-help")}</p>
              <TextField label={t("ops-recycle")} bind:value={draft.recycleDays} hint={t("ops-recycle-help")} />
            </div>

            <div class="card toggle-card">
              <div class="toggle-top">
                <h3>{t("share-tm")}</h3>
                <Switch label={t("share-tm")} bind:checked={draft.tmOn} />
              </div>
              <p class="muted">{t("share-tm-hint")}</p>
              {#if draft.tmOn}
                {#if !draftHasWriter}
                  <p class="error-text" role="alert">{t(draft.visibility === "public" ? "share-tm-public" : "share-tm-no-writer")}</p>
                {/if}
                <TextField
                  label={t("share-tm-limit")}
                  bind:value={draft.tmLimit}
                  hint={t("share-tm-limit-hint")}
                  error={!draftTmLimitOk ? t("share-tm-limit-invalid") : undefined}
                />
              {/if}
            </div>
          </div>

          <div class="card">
            <div class="toggle-top">
              <h3>{t("share-nfs")}</h3>
              <Switch label={t("share-nfs")} bind:checked={draft.nfsOn} />
            </div>
            {#if draft.nfsOn}
              <p class="callout warning">
                <Icon name="triangle-alert" size={16} />
                <span>{t("share-nfs-warning")}</span>
              </p>
              {#if nfsConflict(draft)}<p class="error-text" role="alert">{t("share-nfs-conflict")}</p>{/if}
              <div class="nfs-fields">
                <TextField
                  label={t("share-nfs-clients")}
                  bind:value={draft.nfsClients}
                  hint={t("share-nfs-clients-hint")}
                  error={draft.nfsClients && !draftClientsOk ? t("share-nfs-clients-invalid") : undefined}
                />
                <div class="nfs-ro">
                  <span>{t("share-nfs-read-only")}</span>
                  <Switch label={t("share-nfs-read-only")} bind:checked={draft.nfsReadOnly} />
                </div>
              </div>
            {/if}
          </div>
        {/if}

        <div class="sticky-bar" class:dirty aria-live="polite">
          <span class="sticky-text">
            {#if dirty}
              {t("ui-shares-unsaved-changes-for")} <strong>{selected.name}</strong>
            {:else}
              {t("ui-shares-all-changes-saved-for")} <strong>{selected.name}</strong>
            {/if}
          </span>
          <div class="sticky-actions">
            <Button disabled={!dirty} onclick={() => syncDraft(selected)}>{t("ui-shares-reset")}</Button>
            <Button variant="primary" disabled={!permissionsReady || !dirty} invalid={!draftRequest && (draftWriterMissing ?? true)} onclick={() => (saveOpen = true)}>
              {t("share-save")}
            </Button>
          </div>
        </div>
      </section>
    {/if}
  </SplitView>
{/if}

<Question
  bind:open={() => !!discard, (v) => { if (!v) discard = null; }}
  icon="share-2"
  title={discard?.title ?? ""}
  text={discard?.text ?? ""}
  confirm={discard?.confirm ?? ""}
  destructive
  onconfirm={() => { discard = null; syncDraft(selected); discarded(); }}
/>

<ChangeDialog
  icon="share-2"
  bind:open={saveOpen}
  title={selected ? t("share-edit", { name: selected.name }) : t("shares-title")}
  confirm={t("share-save")}
  done={t("share-saved", { name: draft.name })}
  request={() => draftRequest}
  ondone={onchanged}
/>

<ChangeDialog
  icon="share-2"
  facts={shareable.length
    ? [
        { label: t("share-dataset"), value: shareable.find((f) => f.value === createDraft.dataset)?.label ?? createDraft.dataset },
        { label: t("share-type"), value: t(`share-${createFolder ? "restricted" : createDraft.visibility}`) },
      ]
    : []}
  bind:open={createOpen}
  title={t("shares-new")}
  confirm={t("share-save")}
  done={t("share-saved", { name: createdName })}
  request={() => createRequest}
  onrefused={(e) => {
    if (e instanceof ApiFailure && e.code === "smart-folder-people") refusedFor = createPeople;
  }}
  ondone={() => {
    selectedFolder = createFolder?.id ?? null;
    if (createFolder) void loadSmart(true);
    else selectedName = createDraft.name;
    onchanged();
  }}
>
  {#snippet form()}
    {#if shareable.length === 0}
      <div class="create-form">
        <p class="muted">
          {t(datasets.length > 0 || folders.length > 0 ? "shares-all-shared" : "shares-no-folders")}
        </p>
        {#if openPools}
          <div>
            <Button variant="primary" icon="plus" onclick={() => { createOpen = false; openPools(); }}>
              {t("ui-shares-open-pools")}
            </Button>
          </div>
        {/if}
      </div>
    {:else}
    <div class="create-form">
      <div class="line">
        <span>{t("share-dataset")}</span>
        <Select label={t("share-dataset")} bind:value={createDraft.dataset} options={shareable} />
      </div>
      {#if !createFolder}
        <TextField
          label={t("share-name")}
          bind:value={createDraft.name}
          hint={t("share-name-hint")}
          error={createDraft.name && !SHARE_NAME.test(createDraft.name) ? t("name-invalid") : undefined}
        />
      {/if}

      <div class="create-section">
        <span class="legend">{t("share-access")}</span>
        {#if sharedBefore?.folder === createDraft.dataset}<ShareAgain absent={sharedBefore.absent} />{/if}
        <ShareAccessForm
          bind:draft={createDraft}
          share={null}
          {accounts}
          groups={storage.groups}
          smart={createFolder ? { canEdit: createFolder.canEdit } : undefined}
          onpassword={onchanged}
          compact
        />
        {#if createFolder && refusedFor === createPeople}
          <label><input type="checkbox" bind:checked={changeFiles} /> {t("smart-people-change")}</label>
        {/if}
      </div>

      <div class="create-section">
        <div class="line">
          <span>{t("share-previous-versions")}</span>
          <Switch label={t("share-previous-versions")} bind:checked={createDraft.previousVersions} />
        </div>
      </div>
      {#if !createFolder}<details>
        <summary>{t("net-advanced")}</summary>
        <div class="create-section">
          <TextField label={t("ops-recycle")} bind:value={createDraft.recycleDays} hint={t("ops-recycle-help")} />
          <div class="line">
            <span>{t("share-nfs")}</span>
            <Switch label={t("share-nfs")} bind:checked={createDraft.nfsOn} />
          </div>
          {#if createDraft.nfsOn}
            {#if nfsConflict(createDraft)}<p class="error-text" role="alert">{t("share-nfs-conflict")}</p>{/if}
            <TextField
              label={t("share-nfs-clients")}
              bind:value={createDraft.nfsClients}
              hint={t("share-nfs-clients-hint")}
              error={createDraft.nfsClients && !createClientsOk ? t("share-nfs-clients-invalid") : undefined}
            />
            <div class="line">
              <span>{t("share-nfs-read-only")}</span>
              <Switch label={t("share-nfs-read-only")} bind:checked={createDraft.nfsReadOnly} />
            </div>
          {/if}
        </div>
      </details>{/if}
    </div>
    {/if}
  {/snippet}
</ChangeDialog>

<ChangeDialog
  icon="share-2"
  bind:open={removeOpen}
  title={t("share-remove-title", { name: removing?.name ?? "" })}
  confirm={t("share-remove")}
  destructive
  done={t("share-removed", { name: removing?.name ?? "" })}
  request={() => (removing ? { operation: "share-remove", params: { name: removing.name } } : null)}
  ondone={() => {
    if (selectedName === removing?.name) selectedName = null;
    mobileInspector = false;
    onchanged();
  }}
/>

<ChangeDialog icon="network" bind:open={smbOpen} title="SMB Multichannel" confirm={t(storage.multichannel?"ops-off":"ops-on")} done={t("ops-done")} request={()=>({operation:"smb-options",params:{multichannel:!storage.multichannel}})} ondone={onchanged} />
<style>
  .empty-wrap {
    max-width: 920px;
    padding: var(--enz-space-6) var(--enz-space-10) var(--enz-space-15);
    display: flex;
    flex-direction: column;
    gap: var(--enz-space-9);
  }
  .empty-head {
    display: flex;
    align-items: flex-end;
    justify-content: space-between;
    gap: var(--enz-space-8);
  }
  .empty-head h1 { margin: 0; font-size: var(--enz-text-title1); font-weight: var(--enz-weight-extrabold); }
  .empty-head p { margin: var(--enz-space-2) 0 0; color: var(--enz-text-muted); }
  .empty-card {
    background: var(--enz-surface);
    border: 1px solid var(--enz-border);
    border-radius: 16px;
    padding: 44px 28px;
    display: flex;
    flex-direction: column;
    align-items: center;
    text-align: center;
    gap: var(--enz-space-5);
  }
  .empty-icon {
    width: 52px;
    height: 52px;
    border-radius: 16px;
    background: var(--enz-accent-soft);
    color: var(--enz-accent-ink-on-soft);
    display: grid;
    place-items: center;
  }
  .empty-card h2 { margin: 0; font-size: var(--enz-text-title); font-weight: var(--enz-weight-bold); }
  .empty-card p { margin: 0; color: var(--enz-text-muted); max-width: 44ch; }
  .empty-actions { display: flex; gap: var(--enz-space-4); flex-wrap: wrap; justify-content: center; }
  .ready-list {
    display: flex;
    align-items: center;
    gap: var(--enz-space-3);
    flex-wrap: wrap;
    justify-content: center;
    font-size: var(--enz-text-footnote);
    color: var(--enz-text-muted);
    margin-top: var(--enz-space-2);
  }
  .ready-pill {
    display: inline-flex;
    align-items: center;
    gap: 5px;
    padding: 3px 9px;
    border-radius: 6px;
    background: var(--enz-background);
    border: 1px solid var(--enz-border);
    font-family: var(--enz-font-mono);
    font-size: var(--enz-text-label);
    color: var(--enz-text);
  }

  .multichannel { margin-inline-start: calc(-1 * var(--enz-space-7)); }
  .list-head {
    padding: var(--enz-space-8) var(--enz-space-8) var(--enz-space-6);
    display: flex;
    flex-direction: column;
    gap: var(--enz-space-5);
    border-bottom: 1px solid var(--enz-border);
  }

  .list-title-row {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--enz-space-4);
  }

  .filters {
    display: flex;
    gap: var(--enz-space-2);
    flex-wrap: wrap;
  }
  .pill {
    border: 1px solid transparent;
    border-radius: var(--enz-radius-full);
    padding: 4px 10px;
    font: inherit;
    font-size: var(--enz-text-label);
    font-weight: var(--enz-weight-medium);
    background: var(--enz-background);
    color: var(--enz-text-muted);
    cursor: pointer;
  }
  .pill:hover { background: var(--enz-surface-hover); color: var(--enz-text); }
  .pill.active { background: var(--enz-accent-soft); color: var(--enz-accent-ink-on-soft); }
  .pill.warn { background: var(--enz-warning-soft); color: var(--enz-tone-warning-fg); }

  .smart-link {
    display: flex;
    align-items: center;
    gap: var(--enz-space-4);
    padding: 7px 10px;
    border: 1px solid var(--enz-border);
    border-radius: var(--enz-radius-lg);
    background: var(--enz-background);
    color: var(--enz-text-muted);
    font: inherit;
    font-size: var(--enz-text-footnote);
    cursor: pointer;
    text-align: start;
  }
  .smart-link span { flex: 1; }
  .smart-link:hover { color: var(--enz-text); background: var(--enz-surface-hover); }

  .items {
    flex: 1;
    overflow-y: auto;
    padding: var(--enz-space-4);
    display: flex;
    flex-direction: column;
    gap: 3px;
  }
  .no-matches {
    padding: var(--enz-space-10) var(--enz-space-6);
    text-align: center;
    color: var(--enz-text-muted);
    font-size: var(--enz-text-footnote);
  }

  .item {
    --stack-ring: var(--enz-surface);
    display: flex;
    align-items: center;
    gap: var(--enz-space-6);
    width: 100%;
    padding: 10px 12px;
    border: 1px solid transparent;
    border-radius: var(--enz-radius-lg);
    background: transparent;
    color: inherit;
    font: inherit;
    text-align: start;
    cursor: pointer;
  }
  .item:hover {
    background: var(--enz-overlay-hover);
    --stack-ring: var(--enz-surface-hover);
  }
  .item.selected {
    background: var(--enz-sidebar-selected-bg);
    border-color: color-mix(in srgb, var(--enz-accent) 28%, transparent);
    --stack-ring: color-mix(in srgb, var(--enz-accent) 14%, var(--enz-surface));
  }
  .item.locked { opacity: 0.88; }

  .item-icon {
    width: 34px;
    height: 34px;
    border-radius: 9px;
    background: var(--enz-background);
    border: 1px solid var(--enz-border);
    display: grid;
    place-items: center;
    color: var(--enz-text-muted);
    flex: none;
  }
  .item.selected .item-icon {
    background: var(--enz-surface);
    color: var(--enz-accent);
    border-color: color-mix(in srgb, var(--enz-accent) 30%, transparent);
  }
  .item-icon.locked {
    background: var(--enz-warning-soft);
    color: var(--enz-tone-warning-fg);
    border-color: transparent;
  }

  .item-body {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
    gap: 3px;
  }
  .item-name {
    font-weight: var(--enz-weight-semibold);
    font-size: 13.5px;
    color: var(--enz-text);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .item-sub {
    display: flex;
    align-items: center;
    gap: 6px;
    font-size: var(--enz-text-label);
    color: var(--enz-text-muted);
    min-width: 0;
  }
  .item-sub-text {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .status-dot {
    width: 7px;
    height: 7px;
    border-radius: var(--enz-radius-full);
    flex: none;
  }
  .status-dot.online { background: var(--enz-success); }
  .status-dot.down { background: var(--enz-error); }
  .status-dot.locked { background: var(--enz-warning); }
  .status-dot.readonly { background: var(--enz-text-subtle); }

  .item-meta {
    display: flex;
    flex-direction: column;
    align-items: flex-end;
    justify-content: center;
    gap: 5px;
    flex: none;
  }
  .item-size {
    font-size: var(--enz-text-label);
    font-weight: var(--enz-weight-medium);
    color: var(--enz-text-muted);
    white-space: nowrap;
  }
  .avatar-stack {
    display: inline-flex;
    align-items: center;
  }
  .stack-item {
    display: inline-flex;
    border-radius: var(--enz-radius-full);
    box-shadow: 0 0 0 2px var(--stack-ring);
  }
  .stack-item + .stack-item {
    margin-inline-start: -6px;
  }
  .stack-more {
    display: inline-grid;
    place-items: center;
    min-width: 20px;
    height: 20px;
    padding: 0 5px;
    margin-inline-start: -5px;
    border-radius: var(--enz-radius-full);
    background: var(--enz-surface-alt);
    color: var(--enz-text-muted);
    font-size: 10px;
    font-weight: var(--enz-weight-semibold);
    box-shadow: 0 0 0 2px var(--stack-ring);
  }

  .inspector {
    flex: 1;
    min-width: 0;
    overflow-y: auto;
    padding: var(--enz-space-10) var(--enz-space-11) var(--enz-space-12);
    display: flex;
    flex-direction: column;
    gap: var(--enz-space-8);
    background: var(--enz-background);
  }

  .mobile-back {
    display: none;
    align-items: center;
    gap: var(--enz-space-2);
    align-self: flex-start;
    padding: 4px 10px 4px 4px;
    border: 0;
    border-radius: var(--enz-radius-full);
    background: transparent;
    color: var(--enz-accent);
    font: inherit;
    font-weight: var(--enz-weight-medium);
    cursor: pointer;
  }
  .mobile-back:hover { background: var(--enz-overlay-hover); }

  .insp-head {
    display: flex;
    align-items: flex-start;
    justify-content: space-between;
    gap: var(--enz-space-6);
    flex-wrap: wrap;
  }
  .insp-title-row {
    display: flex;
    align-items: center;
    gap: var(--enz-space-4);
    flex-wrap: wrap;
  }
  .insp-title-row h2 {
    margin: 0;
    font-size: var(--enz-text-large-title);
    font-weight: var(--enz-weight-extrabold);
    letter-spacing: -0.02em;
  }
  .insp-meta {
    margin: var(--enz-space-2) 0 0;
    display: flex;
    align-items: center;
    gap: var(--enz-space-3);
    flex-wrap: wrap;
    font-size: var(--enz-text-footnote);
    color: var(--enz-text-muted);
  }
  .mono-path { font-family: var(--enz-font-mono); font-size: var(--enz-text-label); }

  .card {
    background: var(--enz-surface);
    border: 1px solid var(--enz-border);
    border-radius: 14px;
    padding: var(--enz-space-8) var(--enz-space-9);
    display: flex;
    flex-direction: column;
    gap: var(--enz-space-6);
  }
  .card h3 { margin: 0; font-size: 14px; font-weight: var(--enz-weight-bold); }
  .card-head {
    display: flex;
    flex-direction: column;
    gap: 3px;
  }

  .connect-card { gap: var(--enz-space-3); padding: var(--enz-space-6) var(--enz-space-8); }
  .toggles-grid {
    display: grid;
    grid-template-columns: repeat(2, minmax(0, 1fr));
    gap: var(--enz-space-6);
  }
  .toggle-card { gap: var(--enz-space-4); }
  .toggle-top {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--enz-space-5);
  }
  .muted { margin: 0; font-size: var(--enz-text-footnote); color: var(--enz-text-muted); line-height: 1.45; }
  .error-text { margin: 0; font-size: var(--enz-text-footnote); color: var(--enz-error); }

  .nfs-fields {
    display: flex;
    flex-direction: column;
    gap: var(--enz-space-5);
  }
  .nfs-ro {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--enz-space-6);
    padding: var(--enz-space-4) var(--enz-space-6);
    border-radius: var(--enz-radius-lg);
    background: var(--enz-background);
    border: 1px solid var(--enz-border);
  }

  .callout {
    margin: 0;
    display: flex;
    align-items: flex-start;
    gap: var(--enz-space-4);
    padding: var(--enz-space-5) var(--enz-space-6);
    border-radius: var(--enz-radius-lg);
    font-size: var(--enz-text-footnote);
    line-height: 1.45;
  }
  .callout.warning {
    background: var(--enz-warning-soft);
    color: var(--enz-tone-warning-fg);
  }
  .callout-body {
    flex: 1;
    display: flex;
    flex-direction: column;
    gap: 2px;
  }

  .sticky-bar {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--enz-space-6);
    padding: var(--enz-space-6) var(--enz-space-8);
    border-radius: 12px;
    background: var(--enz-surface);
    border: 1px solid var(--enz-border);
    flex-wrap: wrap;
  }
  .sticky-bar.dirty {
    border-color: color-mix(in srgb, var(--enz-accent) 45%, var(--enz-border));
    box-shadow: var(--enz-elevation-2);
  }
  .sticky-text { font-size: var(--enz-text-footnote); color: var(--enz-text-muted); }
  .sticky-actions { display: flex; gap: var(--enz-space-4); }

  .create-form { display: flex; flex-direction: column; gap: var(--enz-space-6); color: var(--enz-text); }
  .create-form summary { cursor: pointer; color: var(--enz-text-muted); }
  .create-form details .create-section { margin-top: var(--enz-space-5); gap: var(--enz-space-6); }
  .create-section { display: flex; flex-direction: column; gap: var(--enz-space-3); }
  .line { display: flex; align-items: center; justify-content: space-between; gap: var(--enz-space-6); }
  .legend { font-size: var(--enz-text-footnote); font-weight: var(--enz-weight-medium); color: var(--enz-text-muted); }

  @media (max-width: 1080px) {
    .inspector { padding: var(--enz-space-8); }
    .toggles-grid { grid-template-columns: 1fr; }
  }

  @media (max-width: 820px) {
    .mobile-back { display: inline-flex; }
    .inspector { padding: var(--enz-space-6) var(--enz-space-6) var(--enz-space-12); }
    .empty-wrap { padding: var(--enz-space-6); }
    .empty-head { flex-direction: column; align-items: stretch; }
  }
</style>
