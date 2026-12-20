<script lang="ts">
  import type { Snippet } from "svelte";
  import IconButton from "./IconButton.svelte";

  // The window layout of every screen: sidebar, toolbar with a centred search,
  // and a full-width scroller around a capped content column. Below 960 px
  // the sidebar narrows; below 720 px it becomes a drawer behind a button.
  let {
    sidebar,
    leading,
    center,
    trailing,
    flush = false,
    children,
  }: { sidebar: Snippet; leading?: Snippet; center?: Snippet; trailing?: Snippet; flush?: boolean; children: Snippet } = $props();
  let drawerOpen = $state(false);
</script>

<div class="shell" class:drawer-open={drawerOpen}>
  <div class="sidebar">{@render sidebar()}</div>
  <button type="button" class="scrim" aria-label="Close navigation" tabindex="-1" onclick={() => (drawerOpen = false)}></button>
  <div class="main">
    <div class="toolbar">
      <div class="start">
        <span class="menu"><IconButton icon="menu" label="Navigation" onclick={() => (drawerOpen = !drawerOpen)} /></span>
        {#if leading}{@render leading()}{/if}
      </div>
      <div class="center">{#if center}{@render center()}{/if}</div>
      <div class="end">{#if trailing}{@render trailing()}{/if}</div>
    </div>
    <div class="scroller" class:flush>
      <div class="content" class:flush>{@render children()}</div>
    </div>
  </div>
</div>

<style>
  .shell { display: flex; height: 100vh; overflow: hidden; }
  .sidebar { display: flex; flex: none; }
  .sidebar > :global(*) { flex: 1; }
  .main { flex: 1; display: flex; flex-direction: column; min-width: 0; }
  .toolbar {
    display: grid;
    grid-template-columns: 1fr minmax(240px, 420px) 1fr;
    align-items: center;
    gap: var(--enz-space-4);
    height: var(--enz-toolbar-height);
    padding: 0 var(--enz-space-8);
  }
  .start, .end { display: flex; align-items: center; gap: var(--enz-space-2); }
  .end { justify-content: flex-end; }
  .center { display: flex; justify-content: center; }
  .center > :global(*) { width: 100%; }
  .scroller { flex: 1; overflow-y: auto; }
  .scroller.flush { overflow: hidden; display: flex; flex-direction: column; min-height: 0; }
  .content {
    display: flex;
    flex-direction: column;
    gap: var(--enz-space-12);
    max-width: 920px;
    padding: var(--enz-space-6) var(--enz-space-10) var(--enz-space-15);
  }
  .content.flush {
    max-width: none;
    padding: 0;
    gap: 0;
    flex: 1;
    min-height: 0;
  }
  .menu, .scrim { display: none; }

  @media (max-width: 960px) {
    .sidebar { --enz-sidebar-width: 220px; }
    .content { padding-inline: var(--enz-space-10); }
  }
  @media (max-width: 720px) {
    .menu { display: contents; }
    .toolbar { grid-template-columns: auto 1fr auto; padding: 0 var(--enz-space-4); }
    .sidebar {
      position: fixed;
      inset: 0 auto 0 0;
      z-index: 20;
      transform: translateX(-100%);
      visibility: hidden;
      transition: transform var(--enz-motion-normal) ease, visibility 0s linear var(--enz-motion-normal);
    }
    .drawer-open .sidebar {
      transform: none;
      visibility: visible;
      box-shadow: var(--enz-elevation-4);
      transition: transform var(--enz-motion-normal) ease;
    }
    .drawer-open .scrim { display: block; position: fixed; inset: 0; z-index: 19; border: 0; background: var(--enz-overlay); }
    .content { padding: var(--enz-space-4) var(--enz-space-8) var(--enz-space-13); gap: var(--enz-space-11); }
  }
</style>
