<script lang="ts">
  import type { Account } from "../../lib/api/generated/Account";
  import type { Share } from "../../lib/api/generated/Share";
  import type { StorageOverview } from "../../lib/api/generated/StorageOverview";
  import { t } from "../../lib/i18n";
  import ChangeDialog from "../../lib/storage/ChangeDialog.svelte";
  import { Badge, Button, PageHeader, Row, Section, Select, TextField } from "../../lib/ui";

  let { storage, accounts, server, onchanged }: { storage: StorageOverview; accounts: Account[]; server: string; onchanged: () => void } =
    $props();

  const NAME = /^[a-z][a-z0-9_-]{0,31}$/;
  const datasets = $derived(storage.pools.flatMap((p) => p.datasets.map((d) => d.name)));
  const unshared = $derived(datasets.filter((d) => !storage.shares.some((s) => s.source === d)));

  let open = $state(false);
  let editing = $state<Share | null>(null);
  let name = $state("");
  let dataset = $state("");
  let levels = $state<Record<string, string>>({});
  let removing = $state<Share | null>(null);
  let removeOpen = $state(false);

  function start(share: Share | null) {
    editing = share;
    name = share?.name ?? "";
    dataset = share?.source ?? unshared[0] ?? "";
    levels = Object.fromEntries(accounts.map((a) => [a.name, share?.access.find((x) => x.user === a.name)?.level ?? "none"]));
    open = true;
  }
  function request() {
    if (!NAME.test(name)) return null;
    const access = Object.entries(levels)
      .filter(([, level]) => level !== "none")
      .map(([user, level]) => ({ user, level }));
    if (editing?.readOnly) return { operation: "share-set", params: { name, access } };
    return dataset ? { operation: "share-set", params: { name, dataset, access } } : null;
  }
  const levelOptions = (readOnly: boolean) => [
    { value: "none", label: t("access-none") },
    { value: "read", label: t("access-read") },
    ...(readOnly ? [] : [{ value: "write", label: t("access-write") }]),
  ];
  function accessSummary(share: Share) {
    if (share.access.length === 0) return t("share-nobody");
    return share.access.map((a) => t(`share-access-summary-${a.level}`, { user: a.user })).join(", ");
  }
</script>

<PageHeader title={t("shares-title")} description={t("shares-description", { server })}>
  {#snippet actions()}
    <Button variant="primary" size="lg" icon="plus" disabled={unshared.length === 0} onclick={() => start(null)}>{t("shares-new")}</Button>
  {/snippet}
</PageHeader>

<Section>
  {#if storage.shares.length === 0}
    <Row icon="share-2" title={t("shares-none")} subtitle={datasets.length ? t("shares-none-hint") : t("shares-none-no-datasets")} />
  {/if}
  {#each storage.shares as share (share.name)}
    <Row icon={share.readOnly ? "folder-lock" : "share-2"} title={share.name} subtitle={`\\\\${server}\\${share.name} · ${accessSummary(share)}`} onclick={() => start(share)}>
      {#snippet trailing()}{#if share.readOnly}<Badge>{t("share-read-only")}</Badge>{/if}{/snippet}
    </Row>
  {/each}
</Section>

<ChangeDialog
  bind:open
  title={editing ? t("share-edit", { name: editing.name }) : t("shares-new")}
  confirm={t("share-save")}
  done={t("share-saved", { name })}
  {request}
  ondone={onchanged}
>
  {#snippet form()}
    <div class="form">
      {#if !editing}
        <TextField label={t("share-name")} bind:value={name} hint={t("share-name-hint")} error={name && !NAME.test(name) ? t("name-invalid") : undefined} />
        <div class="line">
          <span>{t("share-dataset")}</span>
          <Select label={t("share-dataset")} bind:value={dataset} options={unshared.map((d) => ({ value: d, label: d }))} />
        </div>
      {:else}
        <p class="path">{editing.path}</p>
      {/if}
      <div class="access">
        <span class="legend">{t("share-access")}</span>
        {#each accounts as account (account.name)}
          <div class="line">
            <span>{account.name}</span>
            <Select label={t("share-access-for", { user: account.name })} bind:value={levels[account.name]} options={levelOptions(!!editing?.readOnly)} />
          </div>
        {/each}
      </div>
      {#if editing && !editing.readOnly}
        <div class="remove"><Button variant="ghost" icon="trash-2" onclick={() => { removing = editing; open = false; removeOpen = true; }}>{t("share-remove")}</Button></div>
      {/if}
    </div>
  {/snippet}
</ChangeDialog>

<ChangeDialog
  bind:open={removeOpen}
  title={t("share-remove-title", { name: removing?.name ?? "" })}
  confirm={t("share-remove")}
  destructive
  done={t("share-removed", { name: removing?.name ?? "" })}
  request={() => (removing ? { operation: "share-remove", params: { name: removing.name } } : null)}
  ondone={onchanged}
/>

<style>
  .form { display: flex; flex-direction: column; gap: var(--enz-space-6); color: var(--enz-text); }
  .line { display: flex; align-items: center; justify-content: space-between; gap: var(--enz-space-6); }
  .access { display: flex; flex-direction: column; gap: var(--enz-space-2); }
  .legend { font-size: var(--enz-text-footnote); font-weight: var(--enz-weight-medium); color: var(--enz-text-muted); }
  .path { margin: 0; font-size: var(--enz-text-label); color: var(--enz-text-muted); }
  .remove { display: flex; justify-content: flex-start; }
</style>
