<script lang="ts">
  // The chosen file, or what several chosen ones have in common.
  import type { files as liveFiles } from "../api/client";
  import { bytes } from "../format";
  import { t } from "../i18n";
  import FileActions from "./FileActions.svelte";
  import FilePreview from "./FilePreview.svelte";
  import type { Action, Item } from "./items";

  type Props = {
    api: Pick<typeof liveFiles, "url">;
    items: Item[];
    actions: Action[];
    snapshot?: string;
    /** Actions that need one folder are missing. */
    mixed?: boolean;
    where: (item: Item) => string;
    changed: (item: Item) => string;
    note?: (item: Item) => string;
  };
  let { api, items, actions, snapshot, mixed = false, where, changed, note }: Props = $props();

  const one = $derived(items.length === 1 ? items[0] : undefined);
  const files = $derived(items.filter((item) => item.kind !== "folder"));
  const facts = $derived(
    one
      ? [
          ...(one.kind === "folder" ? [] : [[t("files-size"), bytes(one.size)]]),
          [t("files-changed"), changed(one)],
          [t("files-location"), where(one)],
        ]
      : [
          ...(files.length < items.length ? [[t("files-folders"), (items.length - files.length).toLocaleString()]] : []),
          ...(files.length ? [[t("files-title"), files.length.toLocaleString()], [t("files-size"), bytes(files.reduce((sum, item) => sum + item.size, 0))]] : []),
        ],
  );
</script>

{#if one}<FilePreview {api} item={one} {snapshot} small />{/if}
<h2>{one ? one.name : t("files-selected", { count: items.length })}</h2>
<dl>
  {#each facts as [label, value] (label)}<div><dt>{label}</dt><dd>{value}</dd></div>{/each}
</dl>
{#if one && note}<p>{note(one)}</p>{/if}
<div class="actions"><FileActions {actions} /></div>
{#if mixed}<p>{t("files-mixed")}</p>{/if}

<style>
  h2 { margin: 0; font-size: var(--enz-text-section); font-weight: var(--enz-weight-semibold); overflow-wrap: anywhere; }
  dl { display: flex; flex-direction: column; gap: var(--enz-space-3); margin: 0; }
  dl div { display: flex; justify-content: space-between; gap: var(--enz-space-6); }
  dt { flex: none; color: var(--enz-text-muted); }
  dd { min-width: 0; margin: 0; text-align: end; overflow-wrap: anywhere; }
  p { margin: 0; color: var(--enz-text-muted); font-size: var(--enz-text-footnote); }
  .actions { display: flex; flex-direction: column; margin: 0 calc(-1 * var(--enz-space-5)); }
  .actions::before { content: ""; margin: 0 var(--enz-space-5) var(--enz-space-4); border-top: var(--enz-stroke-hairline) solid var(--enz-border); }
</style>
