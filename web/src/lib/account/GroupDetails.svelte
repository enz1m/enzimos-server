<script lang="ts">
  import { untrack } from "svelte";
  import type { Account } from "../api/generated/Account";
  import type { Share } from "../api/generated/Share";
  import type { ShareGroup } from "../api/generated/ShareGroup";
  import { t } from "../i18n";
  import { groupOptions } from "../storage/accessText";
  import ChangeDialog from "../storage/ChangeDialog.svelte";
  import { groupLevel } from "../storage/shares";
  import { Button, Icon, Segmented, TextField } from "../ui";
  import GroupMembers from "./GroupMembers.svelte";
  import { buildGroupShareUpdate, groupNameValid } from "./users";

  let {
    group,
    accounts,
    shares,
    onchanged,
    ondeleted,
  }: {
    group: ShareGroup;
    accounts: Account[];
    shares: Share[];
    onchanged: () => void;
    ondeleted: () => void;
  } = $props();

  let name = $state("");
  let members = $state<string[]>([]);
  function reset() {
    name = group.name;
    members = [...group.members];
  }
  // Refreshing the page's data must not discard edits.
  const saved = $derived(JSON.stringify(group));
  $effect.pre(() => {
    void saved;
    untrack(reset);
  });

  const dirty = $derived(
    name.trim() !== group.name || [...members].sort().join() !== [...group.members].sort().join(),
  );

  let saveOpen = $state(false);
  let deleteOpen = $state(false);
  let shareOpen = $state(false);
  let pending = $state<{ share: Share; level: string }>();
</script>

<header>
  <div class="id">
    <span class="mark" aria-hidden="true"><Icon name="users" size={24} /></span>
    <div>
      <h2>{group.name}</h2>
      <p>{t("groups-member-count", { count: group.members.length })}</p>
    </div>
  </div>
  <Button variant="destructive" icon="trash-2" onclick={() => (deleteOpen = true)}>{t("groups-delete")}</Button>
</header>

<div class="card">
  <TextField
    label={t("groups-name")}
    bind:value={name}
    autocomplete="off"
    hint={t("groups-name-hint")}
    error={groupNameValid(name) ? undefined : t("groups-name-hint")}
  />
  <div class="head">
    <h3>{t("groups-members")}</h3>
    <p>{t("groups-members-hint")}</p>
  </div>
  <GroupMembers {accounts} bind:members />
  <div class="actions">
    <Button disabled={!dirty} onclick={reset}>{t("ui-shares-reset")}</Button>
    <Button variant="primary" disabled={!dirty} invalid={!groupNameValid(name)} onclick={() => (saveOpen = true)}>{t("groups-save")}</Button>
  </div>
</div>

<div class="card" data-form>
  <div class="head">
    <h3>{t("shares-title")}</h3>
    <p>{t("groups-shares-hint", { name: group.name })}</p>
  </div>
  {#each shares as share (share.name)}
    {@const level = groupLevel(share, group.id)}
    <div class="row">
      <div class="info">
        <Icon name={share.readOnly ? "folder-lock" : "share-2"} size={15} />
        <div>
          <strong>{share.name}</strong>
          <small>{share.guest ? t("share-makes-restricted") : share.source}</small>
        </div>
      </div>
      <Segmented
        target={share.name}
        label={t("share-access-for", { user: `${group.name}, ${share.name}` })}
        options={groupOptions(share.readOnly, share.guest !== null)}
        bind:value={() => level, (next) => {
          if (next === level) return;
          pending = { share, level: next };
          shareOpen = true;
        }}
      />
    </div>
  {:else}
    <p>{t("shares-none")}</p>
  {/each}
  <p>{t("groups-smart-note")}</p>
</div>

<ChangeDialog
  icon="users"
  bind:open={saveOpen}
  title={t("groups-edit", { name: group.name })}
  confirm={t("groups-save")}
  done={t("groups-saved", { name: name.trim() })}
  request={() => ({ operation: "share-group-set", params: { id: group.id, expectedGroup: group, name: name.trim(), members } })}
  ondone={onchanged}
/>
<ChangeDialog
  icon="users"
  bind:open={deleteOpen}
  title={t("groups-delete-title", { name: group.name })}
  confirm={t("groups-delete")}
  destructive
  done={t("groups-deleted", { name: group.name })}
  request={() => ({ operation: "share-group-remove", params: { id: group.id } })}
  ondone={() => {
    ondeleted();
    onchanged();
  }}
/>
<ChangeDialog
  icon="share-2"
  bind:open={shareOpen}
  title={t("share-edit", { name: pending?.share.name ?? "" })}
  confirm={t("share-save")}
  done={t("share-saved", { name: pending?.share.name ?? "" })}
  request={() => (pending ? buildGroupShareUpdate(pending.share, group.id, pending.level) : null)}
  ondone={onchanged}
/>

<style>
  header, .id, .row, .info, .actions { display: flex; align-items: center; }
  header { justify-content: space-between; gap: var(--enz-space-6); flex-wrap: wrap; }
  .id { gap: var(--enz-space-7); min-width: 0; }
  .mark {
    width: 52px;
    height: 52px;
    border-radius: var(--enz-radius-full);
    background: var(--enz-accent-soft);
    color: var(--enz-accent-ink-on-soft);
    display: grid;
    place-items: center;
    flex: none;
  }
  h2 { margin: 0; font-size: var(--enz-text-large-title); font-weight: var(--enz-weight-extrabold); letter-spacing: -0.02em; overflow-wrap: anywhere; }
  h3 { margin: 0; font-size: 14px; font-weight: var(--enz-weight-bold); }
  p { margin: 0; font-size: var(--enz-text-footnote); color: var(--enz-text-muted); line-height: 1.45; }
  .card {
    background: var(--enz-surface);
    border: 1px solid var(--enz-border);
    border-radius: 14px;
    padding: var(--enz-space-8) var(--enz-space-9);
    display: flex;
    flex-direction: column;
    gap: var(--enz-space-5);
  }
  .head { display: flex; flex-direction: column; gap: 3px; }
  .actions { justify-content: flex-end; gap: var(--enz-space-4); }
  .row {
    justify-content: space-between;
    gap: var(--enz-space-6);
    padding-top: var(--enz-space-4);
    border-top: 1px solid color-mix(in srgb, var(--enz-border) 65%, transparent);
    flex-wrap: wrap;
  }
  .head + .row { padding-top: 0; border-top: 0; }
  .info { gap: var(--enz-space-5); min-width: 0; flex: 1 1 200px; }
  .info :global(.icon) { flex: none; }
  .info strong { display: block; }
  .info small { font-size: var(--enz-text-label); color: var(--enz-text-muted); }
</style>
