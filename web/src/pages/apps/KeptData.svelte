<script lang="ts">
  // Data of custom apps that were removed, and the way to delete it for good.
  import { describe } from "../../lib/errors";
  import { t } from "../../lib/i18n";
  import { homeLabel, type Home } from "../../lib/storage/WorkloadHomes.svelte";
  import { Button, Dialog, IconButton, Question } from "../../lib/ui";
  import { keptDetails, keptName, send, type Kept } from "./custom";

  let { open = $bindable(false), homes, onchanged }: { open?: boolean; homes: Home[]; onchanged: () => void } = $props();

  let rows = $state<Kept[]>();
  let failed = $state("");
  let asked = $state.raw<Kept>();
  let busy = $state(false);
  let error = $state("");

  const where = (row: Kept) => [homeLabel(homes, row.pool), keptDetails(row)].filter(Boolean).join(" · ");

  async function load() {
    failed = "";
    try {
      rows = (await send<{ kept: Kept[] }>("kept")).kept;
    } catch (e) {
      failed = describe(e);
    }
  }
  $effect(() => {
    if (open) void load();
  });

  async function remove() {
    if (!asked || busy) return;
    busy = true;
    error = "";
    try {
      await send("kept-delete", { id: asked.id, removed: asked.removed });
      asked = undefined;
      await load();
      if (!rows?.length) open = false;
      onchanged();
    } catch (e) {
      error = describe(e);
    } finally {
      busy = false;
    }
  }
</script>

<Dialog bind:open wide title={t("custom-kept-title")}>
  <div class="kept">
    <p>{t("custom-kept-text")}</p>
    {#if failed}<p class="error" role="alert">{failed}</p>{/if}
    {#if rows?.length}
      <ul>
        {#each rows as row (row.id)}
          <li>
            <span>
              <strong>{keptName(row)}</strong>
              <span class="hint">{where(row)}</span>
              {#if row.folders.length}<span class="hint">{t("custom-kept-folders", { folders: row.folders.map((f) => f.name).join(", ") })}</span>{/if}
            </span>
            <IconButton icon="trash-2" label={t("custom-kept-delete-title", { name: keptName(row) })} onclick={() => { error = ""; asked = row; }} />
          </li>
        {/each}
      </ul>
    {:else if rows && !failed}
      <p>{t("custom-kept-none")}</p>
    {/if}
  </div>
  {#snippet actions()}
    <Button onclick={() => (open = false)}>{t("close")}</Button>
  {/snippet}
</Dialog>

{#if asked}
  <Question
    bind:open={() => true, (open) => { if (!open) asked = undefined; }}
    icon="trash-2"
    title={t("custom-kept-delete-title", { name: keptName(asked) })}
    text={t("custom-kept-delete-text", { folders: asked.folders.map((f) => f.name).join(", ") })}
    confirm={t("custom-kept-delete-button")}
    destructive
    {busy}
    {error}
    onconfirm={remove}
  >
    <p><strong>{where(asked)}</strong></p>
  </Question>
{/if}

<style>
  .kept { display: flex; flex-direction: column; gap: var(--enz-space-6); }
  p { margin: 0; color: var(--enz-text-muted); line-height: 1.45; }
  .error { color: var(--enz-error); }
  ul { margin: 0; padding: 0; list-style: none; border: var(--enz-stroke-hairline) solid var(--enz-border); border-radius: var(--enz-shape-card); background: var(--enz-surface); }
  li { display: flex; align-items: center; justify-content: space-between; gap: var(--enz-space-6); padding: var(--enz-space-5) var(--enz-space-6); }
  li + li { border-top: var(--enz-stroke-hairline) solid var(--enz-border); }
  li > span { display: flex; flex-direction: column; gap: 2px; min-width: 0; overflow-wrap: anywhere; }
  strong { font-weight: var(--enz-weight-medium); }
  .hint { font-size: var(--enz-text-footnote); color: var(--enz-text-muted); line-height: 1.4; }
</style>
