<script lang="ts">
  import type { Account } from "../api/generated/Account";
  import type { Share } from "../api/generated/Share";
  import type { ShareGroup } from "../api/generated/ShareGroup";
  import { t } from "../i18n";
  import { Icon, Segmented, Select, UserAvatar } from "../ui";
  import { describeAccess, grantOptions, groupOptions, levelName, ownOptions } from "./accessText";
  import { accountAvatarUrl, keptAccess, type ShareDraft } from "./shares";

  let {
    draft = $bindable(),
    share,
    accounts,
    groups,
    saved = false,
    compact = false,
  }: {
    draft: ShareDraft;
    share: Share | null;
    accounts: Account[];
    groups: ShareGroup[];
    /** The draft matches the share, so the server's answer describes it. */
    saved?: boolean;
    compact?: boolean;
  } = $props();

  const readOnly = $derived(share?.readOnly ?? false);
  const kept = $derived(keptAccess(share).filter(e => draft.levels[e.user]));
  const hasChoices = $derived(
    !share?.guest && (share?.access.some(e => draft.levels[e.user]) || share?.groups.some(g => draft.groupLevels[g.group] !== "none")),
  );

  function status(account: Account): string {
    const access = saved ? describeAccess(share?.effective.find((e) => e.user === account.name)) : t(`role-${account.role}`);
    return account.sharePassword ? access : `${access} · ${t("share-password-none-short")}`;
  }
</script>

<div class="access" class:compact>
  <div class="row">
    <div class="text">
      <strong>{t("share-type")}</strong>
      <small>{t(`share-${draft.visibility}-hint`)}</small>
    </div>
    <Segmented
      label={t("share-type")}
      bind:value={draft.visibility}
      options={[
        { value: "restricted", label: t("share-restricted"), icon: "lock" },
        { value: "public", label: t("share-public"), icon: "globe" },
      ]}
    />
  </div>

  {#if draft.visibility === "public"}
    <div class="row">
      <div class="text"><strong>{t("share-public-level")}</strong></div>
      <Segmented label={t("share-public-level")} bind:value={draft.anyone} options={grantOptions(readOnly)} />
    </div>
    <p class="callout">
      <Icon name="triangle-alert" size={16} />
      <span>
        {t(draft.anyone === "write" ? "share-anyone-warning-write" : "share-anyone-warning-read")}{hasChoices ? ` ${t("share-public-clears")}` : ""}
      </span>
    </p>
    {#if kept.length}
      <p class="note">
        {t("share-public-kept", { people: kept.map((a) => `${a.user} (${levelName(a.level)})`).join(", ") })}
      </p>
    {/if}
  {:else}
    {#if groups.length}
      <h4>{t("share-groups")}</h4>
      {#each groups as group (group.id)}
        <div class="row">
          <div class="person">
            <span class="group-icon" aria-hidden="true"><Icon name="users" size={15} /></span>
            <div class="text">
              <strong>{group.name}</strong>
              {#if !compact}<small>{group.members.join(", ") || t("groups-member-count", { count: 0 })}</small>{/if}
            </div>
          </div>
          {#if compact}
            <Select label={t("share-access-for", { user: group.name })} bind:value={draft.groupLevels[group.id]} options={groupOptions(readOnly)} />
          {:else}
            <Segmented label={t("share-access-for", { user: group.name })} bind:value={draft.groupLevels[group.id]} options={groupOptions(readOnly)} />
          {/if}
        </div>
      {/each}
      <h4>{t("share-people")}</h4>
    {/if}
    {#each accounts as account (account.name)}
      {@const options = ownOptions(readOnly, groups.length > 0, draft.levels[account.name])}
      <div class="row">
        <div class="person">
          <UserAvatar name={account.name} src={accountAvatarUrl(account)} size={compact ? 22 : 28} />
          <div class="text">
            <strong>{account.name}</strong>
            {#if !compact}<small>{status(account)}</small>{/if}
          </div>
        </div>
        {#if compact}
          <Select label={t("share-access-for", { user: account.name })} bind:value={draft.levels[account.name]} {options} />
        {:else}
          <Segmented label={t("share-access-for", { user: account.name })} bind:value={draft.levels[account.name]} {options} />
        {/if}
      </div>
    {/each}
    <p class="note">{groups.length ? `${t("share-own-wins")} ` : ""}{t("share-no-access-note")}</p>
  {/if}
  {#each share?.access ?? [] as entry}
    {#if !accounts.some(a => a.name === entry.user)}
      <label class="row">
        <input type="checkbox" checked={!!draft.levels[entry.user]}
          onchange={(e) => draft.levels[entry.user] = e.currentTarget.checked ? entry.level : ""} />
        {t("share-unknown-account")} · {entry.user} · {levelName(entry.level)}
      </label>
    {/if}
  {/each}
</div>

<style>
  .access { display: flex; flex-direction: column; gap: var(--enz-space-4); }
  .row {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--enz-space-6);
    padding-top: var(--enz-space-4);
    border-top: 1px solid color-mix(in srgb, var(--enz-border) 65%, transparent);
    flex-wrap: wrap;
  }
  .row:first-child, h4 + .row { padding-top: 0; border-top: 0; }
  .compact .row { padding-top: 0; border-top: 0; }
  h4 { margin: var(--enz-space-4) 0 0; font-size: var(--enz-text-label); font-weight: var(--enz-weight-semibold); color: var(--enz-text-muted); }
  .person { display: flex; align-items: center; gap: var(--enz-space-5); min-width: 0; }
  .text { display: flex; flex-direction: column; min-width: 0; }
  .row > .text { flex: 1 1 200px; }
  .text strong { font-size: var(--enz-text-body); font-weight: var(--enz-weight-semibold); overflow-wrap: anywhere; }
  .text small { font-size: var(--enz-text-label); color: var(--enz-text-muted); overflow-wrap: anywhere; }
  .group-icon {
    width: 28px;
    height: 28px;
    border-radius: var(--enz-radius-full);
    background: var(--enz-accent-soft);
    color: var(--enz-accent-ink-on-soft);
    display: grid;
    place-items: center;
    flex: none;
  }
  .compact .group-icon { width: 22px; height: 22px; }
  .note { margin: 0; font-size: var(--enz-text-footnote); color: var(--enz-text-muted); line-height: 1.45; }
  .callout {
    margin: 0;
    display: flex;
    align-items: flex-start;
    gap: var(--enz-space-4);
    padding: var(--enz-space-5) var(--enz-space-6);
    border-radius: var(--enz-radius-lg);
    background: var(--enz-warning-soft);
    color: var(--enz-tone-warning-fg);
    font-size: var(--enz-text-footnote);
    line-height: 1.45;
  }
  .callout :global(.icon) { flex: none; margin-top: 2px; }
</style>
