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
      // The browser focuses the first control. A marked one is meant instead,
      // and a dialog that only offers something destructive starts on its way out.
      // A body that scrolls would take the focus before its own controls.
      const actions = element.querySelector(":scope > .actions");
      const wayOut = actions?.querySelector(".destructive") && !actions.querySelector(".primary")
        ? actions.querySelector<HTMLElement>("button:not(.destructive, :disabled)")
        : null;
      const body = element.querySelector<HTMLElement>(":scope > .body");
      const first = document.activeElement === body
        ? body?.querySelector<HTMLElement>("a[href], button:not(:disabled, [tabindex='-1']), input:not(:disabled), select:not(:disabled), textarea:not(:disabled), summary")
        : null;
      (element.querySelector<HTMLElement>("[data-autofocus]") ?? wayOut ?? first)?.focus();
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
    max-height: calc(100dvh - 32px);
    padding: 0;
    overflow: hidden;
    border: var(--enz-stroke-hairline) solid var(--enz-border);
    border-radius: var(--enz-shape-dialog);
    background: var(--enz-surface-elevated);
    color: var(--enz-text);
    box-shadow: var(--enz-elevation-4);
  }
  /* The title and the buttons stay in view; only the body scrolls. */
  dialog[open] { display: flex; flex-direction: column; }
  dialog.wide { width: min(var(--enz-dialog-width-md, 460px), calc(100vw - 32px)); }
  dialog.large { width: min(740px, calc(100vw - 32px)); }
  .heading { flex: none; padding: var(--enz-space-10) var(--enz-space-10) calc(var(--enz-space-6) - 2px); }
  .heading :global(h2) { margin: 0; padding: 0; }
  dialog::backdrop { background: var(--enz-overlay); }
  h2 { flex: none; margin: 0; padding: var(--enz-space-10) var(--enz-space-10) calc(var(--enz-space-4) - 2px); overflow-wrap: anywhere; font-size: var(--enz-text-title3); font-weight: var(--enz-weight-semibold); }
  /* A line shows at an edge with more content behind it: the local layers scroll
     along and cover it at the very top and bottom. */
  .body {
    min-height: 0;
    padding: 4px var(--enz-space-10);
    overflow-y: auto;
    color: var(--enz-text-muted);
    background:
      linear-gradient(var(--enz-surface-elevated), var(--enz-surface-elevated)) top / 100% 2px local,
      linear-gradient(var(--enz-surface-elevated), var(--enz-surface-elevated)) bottom / 100% 2px local,
      linear-gradient(var(--enz-border), var(--enz-border)) top / 100% 1px,
      linear-gradient(var(--enz-border), var(--enz-border)) bottom / 100% 1px;
    background-repeat: no-repeat;
  }
  .body:focus-visible { outline-offset: -2px; }
  .body:last-child { padding-bottom: var(--enz-space-10); }
  .actions { display: flex; flex-wrap: wrap; justify-content: flex-end; gap: var(--enz-space-4); flex: none; padding: calc(var(--enz-space-8) - 2px) var(--enz-space-10) var(--enz-space-10); }
</style>
