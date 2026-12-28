<script lang="ts">
  import Icon from "./Icon.svelte";

  let {
    icon,
    label,
    target,
    filled = false,
    disabled = false,
    onclick,
  }: { icon: string; label: string; target?: string; filled?: boolean; disabled?: boolean; onclick?: (e: MouseEvent) => void } =
    $props();
</script>

<button class="icon-button" class:filled type="button" aria-label={target ? `${label} ${target}` : label} title={label} {disabled} {onclick}>
  <Icon name={icon} size={16} />
</button>

<style>
  .icon-button {
    display: inline-grid;
    place-items: center;
    width: var(--enz-control-height);
    height: var(--enz-control-height);
    padding: 0;
    border: 0;
    border-radius: var(--enz-radius-full);
    background: transparent;
    color: var(--enz-text-muted);
    cursor: pointer;
  }
  .icon-button:hover { background: var(--enz-surface-hover); color: var(--enz-text); }
  .icon-button:active { background: var(--enz-surface-selected); }
  .filled { background: var(--enz-surface-alt); color: var(--enz-text); }
  .icon-button:disabled { opacity: var(--enz-opacity-disabled); pointer-events: none; }
</style>
