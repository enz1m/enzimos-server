<script lang="ts">
  import Icon from "./Icon.svelte";

  type Option = { value: string; label: string; disabled?: boolean };
  let {
    value = $bindable(),
    options,
    label,
    disabled = false,
    onchange,
  }: { value: string; options: Option[]; label: string; disabled?: boolean; onchange?: (value: string) => void } = $props();
</script>

<span class="select">
  <select bind:value aria-label={label} {disabled} onchange={() => onchange?.(value)}>
    {#each options as option (option.value)}<option value={option.value} disabled={option.disabled}>{option.label}</option>{/each}
  </select>
  <Icon name="chevron-down" size={14} />
</span>

<style>
  .select { position: relative; display: inline-flex; align-items: center; color: var(--enz-text-muted); }
  select {
    appearance: none;
    height: var(--enz-control-height);
    padding: 0 22px 0 var(--enz-space-4);
    border: 0;
    border-radius: var(--enz-shape-row);
    background: transparent;
    color: var(--enz-text);
    font: inherit;
    text-align: end;
    cursor: pointer;
  }
  select:hover:enabled { background: var(--enz-surface-hover); }
  select:disabled { color: var(--enz-text-muted); cursor: default; opacity: 0.6; }
  .select :global(.icon) { position: absolute; right: var(--enz-space-2); pointer-events: none; }
</style>
