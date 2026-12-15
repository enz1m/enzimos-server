<script lang="ts">
  import type { Snippet } from "svelte";

  let { title, description, children }: { title?: string; description?: string; children: Snippet } = $props();
</script>

<section>
  {#if title}
    <header>
      <h2>{title}</h2>
      {#if description}<p>{description}</p>{/if}
    </header>
  {/if}
  <div class="card">{@render children()}</div>
</section>

<style>
  section { display: flex; flex-direction: column; gap: var(--enz-space-6); }
  header { display: flex; flex-direction: column; gap: var(--enz-space-1); }
  h2 { margin: 0; font-size: var(--enz-text-title); font-weight: var(--enz-weight-semibold); }
  p { margin: 0; color: var(--enz-text-muted); }
  .card {
    display: flex;
    flex-direction: column;
    padding: var(--enz-space-4) var(--enz-space-9);
    border-radius: var(--enz-shape-card);
    background: var(--enz-surface);
  }
</style>
