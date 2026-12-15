<script lang="ts">
  import type { Snippet } from "svelte";

  type Tone = "neutral" | "accent" | "success" | "warning" | "error";
  let { tone = "neutral", children }: { tone?: Tone; children: Snippet } = $props();
</script>

<span class="badge {tone}">{@render children()}</span>

<style>
  .badge {
    display: inline-flex;
    align-items: center;
    height: 20px;
    padding: 0 var(--enz-space-4);
    border-radius: var(--enz-shape-badge);
    font-size: var(--enz-text-label);
    font-weight: var(--enz-weight-semibold);
    white-space: nowrap;
  }
  .neutral { background: var(--enz-surface-alt); color: var(--enz-text-muted); }
  .accent { background: var(--enz-accent-soft); color: var(--enz-accent-ink-on-soft); }
  .success { background: var(--enz-success-soft); color: var(--enz-tone-success-fg); }
  .warning { background: var(--enz-warning-soft); color: var(--enz-tone-warning-fg); }
  .error { background: var(--enz-danger-soft); color: var(--enz-tone-error-fg); }
</style>
