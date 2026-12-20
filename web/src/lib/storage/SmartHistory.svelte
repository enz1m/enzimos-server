<script lang="ts">
  import { onMount } from "svelte";
  import { api, files, type FileSnapshot } from "../api/client";
  import { t } from "../i18n";
  import { Badge, Button, Row, Section, TextField } from "../ui";
  import Files from "../../pages/Files.svelte";
  import ChangeDialog from "./ChangeDialog.svelte";
  import { status, type Folder } from "./smart";

  let { oncount }: { oncount: (count: number) => void } = $props();
  type Entry = { folder: Folder; pool: string; label: string; share: string; busy: boolean; accessible: boolean };
  let rows = $state<Entry[]>([]);
  let pending = $state<Entry>();
  let take = $state(false);
  let confirm = $state("");
  let selected = $state<{row: Entry; snapshot: FileSnapshot}>();
  let failed = $state(false);
  async function load() {
    try {
      const pools = status(await api.smartPools()).pools;
      const grants = pools.length ? await files.shares().catch(() => []) : [];
      rows = pools.flatMap(p => (p.inventory?.folders ?? []).filter(f => !f.retainedUntil).map(folder => {
        const share = "sp-" + folder.id;
        return { busy: !!p.inventory?.writersActive, pool:p.pool, folder, share, label:p.inventory?.name + " / " + folder.name, accessible:grants.some(s => s.name === share) };
      }));
      oncount(rows.length);
      failed = false;
    } catch { failed = true; }
  }
  onMount(() => { load(); });
</script>
{#if selected}
  <Button icon="arrow-left" onclick={() => selected = undefined}>{t("smart-history-back")}</Button>
  <Files initialShare={selected.row.share} initialSnapshot={selected.snapshot} />
{:else if rows.length}
  {#each rows as row (row.folder.id)}
    <Section title={row.label} description={t("snapshots-list", {count: row.folder.snapshots})}>
      <Row icon="history" title={t(row.folder.previousVersions === false ? "smart-history-no-versions" : "smart-history-versions")}
        subtitle={row.busy ? t("smart-history-busy") : row.accessible ? undefined : t("smart-history-private")}>
        {#snippet trailing()}<Button icon="camera" disabled={row.busy || row.folder.snapshots >= 256} onclick={() => { pending = row; confirm = ""; take = true; }}>{t("snapshot-take")}</Button>{/snippet}
      </Row>
      {#each [...(row.folder.history ?? [])].reverse() as snapshot (snapshot.name)}
        <Row icon="camera" title={new Date(snapshot.createdAt * 1000).toLocaleString()} subtitle={snapshot.name}>
          {#snippet trailing()}
            {#if row.accessible}<Button onclick={() => selected = {row,snapshot}}>{t("smart-history-open")}</Button>
            {:else}<Badge>{t("snapshot-manual")}</Badge>{/if}
          {/snippet}
        </Row>
      {/each}
    </Section>
  {/each}
{:else if failed}
  <Section><Row icon="triangle-alert" title={t("snapshots-unavailable")} /></Section>
{/if}
<ChangeDialog bind:open={take} title={t("snapshot-take")} confirm={t("snapshot-take-confirm")} done={t("smart-history-created")}
  request={() => pending && confirm === pending.folder.name ? {operation:"smart-folder-snapshot",params:{pool:pending.pool,folder:pending.folder.id,confirm}} : null}
  ondone={load}>
  {#snippet form()}<TextField label={t("smart-history-confirm")} hint={pending?.folder.name} bind:value={confirm} />{/snippet}
</ChangeDialog>
