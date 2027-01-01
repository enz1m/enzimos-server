<script lang="ts">
  import type { Snippet } from "svelte";
  import Icon from "../lib/ui/Icon.svelte";
  import { installer } from "./installer.svelte";

  // The recovery key on the server's own screen; another computer only hears where it is.
  let { value, about, written, confirmed = $bindable(), children }: { value: string | null; about: string; written: boolean; confirmed: boolean; children?: Snippet } = $props();
  const { t } = installer;
</script>

<section>
  <h2><Icon name="key-round" size={18} />{t("done-key-title")}</h2>
  {#if value}
    <p class="secret">{value}</p>
    <p>{about}</p>
    <label><input type="checkbox" bind:checked={confirmed} />{t("done-key-written")}</label>
  {:else}
    <p>{t("done-key-web")}</p>
    {#if written}
      <p class="good"><Icon name="circle-check" size={16} />{t("done-key-confirmed")}</p>
    {:else}
      {@render children?.()}
    {/if}
  {/if}
</section>

<style>
  section { display: flex; flex-direction: column; gap: var(--enz-space-5); padding: var(--enz-space-8); border-radius: var(--enz-shape-card); background: var(--enz-background); }
  h2 { display: flex; align-items: center; gap: var(--enz-space-4); margin: 0; font-size: var(--enz-text-section); font-weight: var(--enz-weight-semibold); }
  p { margin: 0; }
  .secret { padding: var(--enz-space-6); border-radius: var(--enz-shape-card); background: var(--enz-surface); font: 600 20px/1.5 var(--enz-font-mono); letter-spacing: 0.02em; text-align: center; overflow-wrap: anywhere; }
  .good { display: flex; align-items: center; gap: var(--enz-space-3); color: var(--enz-tone-success-fg); }
  section :global(label) { display: flex; align-items: center; gap: var(--enz-space-5); font-weight: var(--enz-weight-medium); cursor: pointer; }
  section :global(input) { flex: none; width: 18px; height: 18px; margin: 0; accent-color: var(--enz-accent-filled); }
</style>
