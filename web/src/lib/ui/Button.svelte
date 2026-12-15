<script lang="ts">
  import type { Snippet } from "svelte";
  import Icon from "./Icon.svelte";

  type Variant = "default" | "primary" | "ghost" | "destructive";
  let {
    variant = "default",
    icon,
    disabled = false,
    type = "button",
    onclick,
    children,
  }: {
    variant?: Variant;
    icon?: string;
    disabled?: boolean;
    type?: "button" | "submit";
    onclick?: (event: MouseEvent) => void;
    children?: Snippet;
  } = $props();
</script>

<button class="button {variant}" {type} {disabled} {onclick}>
  {#if icon}<Icon name={icon} size={16} />{/if}
  {#if children}<span>{@render children()}</span>{/if}
</button>

<style>
  .button {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    gap: var(--enz-space-3);
    height: var(--enz-control-height);
    padding: 0 var(--enz-space-8);
    border: var(--enz-stroke-hairline) solid transparent;
    border-radius: var(--enz-shape-button);
    background: var(--enz-button-bg);
    color: var(--enz-text);
    font: inherit;
    font-weight: var(--enz-weight-medium);
    white-space: nowrap;
    cursor: pointer;
    box-shadow: var(--enz-elevation-1);
    transition: background var(--enz-motion-fast) ease;
  }
  :global(:root[data-theme="light"]) .button.default,
  :global(:root:not([data-theme])) .button.default { border-color: var(--enz-border); }
  .button:hover { background: var(--enz-button-hover-bg); }
  .button:active { background: var(--enz-button-pressed-bg); }
  .primary { background: var(--enz-accent); color: #fff; box-shadow: none; }
  .primary:hover { background: var(--enz-accent-hover); }
  .primary:active { background: var(--enz-accent-pressed); }
  .ghost { background: transparent; box-shadow: none; }
  .ghost:hover { background: var(--enz-surface-hover); }
  .ghost:active { background: var(--enz-surface-selected); }
  .destructive { color: var(--enz-destructive); }
  .button:disabled { opacity: var(--enz-opacity-disabled); cursor: default; pointer-events: none; }
</style>
