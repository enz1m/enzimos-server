<script lang="ts">
  import { onMount, untrack } from "svelte";
  import { api } from "../lib/api/client";
  import type { Account } from "../lib/api/generated/Account";
  import type { Share } from "../lib/api/generated/Share";
  import type { ShareGroup } from "../lib/api/generated/ShareGroup";
  import { describe } from "../lib/errors";
  import { t } from "../lib/i18n";
  import AccountAccess from "../lib/account/AccountAccess.svelte";
  import GroupDetails from "../lib/account/GroupDetails.svelte";
  import GroupMembers from "../lib/account/GroupMembers.svelte";
  import TwoStepOff from "../lib/account/TwoStepOff.svelte";
  import OwnAccount from "../lib/account/OwnAccount.svelte";
  import {
    USER_NAME,
    buildMembershipUpdate,
    buildUserShareUpdate,
    filterAccounts,
    groupNameError,
    groupNameValid,
    sortAccounts,
    userNeedsSetup,
    userShares,
    type UserFilter,
  } from "../lib/account/users";
  import { describeAccess, levelName, ownOptions } from "../lib/storage/accessText";
  import ChangeDialog from "../lib/storage/ChangeDialog.svelte";
  import SharePassword from "../lib/storage/SharePassword.svelte";
  import { accountAvatarUrl, ownLevel, smartShares, type SmartShare } from "../lib/storage/shares";
  import { status } from "../lib/storage/smart";
  import {
    Badge,
    Button,
    Dialog,
    Icon,
    PageHeader,
    Row,
    SearchField,
    Segmented,
    SplitView,
    TextField,
    UserAvatar,
    showToast,
  } from "../lib/ui";

  let {
    account,
    admin,
    accounts = [],
    shares = [],
    groups = [],
    storageError = "",
    onretrystorage,
    onchanged,
    permissionsReady = true,
    open: initiallyOpen,
    preview,
  }: {
    account: Account;
    admin: boolean;
    accounts?: Account[];
    shares?: Share[];
    groups?: ShareGroup[];
    storageError?: string;
    onretrystorage?: () => void;
    onchanged: () => void;
    permissionsReady?: boolean;
    open?: string;
    preview?: "generated" | "change" | "off";
  } = $props();

  const me = $derived(account.name);

  let folders = $state<SmartShare[]>([]);
  onMount(() => {
    if (admin) void api.smartPools().then((data) => (folders = smartShares(status(data).pools))).catch(() => {});
  });
  const levelIn = (folder: SmartShare, user: string) => folder.people.find((p) => p.user === user)?.level ?? "none";

  let query = $state("");
  let filter = $state<UserFilter>("all");
  let selectedName = $state<string | null>(null);
  let mobileInspector = $state(false);

  const ordered = $derived(sortAccounts(accounts, me));
  const adminCount = $derived(ordered.filter((a) => a.role === "admin").length);
  const setupCount = $derived(ordered.filter((a) => userNeedsSetup(a)).length);
  const visibleAccounts = $derived(filterAccounts(ordered, query, filter));
  const selected = $derived(
    ordered.find((a) => a.name === selectedName) ?? visibleAccounts[0] ?? ordered[0] ?? account,
  );

  $effect(() => {
    if (initiallyOpen && !untrack(() => selectedName) && ordered.some((a) => a.name === initiallyOpen)) {
      untrack(() => {
        selectedName = initiallyOpen;
        mobileInspector = true;
      });
    }
  });

  let view = $state("people");
  let selectedGroupId = $state<string | null>(null);
  const visibleGroups = $derived(groups.filter((g) => g.name.toLowerCase().includes(query.trim().toLowerCase())));
  const selectedGroup = $derived(groups.find((g) => g.id === selectedGroupId) ?? visibleGroups[0] ?? groups[0]);
  let groupOpen = $state(false);
  let groupName = $state("");
  let groupMembers = $state<string[]>([]);
  const newGroupError = $derived(groupNameError(groupName, accounts, groups));

  function startGroup() {
    groupName = "";
    groupMembers = [];
    groupOpen = true;
  }

  function selectGroup(group: ShareGroup) {
    selectedGroupId = group.id;
    mobileInspector = true;
  }

  let membership = $state<{ group: ShareGroup; user: string; member: boolean }>();
  let membershipOpen = $state(false);
  function changeMembership(group: ShareGroup, user: string, member: boolean) {
    membership = { group, user, member };
    membershipOpen = true;
  }

  // Dialog state (create user, change password, remove user)
  type Mode = { kind: "add" } | { kind: "password"; name: string } | { kind: "remove"; name: string };
  let mode = $state<Mode>({ kind: "add" });
  let open = $state(false);
  let name = $state("");
  let password = $state("");
  let role = $state("member");
  let error = $state("");
  let busy = $state(false);
  let endAccess = $state(false);
  let access = $state<{ devices: string[]; keys: string[]; /** `null` when the service for sandboxes doesn't answer. */ sandboxKeys: string[] | null } | null>(null);
  let accessFailed = $state(false);
  const sandboxKeys = $derived(access ? access.sandboxKeys : []);
  let resets = $state(0);

  async function loadAccess(of: string) {
    try {
      const found = await api.accountAccess(of);
      if (mode.kind === "password" && mode.name === of) access = found;
    } catch {
      accessFailed = true;
    }
  }

  function start(next: Mode) {
    mode = next;
    name = "";
    password = "";
    role = "member";
    error = "";
    endAccess = false;
    access = null;
    accessFailed = false;
    open = true;
    if (next.kind === "password") void loadAccess(next.name);
  }

  const valid = $derived(
    mode.kind === "remove" || (password.length >= 12 && (mode.kind === "password" || USER_NAME.test(name))),
  );

  async function confirm() {
    busy = true;
    error = "";
    try {
      if (mode.kind === "add") {
        await api.createAccount(name, password, role as Account["role"]);
        showToast("success", t("user-added", { name }));
        selectedName = name;
        open = false;
      } else if (mode.kind === "password") {
        await api.setAccountPassword(mode.name, password, endAccess);
        resets++;
        showToast("success", t("user-password-set", { name: mode.name }));
        open = false;
      } else if (mode.kind === "remove") {
        await api.removeAccount(mode.name);
        showToast("success", t("user-removed", { name: mode.name }));
        if (selectedName === mode.name) selectedName = null;
        mobileInspector = false;
        open = false;
      }
      onchanged();
    } catch (e) {
      error = describe(e);
    } finally {
      busy = false;
    }
  }

  const dialogTitle = $derived(
    mode.kind === "add"
      ? t("users-add")
      : mode.kind === "password"
        ? t("user-password-title", { name: mode.name })
        : t("user-remove-title", { name: mode.name }),
  );

  let pendingShare = $state<{ share: Share; user: Account; level: string } | null>(null);
  let shareSaveOpen = $state(false);

  function changeShareAccess(share: Share, user: Account, nextLevel: string) {
    if (ownLevel(share, user.name) === nextLevel) return;
    pendingShare = { share, user, level: nextLevel };
    shareSaveOpen = true;
  }

  function selectUser(user: Account) {
    selectedName = user.name;
    mobileInspector = true;
  }

  function handleListKeydown(event: KeyboardEvent, index: number, count: number, select: (index: number) => void) {
    if (count === 0) return;
    let next = -1;
    if (event.key === "ArrowDown") next = (index + 1) % count;
    else if (event.key === "ArrowUp") next = (index - 1 + count) % count;
    else if (event.key === "Home") next = 0;
    else if (event.key === "End") next = count - 1;
    if (next < 0) return;
    event.preventDefault();
    select(next);
    const list = (event.currentTarget as HTMLElement).parentElement;
    (list?.children[next] as HTMLElement | undefined)?.focus();
  }

</script>

{#if !admin}
  <PageHeader title={t("account-title")} description={t("account-description")} />
  <OwnAccount {account} {onchanged} {preview} titled={false} />
{:else}
  <SplitView label={t("users-title")} open={mobileInspector} width="368px">
    {#snippet list()}
      <div class="list-head">
        <div class="list-title-row">
          <h1>{t("users-title")}</h1>
          {#if view === "groups"}
            <Button variant="primary" icon="plus" onclick={startGroup}>{t("groups-new")}</Button>
          {:else}
            <Button variant="primary" icon="user-plus" onclick={() => start({ kind: "add" })}>
              {t("users-add")}
            </Button>
          {/if}
        </div>

        <Segmented
          label={t("users-title")}
          bind:value={() => view, (next) => {
            view = next;
            query = "";
          }}
          options={[
            { value: "people", label: t("groups-people") },
            { value: "groups", label: t("groups-title") },
          ]}
        />

        <SearchField bind:value={query} placeholder={t(view === "groups" ? "groups-filter" : "ui-users-filter-users")} />

        {#if view === "people"}
          <div class="filters" role="group" aria-label={t("ui-users-filter-users-2")}>
            <button type="button" class="pill" class:active={filter === "all"} aria-pressed={filter === "all"} onclick={() => (filter = "all")}>
              {t("ui-shares-all")} {ordered.length}
            </button>
            <button type="button" class="pill" class:active={filter === "admins"} aria-pressed={filter === "admins"} onclick={() => (filter = "admins")}>
              {t("role-admin")} · {adminCount}
            </button>
            {#if setupCount > 0}
              <button type="button" class="pill warn" class:active={filter === "needsSetup"} aria-pressed={filter === "needsSetup"} onclick={() => (filter = "needsSetup")}>
                {t("ui-users-needs-setup")} {setupCount}
              </button>
            {/if}
          </div>
        {/if}
      </div>

      {#if view === "groups"}
        <div class="items" role="listbox" aria-label={t("groups-title")}>
          {#each visibleGroups as group, i (group.id)}
            {@const used = shares.filter((s) => s.groups.some((g) => g.group === group.id)).length}
            <button
              type="button"
              role="option"
              aria-selected={selectedGroup?.id === group.id}
              class="item"
              class:selected={selectedGroup?.id === group.id}
              onclick={() => selectGroup(group)}
              onkeydown={(e) => handleListKeydown(e, i, visibleGroups.length, (n) => (selectedGroupId = visibleGroups[n].id))}
            >
              <span class="group-mark"><Icon name="users" size={17} /></span>
              <span class="item-body">
                <span class="item-name">{group.name}</span>
                <span class="item-sub">{t("groups-member-count", { count: group.members.length })}</span>
              </span>
              <span class="item-count">{t("groups-share-count", { count: used })}</span>
            </button>
          {:else}
            {#if storageError}
              <div class="no-matches" role="alert">
                <p>{t("storage-unavailable")}: {storageError}</p>
                {#if onretrystorage}<Button onclick={onretrystorage}>{t("startup-retry")}</Button>{/if}
              </div>
            {:else}
              <div class="no-matches">{t(groups.length ? "groups-no-matches" : "groups-none")}</div>
            {/if}
          {/each}
        </div>
      {:else}
        <div class="items" role="listbox" aria-label={t("users-title")}>
          {#if visibleAccounts.length === 0}
            <div class="no-matches">{t("ui-users-no-users-match-your-filter")}</div>
          {:else}
            {#each visibleAccounts as user, i (user.name)}
              {@const isSel = selected.name === user.name}
              {@const grants = userShares(user.name, shares).length + folders.filter((f) => levelIn(f, user.name) !== "none").length}
              <button
                type="button"
                role="option"
                aria-selected={isSel}
                class="item"
                class:selected={isSel}
                onclick={() => selectUser(user)}
                onkeydown={(e) => handleListKeydown(e, i, visibleAccounts.length, (n) => (selectedName = visibleAccounts[n].name))}
              >
                <UserAvatar name={user.name} src={accountAvatarUrl(user)} size={34} />

                <span class="item-body">
                  <span class="item-top">
                    <span class="item-name">{user.name}</span>
                    {#if user.name === me}
                      <span class="you-pill">{t("user-you")}</span>
                    {/if}
                  </span>
                  <span class="item-sub">{t(`role-${user.role}`)}</span>
                </span>

                <span class="item-meta">
                  <span class="item-count">{t("groups-share-count", { count: grants })}</span>
                  <span class="sec-icons" aria-label={`${user.totpEnabled ? t("ui-users-two-step-sign-in-on") : t("ui-users-two-step-sign-in-off")}, ${user.sharePassword ? t("ui-users-share-password-set") : t("ui-users-no-share-password")}`}>
                    <span class="sec-ic" class:ok={user.totpEnabled}>
                      <Icon name="shield-check" size={13} />
                    </span>
                    <span class="sec-ic" class:warn={!user.sharePassword}>
                      <Icon name="key-round" size={13} />
                    </span>
                  </span>
                </span>
              </button>
            {/each}
          {/if}
        </div>
      {/if}
    {/snippet}

    {#if view === "groups"}
      <section class="inspector" aria-label={selectedGroup?.name ?? t("groups-title")}>
        <button type="button" class="mobile-back" onclick={() => (mobileInspector = false)}>
          <Icon name="chevron-left" size={16} />
          <span>{t("groups-title")}</span>
        </button>
        {#if selectedGroup}
          <GroupDetails
            group={selectedGroup}
            accounts={ordered}
            {shares}
            {onchanged}
            ondeleted={() => {
              selectedGroupId = null;
              mobileInspector = false;
            }}
          />
        {:else}
          <div class="card">
            <h3>{t("groups-none")}</h3>
            <p>{t("groups-none-hint")}</p>
            <Button icon="plus" onclick={startGroup}>{t("groups-new")}</Button>
          </div>
        {/if}
      </section>
    {:else}
      <section class="inspector" aria-label={selected.name}>
        <button type="button" class="mobile-back" onclick={() => (mobileInspector = false)}>
          <Icon name="chevron-left" size={16} />
          <span>{t("users-title")}</span>
        </button>

        <header class="profile-head">
          <div class="profile-id">
            <UserAvatar name={selected.name} src={accountAvatarUrl(selected)} size={52} />
            <div>
              <div class="profile-title-row">
                <h2>{selected.name}</h2>
                <Badge tone={selected.role === "admin" ? "accent" : "neutral"}>{t(`role-${selected.role}`)}</Badge>
                {#if selected.totpEnabled}
                  <Badge tone="success">{t("account-totp-short")}</Badge>
                {/if}
                {#if selected.name === me}
                  <Badge>{t("user-you")}</Badge>
                {/if}
              </div>
              {#if selected.name === me || selected.sharePassword}
                <p class="profile-sub">
                  {selected.name === me ? t("account-signed-in") : t("share-password-set")}
                </p>
              {/if}
            </div>
          </div>
          {#if selected.name !== me}
            <Button variant="destructive" icon="trash-2" onclick={() => start({ kind: "remove", name: selected.name })}>
              {t("user-remove")}
            </Button>
          {/if}
        </header>

        {#if !selected.sharePassword}
          <div class="callout warning" role="status">
            <Icon name="triangle-alert" size={16} />
            <span>{selected.name === me ? t("share-password-missing-self") : t("share-password-missing", { name: selected.name })}</span>
          </div>
        {/if}

        {#key `${selected.uid128}-${resets}`}
          <div class="card">
            <AccountAccess user={selected} self={selected.name === me} {onchanged} />
          </div>
        {/key}
        {#if selected.name === me}
          <div class="own-wrap">
            <OwnAccount {account} {onchanged} {preview} titled={false} />
          </div>
        {:else}
          <div class="card">
            <h3>{t("ui-users-security-credentials")}</h3>
            <div class="rows">
              <Row icon="lock" title={t("user-sign-in-password")} subtitle={t("user-sign-in-password-hint")}>
                {#snippet trailing()}
                  <Button onclick={() => start({ kind: "password", name: selected.name })}>{t("user-change")}</Button>
                {/snippet}
              </Row>
              <Row
                icon="shield-check"
                title={t("account-totp")}
                subtitle={selected.totpEnabled ? t("account-totp-short") : undefined}
              >
                {#snippet trailing()}
                  <Badge tone={selected.totpEnabled ? "success" : "neutral"}>
                    {selected.totpEnabled ? t("ui-users-on") : t("ui-smart-pool-off")}
                  </Badge>
                  {#if selected.totpEnabled}<TwoStepOff name={selected.name} {onchanged} />{/if}
                {/snippet}
              </Row>
              <SharePassword name={selected.name} has={selected.sharePassword} self={false} showEmptySubtitle={false} {onchanged} />
            </div>
          </div>
        {/if}

        {#if groups.length > 0}
          <div class="card">
            <div class="card-head">
              <h3>{t("groups-title")}</h3>
              <span class="card-hint">{t("groups-user-hint", { name: selected.name })}</span>
            </div>
            <div class="rows">
              {#each groups as group (group.id)}
                {@const member = group.members.includes(selected.name)}
                <Row icon="users" title={group.name} subtitle={t(member ? "groups-member" : "groups-not-member")}>
                  {#snippet trailing()}
                    <Button onclick={() => changeMembership(group, selected.name, !member)}>{t(member ? "groups-remove" : "groups-add")}</Button>
                  {/snippet}
                </Row>
              {/each}
            </div>
          </div>
        {/if}

        {#if storageError}
          <div class="card" role="alert">
            <Row icon="triangle-alert" title={t("storage-unavailable")} subtitle={storageError}>
              {#snippet trailing()}
                {#if onretrystorage}<Button onclick={onretrystorage}>{t("startup-retry")}</Button>{/if}
              {/snippet}
            </Row>
          </div>
        {:else if shares.length + folders.length > 0}
          <div class="card">
            <div class="card-head">
              <h3>{t("shares-title")}</h3>
              <span class="card-hint">{t("ui-users-folder-access-for")} {selected.name}</span>
            </div>
            <div class="share-list">
              {#each shares as share (share.name)}
                {@const level = ownLevel(share, selected.name)}
                <div class="share-row">
                  <div class="share-info">
                    <Icon name={share.readOnly ? "folder-lock" : "share-2"} size={15} />
                    <div>
                      <strong>{share.name}</strong>
                      <small>{describeAccess(share.effective.find((e) => e.user === selected.name))}</small>
                    </div>
                  </div>
                  <div class="share-quick" role="group" aria-label={t("share-access-for", { user: `${selected.name} on ${share.name}` })}>
                    {#each ownOptions(share.readOnly, groups.length > 0, level, share) as opt (opt.value)}
                      <button
                        type="button"
                        class="mini-seg"
                        aria-label={opt.label + " " + share.name}
                        disabled={!permissionsReady}
                        class:active={level === opt.value}
                        aria-pressed={level === opt.value}
                        onclick={() => changeShareAccess(share, selected, opt.value)}
                      >
                        {opt.label}
                      </button>
                    {/each}
                  </div>
                </div>
              {/each}
              {#each folders as folder (folder.id)}
                <div class="share-row">
                  <div class="share-info">
                    <Icon name="folder" size={15} />
                    <div>
                      <strong>{folder.name}</strong>
                      <small>{levelName(levelIn(folder, selected.name))} · {t("smart-share-folder", { folder: folder.folder, pool: folder.pool })}</small>
                    </div>
                  </div>
                </div>
              {/each}
            </div>
            {#if folders.length > 0}<p class="card-hint">{t("ops-smart-access")}</p>{/if}
            <p class="card-hint">{groups.length ? `${t("share-own-wins")} ` : ""}{t("share-no-access-note")}</p>
          </div>
        {/if}
      </section>
    {/if}
  </SplitView>
{/if}

{#snippet person(size: number)}
  {@const known = mode.kind === "add" ? undefined : ordered.find((a) => a.name === (mode as { name: string }).name)}
  {#if known}<span class="person"><UserAvatar name={known.name} src={accountAvatarUrl(known)} {size} /></span>{/if}
{/snippet}

<Dialog submitOnEnter={mode.kind === "add"} bind:open icon="user" mark={mode.kind === "add" ? undefined : person} title={dialogTitle}>
  <div class="form">
    {#if mode.kind === "remove"}
      <p>{t("user-remove-body")}</p>
    {:else}
      {#if mode.kind === "add"}
        <TextField
          label={t("user-name")}
          need={!USER_NAME.test(name) && t("name-invalid")} bind:value={name}
          autocomplete="off"
          hint={t("name-hint")}
          error={name && !USER_NAME.test(name) ? t("name-invalid") : undefined}
        />
        <div class="line">
          <span>{t("user-role")}</span>
          <Segmented
            label={t("user-role")}
            bind:value={role}
            options={[
              { value: "member", label: t("role-member") },
              { value: "admin", label: t("role-admin") },
            ]}
          />
        </div>
      {/if}
      <TextField
        label={t("user-sign-in-password")}
        type="password"
        autocomplete="new-password"
        need={password.length < 12 && t("user-password-hint")} bind:value={password}
        hint={t("user-password-hint")}
      />
      {#if mode.kind === "password"}
        <p>{t("user-password-signs-out")}</p>
        {#if accessFailed || access?.devices.length || access?.keys.length || !sandboxKeys || sandboxKeys.length}
          <div class="lasting">
            <strong>{t("user-access-stays")}</strong>
            {#if accessFailed}<p>{t("user-access-unknown")}</p>{/if}
            {#if access?.devices.length}<p>{t("user-access-devices", { names: access.devices.join(", ") })}</p>{/if}
            {#if access?.keys.length}<p>{t("user-access-keys", { names: access.keys.join(", ") })}</p>{/if}
            {#if !sandboxKeys}<p>{t("user-access-ssh-unknown")}</p>{:else if sandboxKeys.length}<p>{t("user-access-ssh-keys", { names: sandboxKeys.join(", ") })}</p>{/if}
            <label class="check">
              <input type="checkbox" bind:checked={endAccess} />
              <span>
                {t(!sandboxKeys || sandboxKeys.length ? "user-access-end-ssh" : "user-access-end")}
                <small>{t("user-access-end-hint")}</small>
              </span>
            </label>
          </div>
        {/if}
      {/if}
    {/if}
    {#if error}<p class="error" role="alert">{error}</p>{/if}
  </div>
  {#snippet actions()}
    <Button onclick={() => (open = false)}>{t("cancel")}</Button>
    <Button variant={mode.kind === "remove" ? "destructive" : "primary"} disabled={busy} invalid={!valid} onclick={confirm}>
      {mode.kind === "add" ? t("users-add") : mode.kind === "password" ? t("user-password-save") : t("user-remove")}
    </Button>
  {/snippet}
</Dialog>

<ChangeDialog
  icon="users"
  bind:open={groupOpen}
  title={t("groups-new")}
  confirm={t("groups-save")}
  done={t("groups-saved", { name: groupName.trim() })}
  request={() => (groupNameValid(groupName) && !newGroupError ? { operation: "share-group-set", params: { name: groupName.trim(), members: groupMembers } } : null)}
  ondone={(op) => {
    selectedGroupId = (op.result as { id?: string } | null)?.id ?? null;
    onchanged();
  }}
>
  {#snippet form()}
    <div class="form">
      <TextField
        label={t("groups-name")}
        bind:value={groupName}
        autocomplete="off"
        hint={t("groups-name-hint")}
        error={newGroupError || undefined}
      />
      <GroupMembers accounts={ordered} bind:members={groupMembers} />
    </div>
  {/snippet}
</ChangeDialog>

<ChangeDialog
  icon="users"
  bind:open={membershipOpen}
  title={t("groups-edit", { name: membership?.group.name ?? "" })}
  confirm={t("groups-save")}
  done={t("groups-saved", { name: membership?.group.name ?? "" })}
  request={() => (membership ? buildMembershipUpdate(membership.group, membership.user, membership.member) : null)}
  ondone={onchanged}
/>

<ChangeDialog
  icon="share-2"
  bind:open={shareSaveOpen}
  title={pendingShare ? t("share-edit", { name: pendingShare.share.name }) : t("shares-title")}
  confirm={t("share-save")}
  done={pendingShare ? t("share-saved", { name: pendingShare.share.name }) : ""}
  request={() => (pendingShare ? buildUserShareUpdate(pendingShare.share, pendingShare.user.name, pendingShare.level, pendingShare.user.uid128) : null)}
  ondone={onchanged}
/>

<style>
  .lasting { display: grid; gap: var(--enz-space-3); }
  .lasting p { margin: 0; overflow-wrap: anywhere; }
  .check { display: flex; align-items: flex-start; gap: var(--enz-space-3); }
  .check small { display: block; color: var(--enz-text-muted); }
  .list-head {
    padding: var(--enz-space-8) var(--enz-space-8) var(--enz-space-6);
    display: flex;
    flex-direction: column;
    gap: var(--enz-space-5);
    border-bottom: 1px solid var(--enz-border);
  }
  .list-title-row { display: flex; flex-wrap: wrap; align-items: center; justify-content: space-between; gap: var(--enz-space-4); }
  .filters { display: flex; gap: var(--enz-space-2); flex-wrap: wrap; }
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

  .items { flex: 1; overflow-y: auto; padding: var(--enz-space-4); display: flex; flex-direction: column; gap: 3px; }
  .no-matches { padding: var(--enz-space-10) var(--enz-space-6); text-align: center; color: var(--enz-text-muted); font-size: var(--enz-text-footnote); }

  .item {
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
  .item:hover { background: var(--enz-overlay-hover); }
  .item.selected {
    background: var(--enz-sidebar-selected-bg);
    border-color: color-mix(in srgb, var(--enz-accent) 28%, transparent);
  }
  .group-mark {
    width: 34px;
    height: 34px;
    border-radius: var(--enz-radius-full);
    background: var(--enz-accent-soft);
    color: var(--enz-accent-ink-on-soft);
    display: grid;
    place-items: center;
    flex: none;
  }
  .item-body { flex: 1; min-width: 0; display: flex; flex-direction: column; gap: 2px; }
  .item-top { display: flex; align-items: center; gap: 6px; }
  .item-name { font-weight: var(--enz-weight-semibold); font-size: 13.5px; color: var(--enz-text); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .you-pill {
    font-size: 10px;
    font-weight: var(--enz-weight-semibold);
    padding: 1px 6px;
    border-radius: var(--enz-radius-full);
    border: 1px solid var(--enz-border);
    color: var(--enz-text-muted);
  }
  .item-sub { font-size: var(--enz-text-label); color: var(--enz-text-muted); }
  .item-meta { display: flex; flex-direction: column; align-items: flex-end; gap: 4px; flex: none; }
  .item-count { font-size: var(--enz-text-label); color: var(--enz-text-muted); }
  .sec-icons { display: inline-flex; gap: 5px; }
  .sec-ic { color: var(--enz-text-subtle); display: inline-flex; }
  .sec-ic.ok { color: var(--enz-tone-success-fg); }
  .sec-ic.warn { color: var(--enz-tone-warning-fg); }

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
  .profile-head { display: flex; align-items: center; justify-content: space-between; gap: var(--enz-space-6); flex-wrap: wrap; }
  .profile-id { display: flex; align-items: center; gap: var(--enz-space-7); }
  .profile-title-row { display: flex; align-items: center; gap: var(--enz-space-4); flex-wrap: wrap; }
  .profile-title-row h2 { margin: 0; font-size: var(--enz-text-large-title); font-weight: var(--enz-weight-extrabold); letter-spacing: -0.02em; }
  .profile-sub { margin: var(--enz-space-1) 0 0; font-size: var(--enz-text-footnote); color: var(--enz-text-muted); }

  .callout {
    display: flex;
    align-items: center;
    gap: var(--enz-space-4);
    padding: var(--enz-space-5) var(--enz-space-6);
    border-radius: var(--enz-radius-lg);
    font-size: var(--enz-text-footnote);
  }
  .callout.warning { background: var(--enz-warning-soft); color: var(--enz-tone-warning-fg); }

  .card {
    background: var(--enz-surface);
    border: 1px solid var(--enz-border);
    border-radius: 14px;
    padding: var(--enz-space-8) var(--enz-space-9);
    display: flex;
    flex-direction: column;
    gap: var(--enz-space-5);
  }
  .card h3 { margin: 0; font-size: 14px; font-weight: var(--enz-weight-bold); }
  .card-head { display: flex; align-items: baseline; justify-content: space-between; gap: var(--enz-space-4); flex-wrap: wrap; }
  .card-hint { font-size: var(--enz-text-footnote); color: var(--enz-text-muted); }
  .rows { margin: 0 calc(var(--enz-space-5) * -1); }

  .share-list { display: flex; flex-direction: column; gap: var(--enz-space-4); }
  .share-row {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--enz-space-6);
    padding-top: var(--enz-space-4);
    border-top: 1px solid color-mix(in srgb, var(--enz-border) 65%, transparent);
    flex-wrap: wrap;
  }
  .share-row:first-child { padding-top: 0; border-top: 0; }
  .share-info { display: flex; align-items: center; gap: var(--enz-space-5); }
  .share-info strong { display: block; font-size: var(--enz-text-body); }
  .share-info small { font-size: var(--enz-text-label); color: var(--enz-text-muted); }

  .share-quick {
    display: inline-flex;
    flex-wrap: wrap;
    padding: 3px;
    border-radius: 17px;
    background: var(--enz-surface-alt);
    gap: 2px;
  }
  .mini-seg {
    border: 0;
    height: 28px;
    padding: 0 12px;
    border-radius: var(--enz-radius-full);
    background: transparent;
    color: var(--enz-text-muted);
    font: inherit;
    font-size: var(--enz-text-footnote);
    font-weight: var(--enz-weight-medium);
    cursor: pointer;
    white-space: nowrap;
  }
  .mini-seg:hover { color: var(--enz-text); }
  .mini-seg.active {
    background: var(--enz-button-bg);
    color: var(--enz-text);
    box-shadow: var(--enz-elevation-1);
  }

  .form { display: flex; flex-direction: column; gap: var(--enz-space-6); color: var(--enz-text); }
  .line { display: flex; align-items: center; justify-content: space-between; gap: var(--enz-space-6); }
  p { margin: 0; color: var(--enz-text-muted); }
  .error { color: var(--enz-error); }

  @media (max-width: 1080px) {
    .inspector { padding: var(--enz-space-8); }
  }
  @media (max-width: 820px) {
    .mobile-back { display: inline-flex; }
    .inspector { padding: var(--enz-space-6) var(--enz-space-6) var(--enz-space-12); }
  }
</style>
