<script lang="ts">
  import type { Snippet } from "svelte";

  let {
    open = $bindable(false),
    title,
    children,
    actions,
    dismissible = true,
    wide = false,
  }: {
    open?: boolean;
    title: string;
    children: Snippet;
    actions?: Snippet;
    /** False while something runs that must not be walked away from. */
    dismissible?: boolean;
    /** The medium width, for reviews with lists. */
    wide?: boolean;
  } = $props();
  let element: HTMLDialogElement | undefined = $state();

  $effect(() => {
    if (!element) return;
    if (open && !element.open) element.showModal();
    if (!open && element.open) element.close();
  });
</script>

<dialog
  bind:this={element}
  class:wide
  onclose={() => (open = false)}
  oncancel={(e) => {
    if (!dismissible) e.preventDefault();
  }}
  aria-label={title}
>
  <h2>{title}</h2>
  <div class="body">{@render children()}</div>
  {#if actions}<div class="actions">{@render actions()}</div>{/if}
</dialog>

<style>
  dialog {
    width: min(var(--enz-dialog-width-sm), calc(100vw - 32px));
    padding: var(--enz-space-10);
    border: var(--enz-stroke-hairline) solid var(--enz-border);
    border-radius: var(--enz-shape-dialog);
    background: var(--enz-surface-elevated);
    color: var(--enz-text);
    box-shadow: var(--enz-elevation-4);
  }
  dialog.wide { width: min(var(--enz-dialog-width-md, 460px), calc(100vw - 32px)); }
  dialog::backdrop { background: var(--enz-overlay); }
  h2 { margin: 0 0 var(--enz-space-4); font-size: var(--enz-text-title3); font-weight: var(--enz-weight-semibold); }
  .body { color: var(--enz-text-muted); }
  .actions { display: flex; justify-content: flex-end; gap: var(--enz-space-4); margin-top: var(--enz-space-10); }
</style>
