<script lang="ts">
  import { iconUrl } from "../api/client";
  // An app's logo on a light plate, the same in both themes, so every
  // project's own colours read; a neutral tile with its initial when the
  // catalogue has no logo.
  let { id, name, hasIcon = false, size = 40 }: { id: string; name: string; hasIcon?: boolean; size?: number } = $props();
  let failed = $state(false);
</script>

{#if hasIcon && !failed}
  <span class="tile plate" style:width="{size}px" style:height="{size}px" style:padding="{Math.round(size * 0.14)}px">
    <img src={iconUrl(id)} alt="" onerror={() => (failed = true)} />
  </span>
{:else}
  <span class="tile initial" style:width="{size}px" style:height="{size}px" style:font-size="{size * 0.45}px" aria-hidden="true">
    {name.slice(0, 1).toUpperCase()}
  </span>
{/if}

<style>
  .tile { flex: none; display: grid; place-items: center; border-radius: calc(var(--enz-shape-card) * 0.9); }
  .plate { background: #fff; box-shadow: inset 0 0 0 1px rgb(0 0 0 / 0.08); }
  .plate img { width: 100%; height: 100%; object-fit: contain; }
  .initial {
    font-weight: var(--enz-weight-semibold);
    color: var(--enz-text);
    background: var(--enz-overlay-pressed);
  }
</style>
