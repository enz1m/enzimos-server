<script lang="ts">
  import type { Snippet } from "svelte";

  // A list column beside the details of its selection. Inside an AppShell the
  // list runs to the top of the window and the toolbar floats over the details.
  // Below 820 px one of the two shows at a time. Something that can appear above
  // the view goes in an element with the class `above-split`, which puts the
  // toolbar back in its own row.
  let {
    label,
    open,
    width = "340px",
    switcher,
    list,
    children,
  }: {
    label: string;
    /** On a narrow screen, show the details instead of the list. */
    open: boolean;
    width?: string;
    /** A bar above the content that only narrow screens show. */
    switcher?: Snippet;
    list: Snippet;
    children: Snippet;
  } = $props();
</script>

<div class="split-view" class:open style:--list-width={width}>
  {#if switcher}<div class="switcher">{@render switcher()}</div>{/if}
  <aside aria-label={label}>{@render list()}</aside>
  <div class="details">{@render children()}</div>
</div>

<style>
  .split-view {
    display: grid;
    grid-template-columns: var(--list-width) minmax(0, 1fr);
    grid-template-rows: minmax(0, 1fr);
    flex: 1;
    min-height: 0;
  }
  .switcher { display: none; }
  aside {
    display: flex;
    flex-direction: column;
    min-width: 0;
    min-height: 0;
    border-inline-end: var(--enz-stroke-hairline) solid var(--enz-border);
    background: var(--enz-surface);
  }
  aside :global(h1) {
    margin: 0;
    font-size: var(--enz-text-large-title);
    font-weight: var(--enz-weight-extrabold);
    letter-spacing: -0.02em;
  }
  .details { display: grid; min-width: 0; min-height: 0; padding-top: var(--split-toolbar, 0px); }
  .details > :global(*) { min-width: 0; min-height: 0; }

  @media (max-width: 1080px) {
    .split-view { grid-template-columns: min(var(--list-width), 310px) minmax(0, 1fr); }
  }
  @media (max-width: 820px) {
    .split-view { display: flex; flex-direction: column; border-top: var(--enz-stroke-hairline) solid var(--enz-border); }
    .switcher { display: block; flex: none; }
    aside, .details { flex: 1; }
    aside { border: 0; }
    .open > aside, .split-view:not(.open) > .details { display: none; }
  }
</style>
