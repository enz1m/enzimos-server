<script lang="ts">
  // An app's icon: the catalogue's SVG when it has one, otherwise a neutral
  // tile with its initial (no upstream logos).
  let { id, name, hasIcon = false, size = 40 }: { id: string; name: string; hasIcon?: boolean; size?: number } = $props();
  let failed = $state(false);
</script>

{#if hasIcon && !failed}
  <img class="tile" src={`/api/v1/apps/${encodeURIComponent(id)}/icon`} alt="" width={size} height={size} onerror={() => (failed = true)} />
{:else}
  <span class="tile initial" style:width="{size}px" style:height="{size}px" style:font-size="{size * 0.45}px" aria-hidden="true">
    {name.slice(0, 1).toUpperCase()}
  </span>
{/if}

<style>
  .tile { flex: none; border-radius: calc(var(--enz-shape-card) * 0.8); }
  .initial {
    display: grid;
    place-items: center;
    font-weight: var(--enz-weight-semibold);
    color: var(--enz-text);
    background: var(--enz-overlay-pressed);
  }
</style>
