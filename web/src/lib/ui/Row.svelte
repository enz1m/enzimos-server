<script lang="ts">
  import type { Snippet } from "svelte";
  import Icon from "./Icon.svelte";

  let {
    title,
    subtitle,
    detail,
    icon,
    leading,
    trailing,
    aside,
    onclick,
    chevron = true,
  }: {
    title: string;
    subtitle?: string;
    /** A second line under the subtitle, in the same style. */
    detail?: string;
    icon?: string;
    /** Replaces the icon, such as an app's tile. */
    leading?: Snippet;
    trailing?: Snippet;
    /** A control of its own, outside the button of a clickable row. */
    aside?: Snippet;
    onclick?: () => void;
    /** False when clicking picks the row instead of opening something. */
    chevron?: boolean;
  } = $props();
</script>

{#snippet body()}
  {#if leading}<span class="leading custom">{@render leading()}</span>{:else if icon}<span class="leading"><Icon name={icon} size={18} /></span>{/if}
  <span class="text">
    <span class="title">{title}</span>
    {#if subtitle}<span class="subtitle">{subtitle}</span>{/if}
    {#if detail}<span class="subtitle">{detail}</span>{/if}
  </span>
  {#if trailing}<span class="trailing">{@render trailing()}</span>{/if}
{/snippet}

{#if onclick && aside}
  <div class="line">
    <button type="button" class="row action" {onclick}>
      {@render body()}
      <span class="chevron"><Icon name="chevron-right" size={16} /></span>
    </button>
    <span class="aside">{@render aside()}</span>
  </div>
{:else if onclick}
  <button type="button" class="row action" {onclick}>
    {@render body()}
    {#if chevron}<span class="chevron"><Icon name="chevron-right" size={16} /></span>{/if}
  </button>
{:else}
  <div class="row">
    {@render body()}
    {#if aside}<span class="trailing">{@render aside()}</span>{/if}
  </div>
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
  /* Buttons that do not fit beside the text go below it. */
  @media (max-width: 480px) {
    .row:not(.action):has(.trailing) { flex-wrap: wrap; }
    .row:not(.action) .text { flex-basis: 50%; }
    .row:not(.action) .trailing { max-width: 100%; margin-inline-start: auto; }
  }
  .chevron { color: var(--enz-text-subtle); }
  .leading.custom { width: auto; }
  .line { display: flex; align-items: center; gap: var(--enz-space-3); }
  .line .row { flex: 1; min-width: 0; }
  .aside { flex: none; padding-inline-end: var(--enz-space-5); }
</style>
