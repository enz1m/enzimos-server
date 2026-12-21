<script lang="ts">
  import Icon from "./Icon.svelte";

  let { value = $bindable(""), placeholder }: { value?: string; placeholder: string } = $props();
</script>

<label class="search">
  <Icon name="search" size={14} />
  <input type="search" {placeholder} aria-label={placeholder} bind:value />
</label>

<style>
  .search {
    display: flex;
    align-items: center;
    gap: var(--enz-space-4);
    width: 100%;
    height: var(--enz-field-height);
    padding: 0 var(--enz-space-7);
    border: var(--enz-stroke-hairline) solid var(--enz-field-border);
    border-radius: var(--enz-shape-search-field);
    background: var(--enz-field);
    color: var(--enz-text-subtle);
  }
  .search:focus-within { outline: var(--enz-stroke-focus-ring) solid var(--enz-focus-ring); }
  input { flex: 1; min-width: 0; height: 100%; border: 0; outline: 0; background: transparent; color: var(--enz-text); font: inherit; }
  @media (max-width: 720px), (pointer: coarse) {
    .search { min-height: 44px; height: 44px; }
  }
</style>
