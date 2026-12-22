<script lang="ts">
  import Icon from "./Icon.svelte";
  import { nextTabIndex } from "./tabs";

  type Option = { value: string; label: string; icon?: string };
  let { options, value = $bindable(), label }: { options: Option[]; value: string; label: string } = $props();

  // A radio group: Tab reaches the chosen option, the arrow keys choose.
  function move(event: KeyboardEvent, i: number) {
    const next = nextTabIndex(event.key, i, options.length);
    if (next === null) return;
    event.preventDefault();
    value = options[next].value;
    const group = (event.currentTarget as HTMLElement).parentElement;
    (group?.children[next] as HTMLElement | undefined)?.focus();
  }
</script>

<div class="segmented" role="radiogroup" aria-label={label}>
  {#each options as option, i (option.value)}
    <button
      type="button"
      role="radio"
      aria-checked={value === option.value}
      class:selected={value === option.value}
      tabindex={value === option.value || (!options.some((o) => o.value === value) && i === 0) ? 0 : -1}
      onclick={() => (value = option.value)}
      onkeydown={(e) => move(e, i)}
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
    max-width: 100%;
    padding: 3px;
    flex-wrap: wrap;
    /* Half the height of one row, so that two rows keep the same corners. */
    border-radius: 17px;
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
  button:focus-visible { outline: 2px solid var(--enz-accent); outline-offset: 1px; }
  /* Dark surfaces sit close together: the chosen option gets an edge. */
  :global(:root[data-theme="dark"]) .selected { box-shadow: inset 0 0 0 1px var(--enz-border-strong), var(--enz-elevation-1); }
  @media (prefers-color-scheme: dark) {
    :global(:root:not([data-theme="light"])) .selected { box-shadow: inset 0 0 0 1px var(--enz-border-strong), var(--enz-elevation-1); }
  }
</style>
