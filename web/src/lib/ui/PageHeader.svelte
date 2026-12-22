<script lang="ts">
  import type { Snippet } from "svelte";

  let { title, description, actions }: { title: string; description?: string; actions?: Snippet } = $props();
</script>

<header>
  <div>
    <h1>{title}</h1>
    {#if description}<p>{description}</p>{/if}
  </div>
  {#if actions}<div class="actions">{@render actions()}</div>{/if}
</header>

<style>
  header { display: flex; align-items: flex-start; justify-content: space-between; gap: var(--enz-space-8); }
  h1 { margin: 0; font-size: var(--enz-text-title1); font-weight: var(--enz-weight-extrabold); }
  p { margin: var(--enz-space-2) 0 0; color: var(--enz-text-muted); }
  .actions { display: flex; flex: none; gap: var(--enz-space-4); }
  @media (max-width: 720px) {
    header { flex-direction: column; align-items: stretch; }
    .actions { flex-wrap: wrap; flex: initial; }
  }
</style>
