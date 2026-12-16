<script lang="ts">
  import type { Pool } from "../../lib/api/generated/Pool";
  import type { StorageOverview } from "../../lib/api/generated/StorageOverview";
  import { bytes, relativeTime } from "../../lib/format";
  import { t } from "../../lib/i18n";
  import ChangeDialog from "../../lib/storage/ChangeDialog.svelte";
  import { transportName } from "../../lib/storage/roles";
  import { Badge, Button, Icon, Meter, PageHeader, Row, Section, Segmented, Select, TextField } from "../../lib/ui";

  let { storage, onchanged }: { storage: StorageOverview; onchanged: () => void } = $props();

  const NAME = /^[a-z][a-z0-9_-]{0,31}$/;
  const empty = $derived(storage.disks.filter((d) => d.role.kind === "empty"));

  // New pool.
  let creating = $state(false);
  let name = $state("");
  let kind = $state("zfs");
  let layout = $state("mirror");
  let chosen = $state<string[]>([]);
  const minimum: Record<string, number> = { single: 1, mirror: 2, raidz1: 3, raidz2: 4 };
  const layouts = $derived(
    (kind === "zfs" ? ["mirror", "raidz1", "raidz2", "single"] : ["mirror", "single"]).map((value) => ({
      value,
      label: t(`layout-${value}`),
    })),
  );
  $effect(() => {
    if (!layouts.some((l) => l.value === layout)) layout = "mirror";
  });
  const disksOk = $derived(layout === "single" ? chosen.length === 1 : chosen.length >= minimum[layout]);
  function startPool() {
    name = storage.pools.length ? "" : "tank";
    kind = "zfs";
    layout = empty.length >= 2 ? "mirror" : "single";
    chosen = [];
    creating = true;
  }
  function toggle(id: string) {
    chosen = chosen.includes(id) ? chosen.filter((c) => c !== id) : [...chosen, id];
  }

  // New dataset.
  let datasetPool = $state<Pool | null>(null);
  let datasetOpen = $state(false);
  let datasetName = $state("");
  function startDataset(pool: Pool) {
    datasetPool = pool;
    datasetName = "";
    datasetOpen = true;
  }
  // Parity for an adopted array.
  let parityPool = $state<Pool | null>(null);
  let parityOpen = $state(false);
  const healthTone = (h: string) => (h === "online" ? "success" : h === "degraded" ? "warning" : "error");
</script>

<PageHeader title={t("pools-title")} description={t("pools-description")}>
  {#snippet actions()}
    <Button variant="primary" size="lg" icon="plus" disabled={empty.length === 0} onclick={startPool}>{t("pools-new")}</Button>
  {/snippet}
</PageHeader>

{#if storage.pools.length === 0}
  <Section>
    <Row icon="database" title={t("pools-none")} subtitle={empty.length ? t("pools-none-hint", { count: empty.length }) : t("pools-none-no-disks")} />
  </Section>
{/if}

{#each storage.pools as pool (pool.name)}
  <Section title={pool.name} description={t("pool-summary", { kind: t(`kind-${pool.kind}`), layout: t(`layout-${pool.layout}`), disks: pool.disks.length })}>
    <Row icon="database" title={t("pool-usage", { used: bytes(pool.usedBytes), size: bytes(pool.sizeBytes) })} subtitle={pool.path}>
      {#snippet trailing()}
        {#if pool.parity?.mode === "none" && pool.health === "online"}
          <Badge tone="warning">{t("array-unprotected")}</Badge>
        {:else}
          <Badge tone={healthTone(pool.health)}>{t(`health-pool-${pool.health}`)}</Badge>
        {/if}
      {/snippet}
    </Row>
    <div class="meter"><Meter label={pool.name} value={pool.usedBytes} max={Math.max(pool.sizeBytes, 1)} /></div>
    {#if pool.parity?.mode === "none"}
      <Row title={t("array-no-parity")} subtitle={t("array-no-parity-hint")}>
        {#snippet leading()}<span class="warn-icon"><Icon name="triangle-alert" size={18} /></span>{/snippet}
        {#snippet trailing()}
          {#if pool.parity?.disk}<Button onclick={() => { parityPool = pool; parityOpen = true; }}>{t("array-parity-setup")}</Button>{/if}
        {/snippet}
      </Row>
    {:else if pool.parity?.mode === "snapraid"}
      <Row
        icon="shield"
        title={t("array-parity-snapraid")}
        subtitle={pool.parity.lastSync ? t("array-parity-synced", { when: relativeTime(Number(pool.parity.lastSync)) }) : t("array-parity-not-synced")}
      />
    {/if}
    {#each pool.datasets as dataset (dataset.name)}
      <Row icon="folder" title={dataset.name.split("/").slice(1).join("/")} subtitle={dataset.path}>
        {#snippet trailing()}{dataset.usedBytes ? bytes(dataset.usedBytes) : ""}{/snippet}
      </Row>
    {/each}
    <div class="footer"><Button variant="ghost" icon="plus" onclick={() => startDataset(pool)}>{t("dataset-new")}</Button></div>
  </Section>
{/each}

<ChangeDialog
  bind:open={creating}
  title={t("pools-new")}
  reviewTitle={t("pool-review-title", { count: chosen.length, name })}
  confirm={t("pool-create-confirm", { count: chosen.length })}
  destructive
  done={t("pool-created", { name })}
  request={() => (NAME.test(name) && disksOk ? { operation: "pool-create", params: { kind, name, layout, disks: chosen } } : null)}
  ondone={onchanged}
>
  {#snippet form()}
    <div class="form">
      <TextField label={t("pool-name")} bind:value={name} hint={t("name-hint")} error={name && !NAME.test(name) ? t("name-invalid") : undefined} />
      <div class="line"><span>{t("pool-filesystem")}</span><Segmented label={t("pool-filesystem")} bind:value={kind} options={[{ value: "zfs", label: "ZFS" }, { value: "btrfs", label: "btrfs" }]} /></div>
      <div class="line"><span>{t("pool-layout")}</span><Select label={t("pool-layout")} bind:value={layout} options={layouts} /></div>
      <p class="hint">{t(`layout-${layout}-hint`)}</p>
      <fieldset>
        <legend>{t("pool-disks", { count: minimum[layout] })}</legend>
        {#each empty as d (d.disk.id)}
          <label class="disk">
            <input type="checkbox" checked={chosen.includes(d.disk.id)} onchange={() => toggle(d.disk.id)} />
            <span class="model">{d.disk.model || d.disk.name}</span>
            <span class="detail">{bytes(d.disk.sizeBytes)} · {transportName(d.disk.transport)} · {d.disk.serial}</span>
          </label>
        {/each}
      </fieldset>
    </div>
  {/snippet}
</ChangeDialog>

<ChangeDialog
  bind:open={datasetOpen}
  title={t("dataset-new-in", { pool: datasetPool?.name ?? "" })}
  confirm={t("dataset-create-confirm")}
  done={t("dataset-created", { name: datasetName })}
  request={() => (datasetPool && NAME.test(datasetName) ? { operation: "dataset-create", params: { pool: datasetPool.name, name: datasetName } } : null)}
  ondone={onchanged}
>
  {#snippet form()}
    <div class="form">
      <TextField label={t("dataset-name")} bind:value={datasetName} hint={t("dataset-hint")} error={datasetName && !NAME.test(datasetName) ? t("name-invalid") : undefined} />
    </div>
  {/snippet}
</ChangeDialog>

<ChangeDialog
  bind:open={parityOpen}
  title={t("array-parity-title", { name: parityPool?.name ?? "" })}
  reviewTitle={t("array-parity-review", { name: parityPool?.name ?? "" })}
  confirm={t("array-parity-confirm")}
  destructive
  done={t("array-parity-done", { name: parityPool?.name ?? "" })}
  request={() => (parityPool ? { operation: "array-parity", params: { pool: parityPool.name, mode: "snapraid" } } : null)}
  ondone={onchanged}
>
  {#snippet form()}
    <div class="form"><p class="intro">{t("array-parity-intro")}</p></div>
  {/snippet}
</ChangeDialog>

<style>
  .intro { margin: 0; color: var(--enz-text-muted); }
  .warn-icon { display: flex; justify-content: center; width: 24px; color: var(--enz-tone-warning-fg); }
  .meter { padding: 0 var(--enz-space-5) var(--enz-space-3) calc(var(--enz-space-5) * 2 + 24px); }
  .footer { display: flex; justify-content: flex-end; padding: var(--enz-space-2) var(--enz-space-5) 0 0; }
  .form { display: flex; flex-direction: column; gap: var(--enz-space-6); color: var(--enz-text); }
  .line { display: flex; align-items: center; justify-content: space-between; gap: var(--enz-space-6); }
  .hint { margin: calc(var(--enz-space-4) * -1) 0 0; font-size: var(--enz-text-footnote); color: var(--enz-text-muted); }
  fieldset { border: 0; margin: 0; padding: 0; display: flex; flex-direction: column; gap: var(--enz-space-3); }
  legend { font-size: var(--enz-text-footnote); font-weight: var(--enz-weight-medium); color: var(--enz-text-muted); margin-bottom: var(--enz-space-3); }
  .disk { display: grid; grid-template-columns: auto 1fr; column-gap: var(--enz-space-4); align-items: center; padding: var(--enz-space-3) var(--enz-space-4); border-radius: var(--enz-shape-row); background: var(--enz-surface); cursor: pointer; }
  .disk input { accent-color: var(--enz-accent); width: 16px; height: 16px; margin: 0; }
  .disk .detail { grid-column: 2; font-size: var(--enz-text-label); color: var(--enz-text-muted); }
</style>
