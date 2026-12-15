<script lang="ts">
  import Icon from "./Icon.svelte";
  import { dismissToast, toasts } from "./toast.svelte";

  const icons = { info: "info", success: "circle-check", warning: "triangle-alert", error: "triangle-alert" } as const;
</script>

<div class="toasts" aria-live="polite">
  {#each toasts as toast (toast.id)}
    <div class="toast {toast.tone}" role={toast.tone === "error" ? "alert" : "status"}>
      <span class="tone"><Icon name={icons[toast.tone]} size={18} /></span>
      <span class="text"><strong>{toast.title}</strong>{#if toast.body}<span>{toast.body}</span>{/if}</span>
      <button type="button" aria-label="Dismiss" onclick={() => dismissToast(toast.id)}><Icon name="x" size={14} /></button>
    </div>
  {/each}
</div>

<style>
  .toasts { position: fixed; right: var(--enz-space-10); bottom: var(--enz-space-10); display: flex; flex-direction: column; gap: var(--enz-space-4); z-index: 10; }
  .toast {
    display: flex;
    align-items: flex-start;
    gap: var(--enz-space-6);
    width: min(360px, calc(100vw - 48px));
    padding: var(--enz-space-7) var(--enz-space-8);
    border: var(--enz-stroke-hairline) solid var(--enz-border);
    border-radius: var(--enz-shape-popover);
    background: var(--enz-surface-elevated);
    box-shadow: var(--enz-elevation-3);
  }
  .text { flex: 1; display: flex; flex-direction: column; gap: var(--enz-space-1); }
  .text span { color: var(--enz-text-muted); }
  strong { font-weight: var(--enz-weight-semibold); }
  .info .tone { color: var(--enz-info); }
  .success .tone { color: var(--enz-tone-success-fg); }
  .warning .tone { color: var(--enz-tone-warning-fg); }
  .error .tone { color: var(--enz-tone-error-fg); }
  button { border: 0; padding: 2px; background: none; color: var(--enz-text-subtle); cursor: pointer; border-radius: var(--enz-radius-full); }
  button:hover { color: var(--enz-text); background: var(--enz-surface-hover); }
</style>
