<script lang="ts">
  import type { ImportCandidate } from "../../lib/api/generated/ImportCandidate";
  import type { StorageOverview } from "../../lib/api/generated/StorageOverview";
  import { bytes } from "../../lib/format";
  import { t } from "../../lib/i18n";
  import ChangeDialog from "../../lib/storage/ChangeDialog.svelte";
  import { roleLabel } from "../../lib/storage/roles";
  import { Badge, Button, Icon, PageHeader, Row, Section, TextField } from "../../lib/ui";

  let { storage, account, onchanged }: { storage: StorageOverview; account: string; onchanged: () => void } = $props();

  let chosen = $state<ImportCandidate | null>(null);
  let importOpen = $state(false);
  let releaseOpen = $state(false);
  let adoptOpen = $state(false);
  let adoptName = $state("");
  const NAME = /^[a-z][a-z0-9_-]{0,31}$/;
  function startAdopt(candidate: ImportCandidate) {
    chosen = candidate;
    const base = candidate.name.toLowerCase().replace(/[^a-z0-9_-]/g, "");
    adoptName = NAME.test(base) && !storage.pools.some((p) => p.name === base) ? base : "array";
    adoptOpen = true;
  }
  const disk = (id: string) => storage.disks.find((d) => d.disk.id === id);
  // Data disks reporting errors: without parity, their files are at risk.
  const unwell = $derived(
    (chosen?.disks ?? [])
      .map(disk)
      .filter((d) => d && (d.disk.health === "attention" || d.disk.health === "failing"))
      .map((d) => d!.disk.serial || d!.disk.name),
  );
</script>

<PageHeader title={t("import-title")} description={t("import-description")} />

{#if storage.imports.length === 0}
  <Section>
    <Row icon="hard-drive-download" title={t("import-none")} subtitle={t("import-none-hint")} />
  </Section>
{/if}

{#each storage.imports as candidate (candidate.id)}
  <Section
    title={t(candidate.kind === "unraidArray" ? "import-unraid-found" : "import-zfs-found", { name: candidate.name })}
    description={t("import-counts", { data: candidate.disks.length, untouched: candidate.untouchedDisks.length })}
  >
    {#each candidate.disks as id (id)}
      {@const d = disk(id)}
      {#if d}
        {@const role = roleLabel(d.role)}
        {@const unwell = d.disk.health === "attention" || d.disk.health === "failing"}
        <Row
          icon="hard-drive"
          title={d.disk.model || d.disk.name}
          subtitle={[d.disk.serial, bytes(d.disk.sizeBytes), ...(unwell ? d.disk.healthNotes : [])].filter(Boolean).join(" · ")}
        >
          {#snippet trailing()}
            {#if unwell}<Badge tone={d.disk.health === "failing" ? "error" : "warning"}>{t(`health-${d.disk.health}`)}</Badge>{/if}
            <Badge>{role.label}</Badge>
          {/snippet}
        </Row>
      {/if}
    {/each}
    {#each candidate.untouchedDisks as id (id)}
      {@const d = disk(id)}
      {#if d}
        <Row icon="lock" title={d.disk.model || d.disk.name} subtitle={`${d.disk.serial} · ${bytes(d.disk.sizeBytes)}`}>
          {#snippet trailing()}<Badge>{t("import-untouched")}</Badge>{/snippet}
        </Row>
      {/if}
    {/each}
    {#each candidate.notes as note, i (i)}
      <Row icon="info" title={t(`import-note-${note.id}`, { value: note.value })} />
    {/each}
    {#if candidate.imported}
      <Row icon="folder-lock" title={t("import-shared-as", { shares: candidate.shares.join(", ") || "–" })}>
        {#snippet trailing()}<Badge tone="success">{t("import-read-only")}</Badge>{/snippet}
      </Row>
    {/if}
    <div class="footer">
      {#if candidate.imported}
        <Button onclick={() => { chosen = candidate; releaseOpen = true; }}>{t("import-release")}</Button>
      {:else}
        {#if candidate.kind === "unraidArray"}
          <Button disabled={!candidate.importable} onclick={() => startAdopt(candidate)}>{t("import-adopt")}</Button>
        {/if}
        <Button variant="primary" icon="eye" disabled={!candidate.importable} onclick={() => { chosen = candidate; importOpen = true; }}>
          {t("import-show")}
        </Button>
      {/if}
    </div>
  </Section>
{/each}

<ChangeDialog
  bind:open={importOpen}
  title={t("import-show-title", { name: chosen?.name ?? "" })}
  reviewTitle={t("import-show-title", { name: chosen?.name ?? "" })}
  confirm={t("import-show")}
  done={t("import-shown", { name: chosen?.name ?? "" })}
  request={() => (chosen ? { operation: "import-readonly", params: { candidate: chosen.id, readers: [account] } } : null)}
  ondone={onchanged}
/>
<ChangeDialog
  bind:open={releaseOpen}
  title={t("import-release-title", { name: chosen?.name ?? "" })}
  confirm={t("import-release")}
  done={t("import-released", { name: chosen?.name ?? "" })}
  request={() => (chosen ? { operation: "import-release", params: { candidate: chosen.id } } : null)}
  ondone={onchanged}
/>

<ChangeDialog
  bind:open={adoptOpen}
  title={t("import-adopt-title", { name: chosen?.name ?? "" })}
  reviewTitle={t("import-adopt-review", { name: adoptName })}
  confirm={t("import-adopt-confirm")}
  done={t("import-adopted", { name: adoptName })}
  request={() =>
    chosen && NAME.test(adoptName)
      ? { operation: "import-adopt", params: { candidate: chosen.id, name: adoptName, access: [{ user: account, level: "write" }] } }
      : null}
  ondone={onchanged}
>
  {#snippet form()}
    <div class="form">
      <p class="intro">{t("import-adopt-intro")}</p>
      {#if unwell.length}
        <p class="warning"><Icon name="triangle-alert" size={16} /><span>{t("import-adopt-unwell", { disks: unwell.join(", "), count: unwell.length })}</span></p>
      {/if}
      <TextField label={t("pool-name")} bind:value={adoptName} hint={t("name-hint")} error={adoptName && !NAME.test(adoptName) ? t("name-invalid") : undefined} />
    </div>
  {/snippet}
</ChangeDialog>

<style>
  .form { display: flex; flex-direction: column; gap: var(--enz-space-6); color: var(--enz-text); }
  .intro { margin: 0; color: var(--enz-text-muted); }
  .warning { margin: 0; display: flex; gap: var(--enz-space-3); align-items: flex-start; padding: var(--enz-space-4) var(--enz-space-5); border-radius: var(--enz-shape-row); background: var(--enz-warning-soft); color: var(--enz-tone-warning-fg); }
  .warning :global(.icon) { flex: none; margin-top: 2px; }
  .footer { display: flex; justify-content: flex-end; gap: var(--enz-space-4); padding: var(--enz-space-3) var(--enz-space-5) 0 0; }
</style>
