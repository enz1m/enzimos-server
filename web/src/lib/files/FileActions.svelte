<script lang="ts">
  import { Icon } from "../ui";
  import type { Action } from "./items";

  let { actions, menu = false }: { actions: Action[]; menu?: boolean } = $props();
</script>

{#each actions as action (action.id)}
  <button type="button" role={menu ? "menuitem" : undefined} tabindex={menu ? -1 : undefined} class:danger={action.danger} onclick={action.run}>
    <span class="icon">{#if action.icon}<Icon name={action.icon} size={15} />{/if}</span>
    <span class="label">{action.label}</span>
    {#if action.key}<kbd>{action.key}</kbd>{/if}
  </button>
{/each}

<style>
  button { display: flex; flex: none; align-items: center; gap: var(--enz-space-5); width: 100%; min-height: 32px; padding: 0 var(--enz-space-5); border: 0; border-radius: var(--enz-shape-row); background: none; color: var(--enz-text); font: inherit; text-align: start; cursor: pointer; }
  button:hover, button[role="menuitem"]:focus { background: var(--enz-overlay-hover); outline: 0; }
  .icon { display: grid; flex: none; width: 15px; }
  .label { flex: 1; min-width: 0; }
  .danger { color: var(--enz-destructive); }
  kbd { color: var(--enz-text-muted); font: inherit; font-size: var(--enz-text-label); }
  @media (pointer: coarse) {
    button { min-height: 44px; }
    kbd { display: none; }
  }
</style>
