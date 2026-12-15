<script lang="ts">
  import type { Snippet } from "svelte";
  import Icon from "./Icon.svelte";

  let {
    title,
    subtitle,
    icon,
    trailing,
    onclick,
  }: { title: string; subtitle?: string; icon?: string; trailing?: Snippet; onclick?: () => void } = $props();
</script>

{#snippet body()}
  {#if icon}<span class="leading"><Icon name={icon} size={18} /></span>{/if}
  <span class="text">
    <span class="title">{title}</span>
    {#if subtitle}<span class="subtitle">{subtitle}</span>{/if}
  </span>
  {#if trailing}<span class="trailing">{@render trailing()}</span>{/if}
{/snippet}

{#if onclick}
  <button type="button" class="row action" {onclick}>
    {@render body()}
    <span class="chevron"><Icon name="chevron-right" size={16} /></span>
  </button>
{:else}
  <div class="row">{@render body()}</div>
{/if}

<style>
  .row {
    display: flex;
    align-items: center;
    gap: var(--enz-space-5);
    min-height: 36px;
    padding: var(--enz-space-2) var(--enz-space-5);
    width: 100%;
    border: 0;
    background: none;
    color: inherit;
    font: inherit;
    text-align: start;
  }
  .row:has(.subtitle) { min-height: 46px; }
  .action { cursor: pointer; border-radius: var(--enz-shape-row); }
  .action:hover { background: var(--enz-overlay-hover); }
  .action:active { background: var(--enz-overlay-pressed); }
  .leading { color: var(--enz-text); display: grid; place-items: center; width: 24px; }
  .text { flex: 1; display: flex; flex-direction: column; gap: var(--enz-space-1); min-width: 0; }
  .title { font-size: var(--enz-text-body); overflow-wrap: anywhere; }
  .subtitle { font-size: var(--enz-text-label); color: var(--enz-text-muted); overflow-wrap: anywhere; }
  .trailing {
    display: flex;
    flex-wrap: wrap;
    justify-content: flex-end;
    align-items: center;
    gap: var(--enz-space-2) var(--enz-space-4);
    max-width: 55%;
    color: var(--enz-text-muted);
  }
  .chevron { color: var(--enz-text-subtle); }
</style>
