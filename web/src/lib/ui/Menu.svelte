<script lang="ts" module>
  export type MenuItem = { label: string; icon?: string; danger?: boolean; disabled?: boolean; onselect: () => void };
</script>

<script lang="ts">
  // The "…" button for actions that are used less often.
  import { t } from "../i18n";
  import Icon from "./Icon.svelte";

  let { items, label = t("vm-more-actions") }: { items: MenuItem[]; label?: string } = $props();

  let open = $state(false);
  let wrap = $state<HTMLSpanElement>();
  let button = $state<HTMLButtonElement>();

  let atStart = $state(false);

  function toggle() {
    // Opens towards the side with room.
    atStart = (button?.getBoundingClientRect().right ?? 0) < 260;
    open = !open;
  }
  function select(item: MenuItem) {
    open = false;
    button?.focus();
    item.onselect();
  }
  function onkeydown(e: KeyboardEvent) {
    if (!open) return;
    if (e.key === "Escape") {
      open = false;
      button?.focus();
      e.stopPropagation();
    } else if (e.key === "ArrowDown" || e.key === "ArrowUp") {
      e.preventDefault();
      const all = [...(wrap?.querySelectorAll<HTMLButtonElement>("[role=menuitem]:not(:disabled)") ?? [])];
      const at = all.indexOf(document.activeElement as HTMLButtonElement);
      const step = e.key === "ArrowDown" ? 1 : -1;
      all[at < 0 ? (step > 0 ? 0 : all.length - 1) : (at + step + all.length) % all.length]?.focus();
    }
  }
</script>

<svelte:document onclick={(e) => { if (open && !wrap?.contains(e.target as Node)) open = false; }} />

<!-- svelte-ignore a11y_no_static_element_interactions -->
<span class="wrap" bind:this={wrap} {onkeydown}>
  <button bind:this={button} type="button" class="more" aria-label={label} title={label} aria-haspopup="menu" aria-expanded={open} onclick={toggle}>
    <Icon name="ellipsis" size={16} />
  </button>
  {#if open}
    <span class="menu" class:at-start={atStart} role="menu" aria-label={label}>
      {#each items as item (item.label)}
        <button type="button" role="menuitem" class:danger={item.danger} disabled={item.disabled} onclick={() => select(item)}>
          {#if item.icon}<Icon name={item.icon} size={14} />{/if}{item.label}
        </button>
      {/each}
    </span>
  {/if}
</span>

<style>
  .wrap { position: relative; display: inline-flex; flex: none; }
  .more {
    display: inline-grid;
    place-items: center;
    width: var(--enz-control-height);
    height: var(--enz-control-height);
    padding: 0;
    border: var(--enz-stroke-hairline) solid var(--enz-border-strong);
    border-radius: var(--enz-radius-full);
    background: var(--enz-button-bg);
    color: var(--enz-text);
    cursor: pointer;
  }
  .more:hover { background: var(--enz-button-hover-bg); }
  .menu {
    position: absolute;
    top: calc(100% + 6px);
    inset-inline-end: 0;
    z-index: 30;
    display: flex;
    flex-direction: column;
    gap: 2px;
    min-width: 164px;
    padding: var(--enz-space-2);
    border: var(--enz-stroke-hairline) solid var(--enz-border);
    border-radius: var(--enz-shape-popover);
    background: var(--enz-surface-elevated);
    box-shadow: var(--enz-elevation-3);
  }
  .menu.at-start { inset-inline: 0 auto; }
  .menu button {
    display: flex;
    align-items: center;
    gap: var(--enz-space-3);
    padding: 7px 10px;
    border: 0;
    border-radius: var(--enz-shape-row);
    background: transparent;
    color: var(--enz-text);
    font: inherit;
    font-size: var(--enz-text-body);
    text-align: start;
    white-space: nowrap;
    cursor: pointer;
  }
  .menu button:hover { background: var(--enz-overlay-hover); }
  .menu button:disabled { opacity: var(--enz-opacity-disabled); pointer-events: none; }
  .menu .danger { color: var(--enz-destructive); }
  @media (pointer: coarse) {
    .menu button { min-height: 44px; }
  }
</style>
