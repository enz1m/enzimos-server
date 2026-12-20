<script lang="ts">
  // Accessible icon-only badge: shows a crisp icon at rest and reveals the
  // full detail in a tooltip on hover, keyboard focus, or touch/click toggle.
  // Pressing Escape always dismisses the tooltip until the next interaction.
  import { onMount } from "svelte";
  import { Icon } from "../ui";
  import type { VmBadgeTone } from "./vmHelpers";

  let {
    icon,
    label,
    tone = "neutral",
    size = "sm",
    align = "center",
  }: {
    icon: string;
    label: string;
    tone?: VmBadgeTone;
    size?: "sm" | "md";
    align?: "center" | "end";
  } = $props();

  let open = $state(false);
  let hovered = $state(false);
  let focused = $state(false);
  let dismissed = $state(false);
  let wrap = $state<HTMLSpanElement>();
  const tipId = `vm-tip-${Math.random().toString(36).slice(2, 9)}`;
  const shown = $derived(!dismissed && (open || hovered || focused));

  onMount(() => {
    function onDocClick(e: MouseEvent) {
      if (open && wrap && !wrap.contains(e.target as Node)) open = false;
    }
    function onKey(e: KeyboardEvent) {
      if (e.key === "Escape" && (open || hovered || focused)) {
        open = false;
        dismissed = true;
      }
    }
    document.addEventListener("click", onDocClick);
    document.addEventListener("keydown", onKey);
    return () => {
      document.removeEventListener("click", onDocClick);
      document.removeEventListener("keydown", onKey);
    };
  });
</script>

<span class="badge-wrap" bind:this={wrap}>
  <button
    type="button"
    class="icon-badge {tone} {size}"
    aria-label={label}
    aria-expanded={shown}
    aria-describedby={shown ? tipId : undefined}
    onmouseenter={() => {
      dismissed = false;
      hovered = true;
    }}
    onmouseleave={() => {
      hovered = false;
      dismissed = false;
    }}
    onfocus={() => {
      dismissed = false;
      focused = true;
    }}
    onblur={() => {
      focused = false;
      open = false;
      dismissed = false;
    }}
    onclick={(e) => {
      e.stopPropagation();
      dismissed = false;
      open = !open;
    }}
  >
    <Icon name={icon} size={size === "md" ? 14 : 13} />
  </button>
  {#if shown}
    <span id={tipId} role="tooltip" class="tooltip {align}">{label}</span>
  {/if}
</span>

<style>
  .badge-wrap {
    position: relative;
    display: inline-flex;
    align-items: center;
    flex: none;
  }

  .icon-badge {
    display: inline-grid;
    place-items: center;
    width: 24px;
    height: 24px;
    padding: 0;
    border: 1px solid transparent;
    border-radius: var(--enz-radius-full);
    cursor: pointer;
    transition:
      background var(--enz-motion-fast) ease,
      border-color var(--enz-motion-fast) ease,
      transform var(--enz-motion-fast) ease;
  }
  .icon-badge.md {
    width: 28px;
    height: 28px;
  }

  .icon-badge.neutral {
    background: var(--enz-surface-alt);
    color: var(--enz-text-muted);
  }
  .icon-badge.neutral:hover,
  .icon-badge.neutral[aria-expanded="true"] {
    background: var(--enz-surface-hover);
    color: var(--enz-text);
  }

  .icon-badge.accent {
    background: var(--enz-accent-soft);
    color: var(--enz-accent-ink-on-soft);
  }
  .icon-badge.accent:hover,
  .icon-badge.accent[aria-expanded="true"] {
    border-color: color-mix(in srgb, var(--enz-accent) 40%, transparent);
  }

  .icon-badge.purple {
    background: color-mix(in srgb, #7c3aed 14%, transparent);
    color: #6d28d9;
  }
  :global(:root[data-theme="dark"]) .icon-badge.purple {
    background: color-mix(in srgb, #a78bfa 20%, transparent);
    color: #c4b5fd;
  }
  .icon-badge.purple:hover,
  .icon-badge.purple[aria-expanded="true"] {
    border-color: color-mix(in srgb, #7c3aed 40%, transparent);
  }

  .icon-badge.success {
    background: var(--enz-success-soft);
    color: var(--enz-tone-success-fg);
  }
  .icon-badge.success:hover,
  .icon-badge.success[aria-expanded="true"] {
    border-color: color-mix(in srgb, var(--enz-success) 40%, transparent);
  }

  .icon-badge.warning {
    background: var(--enz-warning-soft);
    color: var(--enz-tone-warning-fg);
  }
  .icon-badge.warning:hover,
  .icon-badge.warning[aria-expanded="true"] {
    border-color: color-mix(in srgb, var(--enz-warning) 45%, transparent);
  }

  .icon-badge:focus-visible {
    outline: var(--enz-stroke-focus-ring) solid var(--enz-focus-ring);
    outline-offset: 1px;
  }

  .tooltip {
    position: absolute;
    bottom: calc(100% + 6px);
    left: 50%;
    transform: translateX(-50%);
    z-index: 40;
    padding: 5px 9px;
    border-radius: var(--enz-shape-tooltip);
    background: #1d1d1f;
    color: #f6f6f8;
    font-size: 11.5px;
    font-weight: var(--enz-weight-medium);
    line-height: 1.3;
    white-space: nowrap;
    max-width: 240px;
    overflow: hidden;
    text-overflow: ellipsis;
    box-shadow: var(--enz-elevation-3);
    pointer-events: none;
  }
  :global(:root[data-theme="dark"]) .tooltip {
    background: #f1f1f3;
    color: #1d1d1f;
  }
  .tooltip.end {
    left: auto;
    right: 0;
    transform: none;
  }
  .tooltip::after {
    content: "";
    position: absolute;
    top: 100%;
    left: 50%;
    margin-left: -4px;
    border: 4px solid transparent;
    border-top-color: #1d1d1f;
  }
  .tooltip.end::after {
    left: auto;
    right: 8px;
    margin-left: 0;
  }
  :global(:root[data-theme="dark"]) .tooltip::after {
    border-top-color: #f1f1f3;
  }
</style>
