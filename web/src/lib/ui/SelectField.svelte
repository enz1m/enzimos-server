<script lang="ts">
  // A labelled select for forms, styled like TextField. (`Select` is the
  // compact trailing control used inside rows.)
  import Icon from "./Icon.svelte";

  type Option = { value: string; label: string };
  let { value = $bindable(), options, label, hint, need, disabled = false }: { value: string; options: Option[]; label: string; hint?: string; need?: boolean | string; disabled?: boolean } = $props();
  const id = $props.id();
</script>

<div class="field">
  <label for={id}>{label}</label>
  <span class="control">
    <select data-need={need === true ? "" : need || undefined} {id} {disabled} bind:value aria-describedby={hint ? `${id}-note` : undefined}>
      {#each options as option (option.value)}<option value={option.value}>{option.label}</option>{/each}
    </select>
    <Icon name="chevron-down" size={14} />
  </span>
  {#if hint}<span class="hint" id="{id}-note">{hint}</span>{/if}
</div>

<style>
  .field { display: flex; flex-direction: column; gap: var(--enz-space-2); }
  label { font-size: var(--enz-text-footnote); font-weight: var(--enz-weight-medium); color: var(--enz-text-muted); }
  .control { position: relative; display: flex; align-items: center; color: var(--enz-text-muted); }
  select {
    appearance: none;
    width: 100%;
    height: var(--enz-field-height);
    padding: 0 calc(var(--enz-space-6) + 16px) 0 var(--enz-space-6);
    border: var(--enz-stroke-hairline) solid var(--enz-field-border);
    border-radius: var(--enz-shape-field);
    background: var(--enz-field);
    color: var(--enz-text);
    font: inherit;
  }
  select:disabled { color: var(--enz-text-muted); cursor: default; opacity: 0.6; }
  select:hover { border-color: var(--enz-field-border-strong); }
  select:focus-visible { outline: var(--enz-stroke-focus-ring) solid var(--enz-focus-ring); outline-offset: 0; }
  .control :global(.icon) { position: absolute; right: var(--enz-space-5); pointer-events: none; }
  .hint { font-size: var(--enz-text-footnote); color: var(--enz-text-muted); }
  @media (pointer: coarse), (max-width: 720px) {
    select { min-height: 36px; }
  }
</style>
