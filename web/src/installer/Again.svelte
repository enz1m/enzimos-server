<script lang="ts">
  import { installer, type Sign } from "./installer.svelte";

  // How to open the page on another computer (again), at the end of what the
  // server's own screen shows.
  let { sign, about }: { sign: Sign; about: string } = $props();
  const { t } = installer;
</script>

<div class="again">
  {#if sign.guest}<p>{t("screen-connected", { who: sign.guest })}</p>{/if}
  {#if sign.addresses.length === 0}
    <p>{t("screen-no-network")}</p>
  {:else if sign.wait}
    <p>{t("screen-locked", { seconds: sign.wait })}</p>
  {:else}
    <p>{about} <strong>{sign.addresses[0]}</strong></p>
    <p>{t("screen-code")} <strong>{sign.code.slice(0, 3)} {sign.code.slice(3)}</strong></p>
  {/if}
</div>

<style>
  .again { display: flex; flex-direction: column; gap: var(--enz-space-3); padding: var(--enz-space-7) var(--enz-space-8); border-radius: var(--enz-shape-card); background: var(--enz-background); font-variant-numeric: tabular-nums; }
  p { margin: 0; }
</style>
