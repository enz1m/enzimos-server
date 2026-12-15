<script lang="ts">
  import type { Snippet } from "svelte";

  let { label, value, detail, children }: { label: string; value: string; detail?: string; children?: Snippet } = $props();
</script>

<div class="stat">
  <span class="label">{label}</span>
  <span class="value">{value}</span>
  {#if children}<div class="extra">{@render children()}</div>{/if}
  {#if detail}<span class="detail">{detail}</span>{/if}
</div>

<style>
  .stat {
    display: flex;
    flex-direction: column;
    gap: var(--enz-space-2);
    min-width: 0;
    padding: var(--enz-space-7) var(--enz-space-8);
    border-radius: var(--enz-shape-card);
    background: var(--enz-surface);
  }
  .label { font-size: var(--enz-text-label); font-weight: var(--enz-weight-semibold); color: var(--enz-text-muted); }
  .value { font-size: var(--enz-text-large-title); font-weight: var(--enz-weight-semibold); font-variant-numeric: tabular-nums; }
  .detail { margin-top: auto; font-size: var(--enz-text-label); color: var(--enz-text-muted); white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
  .extra { margin: var(--enz-space-2) 0; }
  @media (max-width: 720px) {
    .stat { padding: var(--enz-space-5) var(--enz-space-6); }
    .value { font-size: var(--enz-text-title); }
  }
</style>
