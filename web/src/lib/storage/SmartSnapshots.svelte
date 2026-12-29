<script lang="ts">
  import { dateLocale, t } from "../i18n";
  import { Button } from "../ui";
  import ChangeDialog from "./ChangeDialog.svelte";
  import type { Folder } from "./smart";

  type Snapshot = NonNullable<Folder["history"]>[number];
  let { pool, folder, label, onbrowse, onchanged }: { pool: string; folder: Folder; label?: string; onbrowse?: (snapshot: string) => void; onchanged: () => void } = $props();
  let open = $state(false);
  let target = $state<Snapshot>();
  const list = $derived([...(folder.history ?? [])].sort((a, b) => b.createdAt - a.createdAt));
  const kind = (s: Snapshot) => t(s.automatic?.length ? "snapshot-automatic" : "snapshot-by-hand");
  const taken = (s: Snapshot) => new Date(s.createdAt * 1000).toLocaleString(dateLocale(), { dateStyle: "medium", timeStyle: "short" });
  const subject = (s: Snapshot) => `${label ?? folder.name} · ${taken(s)}`;
  function remove(snapshot: Snapshot) {
    target = snapshot;
    open = true;
  }
</script>

{#if folder.full}
  <p>{t("smart-full-snapshots")}</p>
  <Button target={list.length ? subject(list[list.length - 1]) : label ?? folder.name} icon="trash-2" onclick={() => remove(list[list.length - 1])}>{t("smart-full-oldest")}</Button>
{/if}
<ul>
  {#each list as snap (snap.name)}
    <li>
      <div class="info">
        <span class="kind">{kind(snap)}</span>
        <span class="taken">{taken(snap)}</span>
      </div>
      {#if onbrowse}<Button target={subject(snap)} onclick={() => onbrowse(snap.name)}>{t("smart-history-open")}</Button>{/if}
      <Button target={subject(snap)} variant="ghost" onclick={() => remove(snap)}>{t("snapshot-remove")}</Button>
    </li>
  {/each}
</ul>

<ChangeDialog
  bind:open
  title={t("snapshot-remove-title", { name: folder.name })}
  confirm={t("snapshot-remove")}
  icon="trash-2"
  facts={target
    ? [
        { label: t("snapshot-taken"), value: taken(target) },
        { label: t("snapshot-remove-type"), value: kind(target) },
      ]
    : []}
  destructive
  done={t("snapshot-removed")}
  request={() => (target ? { operation: "smart-folder-snapshot-delete", params: { pool, folder: folder.id, snapshot: target.name } } : null)}
  ondone={onchanged}
/>

<style>
  ul {
    max-height: 220px;
    margin: 0;
    padding: 0;
    overflow-y: auto;
    list-style: none;
    border: 1px solid var(--enz-border);
    border-radius: var(--enz-shape-card);
  }

  li {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 10px;
    padding: 8px 12px;
    border-bottom: 1px solid var(--enz-border);
  }

  li:last-child {
    border-bottom: 0;
  }

  .info {
    display: flex;
    flex: 1 0 max-content;
    max-width: 100%;
    flex-direction: column;
    min-width: 0;
  }

  .kind {
    font-size: var(--enz-text-body);
    font-weight: var(--enz-weight-medium);
  }

  .taken {
    font-size: var(--enz-text-label);
    color: var(--enz-text-muted);
  }
</style>
