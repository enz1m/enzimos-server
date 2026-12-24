<script lang="ts">
  // An app's screenshot on the colour of its logo, or the large logo alone.
  import { iconUrl, screenshotUrl } from "../api/client";
  import AppTile from "./AppTile.svelte";
  import { logoColour } from "./colour";

  let { app, lazy = false }: { app: { id: string; name: string; hasIcon: boolean; screenshots?: number }; lazy?: boolean } = $props();
  let broken = $state(false);
  let colour = $state("");
  $effect(() => {
    if (!app.hasIcon) return;
    let current = true;
    void logoColour(iconUrl(app.id)).then((found) => { if (current) colour = found; });
    return () => (current = false);
  });
</script>

<span class="picture" class:coloured={colour} style:--app-colour={colour || null}>
  {#if app.screenshots && !broken}
    <img src={screenshotUrl(app.id, 0)} alt="" loading={lazy ? "lazy" : undefined} onerror={() => (broken = true)} />
  {:else}
    <AppTile id={app.id} name={app.name} hasIcon={app.hasIcon} size={64} />
  {/if}
</span>

<style>
  .picture {
    position: relative;
    display: grid;
    place-items: center;
    width: 100%;
    aspect-ratio: 16 / 10;
    overflow: hidden;
    background: var(--enz-surface-alt);
  }
  .coloured { background: linear-gradient(145deg, color-mix(in srgb, var(--app-colour) 78%, white), var(--app-colour)); }
  img {
    position: absolute;
    left: 7%;
    top: 11%;
    width: 93%;
    height: 89%;
    object-fit: cover;
    object-position: left top;
    border-start-start-radius: var(--enz-shape-row);
    background: var(--enz-surface);
    box-shadow: 0 6px 22px rgb(0 0 0 / 0.38);
  }
</style>
