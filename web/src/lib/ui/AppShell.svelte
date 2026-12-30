<script lang="ts">
  import { t } from "../i18n";
  import type { Snippet } from "svelte";
  import Logo from "../brand/Logo.svelte";
  import IconButton from "./IconButton.svelte";

  // The window layout of every screen: one low bar over everything, below it the
  // sidebar and a full-width scroller around a capped content column. Below 960 px
  // the sidebar narrows; below 720 px it becomes a drawer behind a button.
  let {
    sidebar, route,
    status,
    trailing,
    panel,
    foot,
    flush = false,
    wide = false,
    children,
  }: { sidebar: Snippet; route?: string; /** Figures in the bar. */ status?: Snippet; /** Buttons at the end of the bar. */ trailing?: Snippet; /** At the end edge: beside the page where there is room, over it where there is not. */ panel?: Snippet; /** A bar below the page on a phone. */ foot?: Snippet; flush?: boolean; wide?: boolean; children: Snippet } = $props();
  let drawerOpen = $state(false);
  $effect(()=>{void route; drawerOpen=false});
</script>

<div class="shell" class:drawer-open={drawerOpen}>
  <header class="bar">
    <span class="menu"><IconButton icon="menu" label={t("ops-nav")} onclick={() => (drawerOpen = !drawerOpen)} /></span>
    <div class="brand"><Logo variant="horizontal" height={17} /></div>
    {#if status}<div class="status">{@render status()}</div>{/if}
    {#if trailing}<div class="tools">{@render trailing()}</div>{/if}
  </header>
  <div class="sidebar">{@render sidebar()}</div>
  <button type="button" class="scrim" aria-label={t("ops-close-nav")} tabindex="-1" onclick={() => (drawerOpen = false)}></button>
  <div class="scroller" class:flush class:beside={!!panel}>
    <div class="content" class:flush class:wide>{@render children()}</div>
  </div>
  {#if panel}<div class="panel">{@render panel()}</div>{/if}
  {#if foot}<div class="foot">{@render foot()}</div>{/if}
</div>

<style>
  .shell { --bar-height: 40px; display: grid; grid-template: var(--bar-height) minmax(0, 1fr) / auto minmax(0, 1fr) auto; height: 100vh; overflow: hidden; }
  .bar {
    position: relative;
    z-index: 21;
    display: flex;
    grid-column: 1 / -1;
    align-items: center;
    min-width: 0;
    padding: 0 var(--enz-space-6) 0 var(--enz-space-8);
    border-bottom: var(--enz-stroke-hairline) solid var(--enz-border);
    background: var(--enz-surface-alt);
  }
  .brand { flex: none; margin-inline-end: auto; opacity: 0.5; }
  .status { flex: none; }
  .tools { display: flex; flex: none; align-items: center; gap: var(--enz-space-3); }
  .tools::before { content: ""; width: 1px; height: 18px; margin-inline: var(--enz-space-4) var(--enz-space-1); background: var(--enz-border-strong); }
  .sidebar { display: flex; min-height: 0; }
  .sidebar > :global(*) { flex: 1; }
  .scroller { min-width: 0; overflow-y: auto; }
  .scroller.flush { overflow: hidden; display: flex; flex-direction: column; min-height: 0; }
  .content {
    display: flex;
    flex-direction: column;
    gap: var(--enz-space-12);
    max-width: 920px;
    padding: var(--enz-space-10) var(--enz-space-10) var(--enz-space-15);
  }
  .content.wide {
    max-width: 1360px;
    gap: var(--enz-space-8);
    padding: var(--enz-space-8) var(--enz-space-10) var(--enz-space-13);
  }
  .content.flush {
    max-width: none;
    padding: 0;
    gap: 0;
    flex: 1;
    min-height: 0;
  }
  .panel { display: flex; width: 460px; min-height: 0; border-inline-start: var(--enz-stroke-hairline) solid var(--enz-border); }
  .menu, .scrim, .foot { display: none; }

  @media (min-width: 1361px) and (max-width: 1680px) {
    .beside { --list-room: 270px; }
  }

  @media (max-width: 1360px) {
    .panel { position: fixed; inset: var(--bar-height) 0 0 auto; z-index: 18; max-width: 100%; box-sizing: border-box; box-shadow: var(--enz-elevation-4); }
  }

  @media (max-width: 960px) {
    .sidebar { --enz-sidebar-width: 220px; }
    .content { padding-inline: var(--enz-space-10); }
  }
  @media (max-width: 720px) {
    .shell { --bar-height: 48px; }
    .menu { display: block; margin-inline-end: var(--enz-space-3); }
    .bar { padding: 0 var(--enz-space-4); }
    /* Only the mark of the logo: it is as wide as it is high. */
    .brand { width: 17px; overflow: hidden; opacity: 0.75; }
    .tools { gap: var(--enz-space-2); margin-inline-start: var(--enz-space-2); }
    .tools::before { display: none; }
    .scroller { grid-column: 1 / -1; }
    .foot { display: flex; grid-column: 1 / -1; align-items: center; justify-content: space-between; padding: var(--enz-space-3) var(--enz-space-4) var(--enz-space-3) var(--enz-space-8); border-top: var(--enz-stroke-hairline) solid var(--enz-border); background: var(--enz-surface-alt); }
    .panel { inset-inline-start: 0; width: auto; border: 0; box-shadow: none; }
    .sidebar {
      position: fixed;
      inset: var(--bar-height) auto 0 0;
      z-index: 20;
      translate: -100% 0;
      visibility: hidden;
      transition: transform var(--enz-motion-normal) ease, visibility 0s linear var(--enz-motion-normal);
    }
    .drawer-open .sidebar {
      transform: translateX(100%);
      visibility: visible;
      box-shadow: var(--enz-elevation-4);
      transition: transform var(--enz-motion-normal) ease;
    }
    .drawer-open .scrim { display: block; position: fixed; inset: 0; z-index: 19; border: 0; background: var(--enz-overlay); }
    .content { padding: var(--enz-space-8) var(--enz-space-8) var(--enz-space-13); gap: var(--enz-space-11); }
  }
</style>
