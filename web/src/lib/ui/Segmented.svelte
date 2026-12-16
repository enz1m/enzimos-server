<script lang="ts">
  import Icon from "./Icon.svelte";

  type Option = { value: string; label: string; icon?: string };
  let { options, value = $bindable(), label }: { options: Option[]; value: string; label: string } = $props();
</script>

<div class="segmented" role="radiogroup" aria-label={label}>
  {#each options as option (option.value)}
    <button
      type="button"
      role="radio"
      aria-checked={value === option.value}
      class:selected={value === option.value}
      onclick={() => (value = option.value)}
    >
      {#if option.icon}<Icon name={option.icon} size={16} />{/if}
      {option.label}
    </button>
  {/each}
</div>

<style>
  .segmented {
    display: inline-flex;
    align-self: flex-start;
    gap: var(--enz-space-1);
    padding: 3px;
    border-radius: var(--enz-shape-button-group);
    background: var(--enz-surface-alt);
  }
  button {
    display: inline-flex;
    align-items: center;
    gap: var(--enz-space-3);
    height: 28px;
    padding: 0 var(--enz-space-7);
    border: 0;
    border-radius: var(--enz-radius-full);
    background: transparent;
    color: var(--enz-text-muted);
    font: inherit;
    font-weight: var(--enz-weight-medium);
    white-space: nowrap;
    cursor: pointer;
  }
  button:hover { color: var(--enz-text); }
  .selected { background: var(--enz-button-bg); color: var(--enz-text); box-shadow: var(--enz-elevation-1); }
</style>
