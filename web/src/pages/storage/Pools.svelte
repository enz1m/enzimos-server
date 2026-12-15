<script lang="ts">
  import type { Pool } from "../../lib/api/generated/Pool";
  import type { StorageOverview } from "../../lib/api/generated/StorageOverview";
  import { bytes } from "../../lib/format";
  import { t } from "../../lib/i18n";
  import ChangeDialog from "../../lib/storage/ChangeDialog.svelte";
  import { transportName } from "../../lib/storage/roles";
  import { Badge, Button, Meter, PageHeader, Row, Section, Segmented, Select, TextField } from "../../lib/ui";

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
      {#snippet trailing()}<Badge tone={healthTone(pool.health)}>{t(`health-pool-${pool.health}`)}</Badge>{/snippet}
    </Row>
    <div class="meter"><Meter label={pool.name} value={pool.usedBytes} max={Math.max(pool.sizeBytes, 1)} /></div>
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

<style>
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
