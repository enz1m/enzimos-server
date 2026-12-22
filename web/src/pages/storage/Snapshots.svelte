<script lang="ts">
  import DatasetActions from "../../lib/storage/DatasetActions.svelte";
  import { api } from "../../lib/api/client";
  import type { Snapshot } from "../../lib/api/generated/Snapshot";
  import type { StorageOverview } from "../../lib/api/generated/StorageOverview";

  import { hasSchedule, snapshotKeep } from "../../lib/backups/model";
  import { t } from "../../lib/i18n";
  import ChangeDialog from "../../lib/storage/ChangeDialog.svelte";
  import SmartHistory from "../../lib/storage/SmartHistory.svelte";
  let smartCount = $state(0);
  import { Badge, Button, PageHeader, Row, Section, Select, TextField } from "../../lib/ui";

  let {
    storage,
    onchanged,
    loadSnapshots = api.snapshots, browse,
  }: { storage: StorageOverview; onchanged: () => void; browse?: (share:string,snapshot:Snapshot)=>void; loadSnapshots?: (dataset: string) => Promise<Snapshot[]> } = $props();

  const datasets = $derived(storage.pools.filter(p=>p.kind!=="array").flatMap((p) => p.datasets));
  let selected = $state("");
  $effect(() => {
    if (!datasets.some((d) => d.name === selected)) selected = datasets[0]?.name ?? "";
  });
  const dataset = $derived(datasets.find((d) => d.name === selected));
  const share = $derived(storage.shares.find(s=>s.source===selected));
  let snapshots = $state<Snapshot[]>([]);
  let loadError = $state(false);
  async function load(name: string) {
    loadError = false;
    try {
      snapshots = [];
      const rows = name ? await loadSnapshots(name) : [];
      if (name === selected) snapshots = rows;
    } catch {
      if (name !== selected) return;
      loadError = true;
    }
  }
  $effect(() => {
    load(selected);
  });

  const KINDS = ["hourly", "daily", "weekly", "monthly"] as const;
  let policyOpen = $state(false);
  let keep = $state<Record<string, string>>(snapshotKeep());
  function editPolicy() {
    keep = snapshotKeep(dataset?.snapshotPolicy);
    policyOpen = true;
  }
  const counts = $derived(Object.fromEntries(KINDS.map((k) => [k, Number(keep[k])])));
  const countsOk = $derived(KINDS.every((k) => Number.isInteger(counts[k]) && counts[k] >= 0 && counts[k] <= 1000));
  function summary() {
    const policy = dataset?.snapshotPolicy;
    const parts = KINDS.filter((k) => policy && policy[k] > 0).map((k) => t(`keep-${k}`, { count: policy![k] }));
    return parts.length ? parts.join(", ") : t("snapshots-off");
  }

  const NAME = /^[a-z][a-z0-9_-]{0,31}$/;
  let takeOpen = $state(false);
  let takeName = $state("");
</script>

<PageHeader title={t("snapshots-title")} description={t("snapshots-description")} />

<SmartHistory oncount={(count) => smartCount = count} />
{#if !dataset && !smartCount}
  <Section><Row icon="history" title={t("snapshots-no-datasets")} /></Section>
{:else if dataset}
  <Section title={t("snapshots-schedule")}>
    <Row icon="folder" title={t("snapshots-dataset")}>
      {#snippet trailing()}
        <Select label={t("snapshots-dataset")} bind:value={selected} options={datasets.map((d) => ({ value: d.name, label: d.name }))} />
      {/snippet}
    </Row>
    <Row icon="calendar-clock" title={summary()} subtitle={t("snapshots-schedule-hint")}>
      {#snippet trailing()}<Button onclick={editPolicy}>{t("snapshots-change")}</Button>{/snippet}
    </Row>
  </Section>
  <Section title={t("snapshots-list", { count: snapshots.length })}>
    {#if loadError}
      <Row icon="triangle-alert" title={t("snapshots-unavailable")} />
    {:else if snapshots.length === 0}
      <Row icon="camera" title={t("snapshots-none")} />
    {/if}
    {#each snapshots.slice(0, 50) as snapshot (snapshot.name)}
      {@const kind = snapshot.automatic ? snapshot.name.split("-")[1] : ""}
      <Row
        icon="camera"
        title={kind ? t(`snapshot-auto-${kind}`) : snapshot.name}
        subtitle={new Date(snapshot.createdAt * 1000).toLocaleString(undefined, { dateStyle: "medium", timeStyle: "short" })}
      >
        {#snippet trailing()}
          {#if share && browse}<Button onclick={()=>share && browse?.(share.name,snapshot)}>{t("ops-browse")}</Button>{/if}
          <DatasetActions dataset={selected} snapshot={snapshot.name} zfs={false} onchanged={()=>{onchanged();void load(selected)}}/>
          {#if !snapshot.automatic}<Badge tone="accent">{t("snapshot-manual")}</Badge>{/if}
        {/snippet}
      </Row>
    {/each}
    {#if snapshots.length > 50}<Row icon="info" title={t("snapshots-latest", { count: 50 })} />{/if}
    <div class="footer"><Button variant="ghost" icon="camera" onclick={() => { takeName = ""; takeOpen = true; }}>{t("snapshot-take")}</Button></div>
  </Section>
{/if}

<ChangeDialog
  bind:open={policyOpen}
  title={t("snapshots-schedule-for", { dataset: selected })}
  confirm={t("snapshots-save")}
  done={t("snapshots-saved")}
  request={() => (countsOk ? { operation: "snapshot-policy-set", params: { dataset: selected, policy: counts } } : null)}
  ondone={onchanged}
>
  {#snippet form()}
    <div class="form">
      <p class="hint">{t("snapshots-keep-hint")}</p>
      {#if !hasSchedule(dataset?.snapshotPolicy)}<p class="hint">{t("snapshots-suggested")}</p>{/if}
      <div class="grid">
        {#each KINDS as kind (kind)}
          <TextField type="number" label={t(`kind-label-${kind}`)} bind:value={keep[kind]} />
        {/each}
      </div>
    </div>
  {/snippet}
</ChangeDialog>

<ChangeDialog
  bind:open={takeOpen}
  title={t("snapshot-take")}
  confirm={t("snapshot-take-confirm")}
  done={t("snapshot-taken", { name: takeName })}
  request={() => (NAME.test(takeName) && !takeName.startsWith("auto-") ? { operation: "snapshot-create", params: { dataset: selected, name: takeName } } : null)}
  ondone={() => load(selected)}
>
  {#snippet form()}
    <TextField label={t("snapshot-name")} bind:value={takeName} hint={t("snapshot-name-hint")} />
  {/snippet}
</ChangeDialog>

<style>

  .footer { display: flex; justify-content: flex-end; padding: var(--enz-space-2) var(--enz-space-5) 0 0; }
  .form { display: flex; flex-direction: column; gap: var(--enz-space-6); }
  .hint { margin: 0; }
  .grid { display: grid; grid-template-columns: 1fr 1fr; gap: var(--enz-space-6); }
</style>
