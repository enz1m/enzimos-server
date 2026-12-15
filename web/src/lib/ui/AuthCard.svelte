<script lang="ts">
  import type { Snippet } from "svelte";
  import Icon from "./Icon.svelte";

  // A centred card for sign-in and setup, on the page background.
  let { title, intro, children }: { title: string; intro?: string; children: Snippet } = $props();
</script>

<div class="page">
  <div class="brand"><Icon name="server" size={20} /><span>enzimOS Server</span></div>
  <div class="card">
    <h1>{title}</h1>
    {#if intro}<p>{intro}</p>{/if}
    {@render children()}
  </div>
</div>

<style>
  .page { min-height: 100vh; display: flex; flex-direction: column; align-items: center; justify-content: center; gap: var(--enz-space-10); padding: var(--enz-space-10); }
  .brand { display: flex; align-items: center; gap: var(--enz-space-4); font-size: var(--enz-text-section); font-weight: var(--enz-weight-semibold); color: var(--enz-text-muted); }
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
</style>
