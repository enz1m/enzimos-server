<script lang="ts">
  import type { Snippet } from "svelte";

  let { title, description, actions, children }: { title?: string; description?: string; actions?: Snippet; children: Snippet } = $props();
</script>

<section>
  {#if title}
    <header>
      <div class="heading">
        <h2>{title}</h2>
        {#if description}<p>{description}</p>{/if}
      </div>
      {#if actions}<div class="actions">{@render actions()}</div>{/if}
    </header>
  {/if}
  <div class="card">{@render children()}</div>
</section>

<style>
  section { display: flex; flex-direction: column; gap: var(--enz-space-6); }
  header { display: flex; align-items: baseline; justify-content: space-between; gap: var(--enz-space-6); }
  .heading { display: flex; flex-direction: column; gap: var(--enz-space-1); min-width: 0; }
  .actions { display: flex; gap: var(--enz-space-3); flex: none; }
  h2 { margin: 0; font-size: var(--enz-text-title); font-weight: var(--enz-weight-semibold); }
  p { margin: 0; color: var(--enz-text-muted); }
  .card {
    display: flex;
    flex-direction: column;
    padding: var(--enz-space-4) var(--enz-space-5);
    border-radius: var(--enz-shape-card);
    background: var(--enz-surface);
  }
  @media (max-width: 640px) {
    header { flex-wrap: wrap; }
    .actions { flex: 0 1 auto; flex-wrap: wrap; }
  }
</style>
