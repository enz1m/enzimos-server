<script lang="ts">
  import {onMount,untrack} from "svelte";
  import {api} from "../../lib/api/client";
  import {status} from "../../lib/storage/smart";
  import type { Account } from "../../lib/api/generated/Account";
  import type { Share } from "../../lib/api/generated/Share";
  import type { StorageOverview } from "../../lib/api/generated/StorageOverview";
  import { t } from "../../lib/i18n";
  import ChangeDialog from "../../lib/storage/ChangeDialog.svelte";
  import { Badge, Button, Icon, PageHeader, Row, Section, Select, Switch, TextField } from "../../lib/ui";

  let {
    storage,
    accounts,
    server,
    openPools,
    onchanged,
    open: initiallyOpen,
  }: { openPools?:()=>void; storage: StorageOverview; accounts: Account[]; server: string; onchanged: () => void; open?: string } = $props();

  let smart = $state(false);
  onMount(() => {
    if (openPools)
      void api
        .smartPools()
        .then((data) => {
          smart = status(data).supported;
        })
        .catch(() => {});
  });
  const NAME = /^[a-z][a-z0-9_-]{0,31}$/;
  const datasets = $derived(storage.pools.flatMap((p) => p.datasets.map((d) => d.name)));
  const unshared = $derived(datasets.filter((d) => !storage.shares.some((s) => s.source === d)));

  let open = $state(false);
  let editing = $state<Share | null>(null);
  let name = $state("");
  let dataset = $state("");
  let levels = $state<Record<string, string>>({});
  // What anyone on the network may do without a password.
  let anyone = $state("none");
  let previousVersions = $state(true);
  let tmOn = $state(false);
  let tmLimit = $state("");
  const tmLimitOk = $derived(tmLimit.trim() === "" || (/^\d+$/.test(tmLimit.trim()) && Number(tmLimit) >= 10));
  let nfsOn = $state(false);
  let nfsClients = $state("");
  let nfsReadOnly = $state(false);
  let removing = $state<Share | null>(null);
  // Addresses or networks, separated by spaces or commas.
  const CLIENT = /^([0-9.]+|[0-9a-fA-F:]+)(\/\d{1,3})?$/;
  const clientList = $derived(nfsClients.split(/[\s,]+/).filter(Boolean));
  const clientsOk = $derived(clientList.length > 0 && clientList.every((c) => CLIENT.test(c) && !/\/0$/.test(c)));
  let removeOpen = $state(false);

  $effect(() => {
    const share = storage.shares.find((s) => s.name === initiallyOpen);
    if (share) untrack(() => start(share));
  });
  function start(share: Share | null) {
    editing = share;
    name = share?.name ?? "";
    dataset = share?.source ?? unshared[0] ?? "";
    levels = Object.fromEntries(accounts.map((a) => [a.name, share?.access.find((x) => x.user === a.name)?.level ?? "none"]));
    anyone = share?.guest ?? "none";
    previousVersions = share?.previousVersions ?? true;
    tmOn = !!share?.timeMachine;
    tmLimit = share?.timeMachine?.maxBytes ? String(Math.round(Number(share.timeMachine.maxBytes) / 1e9)) : "";
    nfsOn = !!share?.nfs;
    nfsClients = share?.nfs?.clients.join(" ") ?? "";
    nfsReadOnly = share?.nfs?.readOnly ?? false;
    open = true;
  }
  function request() {
    if (!NAME.test(name)) return null;
    const access = Object.entries(levels)
      .filter(([, level]) => level !== "none")
      .map(([user, level]) => ({ user, level }));
    const guest = anyone === "none" ? null : anyone;
    if (editing?.readOnly) return { operation: "share-set", params: { name, access, guest } };
    if (nfsOn && !clientsOk) return null;
    if (tmOn && (!tmLimitOk || !Object.values(levels).includes("write"))) return null;
    const nfs = nfsOn ? { clients: clientList, readOnly: nfsReadOnly } : null;
    const timeMachine = tmOn ? { maxBytes: tmLimit.trim() ? Number(tmLimit) * 1e9 : null } : null;
    return dataset ? { operation: "share-set", params: { name, dataset, access, nfs, timeMachine, previousVersions, guest } } : null;
  }
  const levelOptions = (readOnly: boolean) => [
    { value: "none", label: t("access-none") },
    { value: "read", label: t("access-read") },
    ...(readOnly ? [] : [{ value: "write", label: t("access-write") }]),
  ];
  function accessSummary(share: Share) {
    const people = share.access.map((a) => t(`share-access-summary-${a.level}`, { user: a.user }));
    if (share.guest) people.unshift(t(`share-anyone-summary-${share.guest}`));
    return people.length ? people.join(", ") : t("share-nobody");
  }
</script>

<PageHeader title={t("shares-title")} description={t("shares-description", { server })}>
  {#snippet actions()}
    <Button variant="primary" size="lg" icon="plus" disabled={unshared.length === 0} onclick={() => start(null)}>{t("shares-new")}</Button>
  {/snippet}
</PageHeader>
{#if smart && openPools}
  <Section><Row title="Smart folder sharing" subtitle="Open Pools and choose a folder to manage read-only access." icon="folder" onclick={openPools}/></Section>
{/if}

<Section>
  {#if storage.shares.length === 0}
    <Row icon="share-2" title={t("shares-none")} subtitle={datasets.length ? t("shares-none-hint") : t("shares-none-no-datasets")} />
  {/if}
  {#each storage.shares as share (share.name)}
    <Row
      icon={share.readOnly ? "folder-lock" : "share-2"}
      title={share.name}
      subtitle={[`\\\\${server}\\${share.name}`, accessSummary(share), share.timeMachine ? t("share-tm-badge") : "", share.nfs ? t("share-nfs-summary", { clients: share.nfs.clients.join(", ") }) : ""].filter(Boolean).join(" · ")}
      onclick={() => start(share)}
    >
      {#snippet trailing()}
        {#if share.guest}<Badge tone="warning">{t("share-anyone-badge")}</Badge>{/if}
        {#if share.timeMachine}<Badge>{t("share-tm-badge")}</Badge>{/if}
        {#if share.nfs}<Badge>{t("share-nfs-badge")}</Badge>{/if}
        {#if share.readOnly}<Badge>{t("share-read-only")}</Badge>{/if}
      {/snippet}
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
        <div class="line">
          <span class="anyone"><Icon name="globe" size={16} />{t("share-anyone")}</span>
          <Select label={t("share-anyone")} bind:value={anyone} options={levelOptions(!!editing?.readOnly)} />
        </div>
        {#if anyone !== "none"}
          <p class="warning"><Icon name="triangle-alert" size={16} /><span>{t(anyone === "write" ? "share-anyone-warning-write" : "share-anyone-warning-read")}</span></p>
        {/if}
      </div>
      {#if !editing?.readOnly}
        <div class="nfs">
          <div class="line"><span>{t("share-previous-versions")}</span><Switch label={t("share-previous-versions")} bind:checked={previousVersions} /></div>
          <p class="muted">{t("share-previous-help")}</p>
          <div class="line"><span>{t("share-tm")}</span><Switch label={t("share-tm")} bind:checked={tmOn} /></div>
          {#if tmOn}
            <p class="hint-text">{t("share-tm-hint")}</p>
            {#if !Object.values(levels).includes("write")}<p class="error-text">{t("share-tm-no-writer")}</p>{/if}
            <TextField
              label={t("share-tm-limit")}
              bind:value={tmLimit}
              hint={t("share-tm-limit-hint")}
              error={!tmLimitOk ? t("share-tm-limit-invalid") : undefined}
            />
          {/if}
        </div>
        <div class="nfs">
          <div class="line"><span>{t("share-nfs")}</span><Switch label={t("share-nfs")} bind:checked={nfsOn} /></div>
          {#if nfsOn}
            <p class="warning"><Icon name="triangle-alert" size={16} /><span>{t("share-nfs-warning")}</span></p>
            <TextField
              label={t("share-nfs-clients")}
              bind:value={nfsClients}
              hint={t("share-nfs-clients-hint")}
              error={nfsClients && !clientsOk ? t("share-nfs-clients-invalid") : undefined}
            />
            <div class="line"><span>{t("share-nfs-read-only")}</span><Switch label={t("share-nfs-read-only")} bind:checked={nfsReadOnly} /></div>
            {#if clientsOk}
              <div class="mount">
                <span class="path">{t("share-nfs-mount")}</span>
                <code>sudo mount -t nfs4 {server}.local:{editing?.path ?? `/srv/pools/${dataset}`} /mnt/{editing?.name ?? (name || "share")}</code>
              </div>
            {/if}
          {/if}
        </div>
      {/if}
      {#if editing && !editing.readOnly}
        <div class="remove"><Button variant="destructive" icon="trash-2" onclick={() => { removing = editing; open = false; removeOpen = true; }}>{t("share-remove")}</Button></div>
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
  .anyone { display: inline-flex; align-items: center; gap: var(--enz-space-3); }
  .nfs { display: flex; flex-direction: column; gap: var(--enz-space-4); }
  .hint-text { margin: 0; font-size: var(--enz-text-footnote); color: var(--enz-text-muted); }
  .error-text { margin: 0; font-size: var(--enz-text-footnote); color: var(--enz-error); }
  .nfs + .nfs { margin-top: var(--enz-space-3); }
  .warning { margin: 0; display: flex; gap: var(--enz-space-3); align-items: flex-start; padding: var(--enz-space-4) var(--enz-space-5); border-radius: var(--enz-shape-row); background: var(--enz-warning-soft); color: var(--enz-tone-warning-fg); }
  .warning :global(.icon) { flex: none; margin-top: 2px; }
  .mount { display: flex; flex-direction: column; gap: var(--enz-space-2); }
  code { font-size: var(--enz-text-label); padding: var(--enz-space-3) var(--enz-space-4); border-radius: var(--enz-shape-row); background: var(--enz-surface); overflow-wrap: anywhere; user-select: all; }
</style>
