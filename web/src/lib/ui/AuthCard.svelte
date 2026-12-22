<script lang="ts">
  import type { Snippet } from "svelte";
  import Logo from "../brand/Logo.svelte";

  // A centred card for sign-in and setup, on the page background.
  // `dense` tightens a long form on a short screen.
  let { title, intro, dense = false, children }: { title: string; intro?: string; dense?: boolean; children: Snippet } = $props();
</script>

<div class="page" class:dense>
  <Logo height={112} />
  <div class="card">
    <h1>{title}</h1>
    {#if intro}<p>{intro}</p>{/if}
    {@render children()}
  </div>
</div>

<style>
  .page { min-height: 100vh; display: flex; flex-direction: column; align-items: center; justify-content: center; gap: var(--enz-space-10); padding: var(--enz-space-10); }
  .card {
    width: min(400px, 100%);
    display: flex;
    flex-direction: column;
    gap: var(--enz-space-8);
    padding: var(--enz-space-12) var(--enz-space-11);
    border-radius: var(--enz-shape-dialog);
    background: var(--enz-surface);
    box-shadow: var(--enz-elevation-3);
  }
  h1 { margin: 0; font-size: var(--enz-text-title); font-weight: var(--enz-weight-bold); }
  p { margin: calc(-1 * var(--enz-space-4)) 0 0; color: var(--enz-text-muted); }
  @media (max-height: 940px) and (min-width: 641px) {
    .dense { gap: var(--enz-space-6); padding-block: var(--enz-space-5); }
    .dense :global(.logo) { height: 60px !important; }
    .dense .card { gap: var(--enz-space-6); padding-block: var(--enz-space-8); }
    .dense :global(form) { gap: var(--enz-space-5); }
  }
</style>
