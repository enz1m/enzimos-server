<script lang="ts">
  import { getContext, type Snippet } from "svelte";
  import { explain } from "./validation";
  import Icon from "./Icon.svelte";

  type Variant = "default" | "primary" | "ghost" | "destructive";
  type Size = "md" | "lg";
  let {
    variant = "default",
    size = "md",
    icon,
    label,
    disabled = false,
    invalid = false,
    need,
    autofocus = false,
    type = "button",
    onclick,
    target,
    children,
  }: {
    variant?: Variant;
    size?: Size;
    icon?: string;
    label?: string;
    disabled?: boolean;
    invalid?: boolean | string;
    need?: string;
    /** Receives focus when its dialog opens or changes step. */
    autofocus?: boolean;
    type?: "button" | "submit";
    onclick?: (event: MouseEvent) => void;
    target?: string;
    children?: Snippet;
  } = $props();
  function activate(event: MouseEvent) {
    if (!invalid) return onclick?.(event);
    event.preventDefault();
    const button = event.currentTarget as HTMLButtonElement;
    const root = button.closest<HTMLElement>("[data-form], form, dialog, fieldset") ?? button.closest("section") ?? button.parentElement!;
    explain(root, invalid);
  }
  const rowTitle = getContext<(() => string) | undefined>("rowTitle");
  const subject = $derived(target ?? rowTitle?.());
</script>

<button aria-label={label} class="button {variant} {size}" {type} disabled={disabled || (variant === "destructive" && !!invalid)} data-need={need || undefined} onclick={activate} data-autofocus={autofocus || undefined}>
  {#if icon}<Icon name={icon} size={size === "lg" ? 16 : 14} />{/if}
  {#if children}<span>{@render children()}</span>{/if}
  {#if subject}<span class="subject"> {subject}</span>{/if}
</button>

<style>
  .subject { position: absolute; width: 1px; height: 1px; overflow: hidden; clip-path: inset(50%); }
  .button {
    position: relative;
    display: inline-flex;
    align-items: center;
    justify-content: center;
    gap: var(--enz-space-3);
    height: 24px;
    padding: 0 var(--enz-space-7);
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
  .primary { background: var(--enz-accent-filled); color: var(--enz-accent-filled-ink); box-shadow: none; }
  .primary:hover { background: var(--enz-accent-filled-hover); }
  .primary:active { background: var(--enz-accent-filled-pressed); }
  .ghost { background: transparent; box-shadow: none; }
  .ghost:hover { background: var(--enz-surface-hover); }
  .ghost:active { background: var(--enz-surface-selected); }
  .lg { height: var(--enz-control-height); padding: 0 var(--enz-space-8); }
  .destructive { color: var(--enz-destructive-ink-on-button); }
  .button:disabled { opacity: var(--enz-opacity-disabled); cursor: default; pointer-events: none; }
  @media (pointer: coarse), (max-width: 720px) {
    .button { min-height: 36px; }
  }
</style>
