<script lang="ts">
  import type { Snippet } from "svelte";

  let {
    open = $bindable(false),
    title,
    children,
    actions,
    dismissible = true,
    wide = false,
    size,
    heading,
  }: {
    open?: boolean;
    title: string;
    children: Snippet;
    actions?: Snippet;
    /** False while something runs that must not be walked away from, or shows a secret once. */
    dismissible?: boolean;
    /** The medium width, for reviews with lists. */
    wide?: boolean;
    /** Optional explicit width: sm (default), md (wide), or lg (740px). */
    size?: "sm" | "md" | "lg";
    /** Replaces the plain title, such as with an app's tile beside it. */
    heading?: Snippet;
  } = $props();
  let element: HTMLDialogElement | undefined = $state();

  $effect(() => {
    if (!element) return;
    if (open && !element.open) {
      element.showModal();
      // The browser focuses the first control; a marked one is meant instead.
      element.querySelector<HTMLElement>("[data-autofocus]")?.focus();
    }
    if (!open && element.open) element.close();
    return () => {
      if (element?.open) element.close();
    };
  });
</script>

<!-- Browsers close on a second Escape even when `cancel` is prevented. On the
     window, because focus can be outside the dialog after its content changed. -->
<svelte:window onkeydown={(e) => {
  if (open && !dismissible && e.key === "Escape") e.preventDefault();
}} />

<dialog
  bind:this={element}
  class:wide={wide || size === "md"}
  class:large={size === "lg"}
  onclose={() => (open = false)}
  oncancel={(e) => {
    if (!dismissible) e.preventDefault();
  }}
  aria-label={title}
>
  {#if heading}<div class="heading">{@render heading()}</div>{:else}<h2>{title}</h2>{/if}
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
  dialog.large { width: min(740px, calc(100vw - 32px)); }
  .heading { margin: 0 0 var(--enz-space-6); }
  .heading :global(h2) { margin: 0; }
  dialog::backdrop { background: var(--enz-overlay); }
  h2 { margin: 0 0 var(--enz-space-4); font-size: var(--enz-text-title3); font-weight: var(--enz-weight-semibold); }
  .body { color: var(--enz-text-muted); }
  .actions { display: flex; flex-wrap: wrap; justify-content: flex-end; gap: var(--enz-space-4); margin-top: var(--enz-space-10); }
</style>
