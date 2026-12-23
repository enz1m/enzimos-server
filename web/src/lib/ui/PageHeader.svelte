<script lang="ts">
  import type { Snippet } from "svelte";

  let { title, description, actions }: { title: string; description?: string; actions?: Snippet } = $props();
</script>

<header>
  <div class="text">
    <h1>{title}</h1>
    {#if description}<p>{description}</p>{/if}
  </div>
  {#if actions}<div class="actions">{@render actions()}</div>{/if}
</header>

<style>
  /* Actions that do not fit beside the text go below it. */
  header { display: flex; flex-wrap: wrap; align-items: flex-start; justify-content: space-between; gap: var(--enz-space-6) var(--enz-space-8); }
  .text { flex: 1 1 280px; min-width: 0; }
  h1 { margin: 0; font-size: var(--enz-text-title1); font-weight: var(--enz-weight-extrabold); }
  p { margin: var(--enz-space-2) 0 0; color: var(--enz-text-muted); }
  .actions { display: flex; flex-wrap: wrap; gap: var(--enz-space-4); max-width: 100%; }
</style>
