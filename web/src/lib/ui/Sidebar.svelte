<script lang="ts">
  import Logo from "../brand/Logo.svelte";
  import Icon from "./Icon.svelte";
  import type { SidebarGroup } from "./types";

  let {
    title,
    groups,
    preload,
    onselect,
    selected = $bindable(),
  }: { title: string; groups: SidebarGroup[]; selected: string; preload?: (page: string) => void; onselect?: (page: string) => void } = $props();

  $effect(() => {
    const next = groups.flatMap((group) => group.items).find((item) => item.id !== selected);
    if (!next || !preload || !window.requestIdleCallback) return;
    let idle: number | undefined;
    const delay = window.setTimeout(() => {
      idle = window.requestIdleCallback(() => preload?.(next.id));
    }, 1500);
    return () => {
      clearTimeout(delay);
      if (idle !== undefined) window.cancelIdleCallback(idle);
    };
  });
</script>

<nav class="sidebar" aria-label={title}>
  <div class="title">
    <Logo variant="horizontal" height={28} />
    <span class="server">{title}</span>
  </div>
  {#each groups as group, index (index)}
    {#if index > 0}<hr />{/if}
    {#if group.label}<div class="group">{group.label}</div>{/if}
    <ul>
      {#each group.items as item (item.id)}
        <li>
          <button
            type="button"
            class:selected={selected === item.id}
            aria-current={selected === item.id ? "page" : undefined}
            onpointerenter={() => preload?.(item.id)}
            onfocus={() => preload?.(item.id)}
            onclick={() => { selected = item.id; onselect?.(item.id); }}
          >
            <Icon name={item.icon} size={16} />
            <span class="label">{item.label}</span>
            {#if item.badge}<span class="badge">{item.badge}</span>{/if}
          </button>
        </li>
      {/each}
    </ul>
  {/each}
</nav>

<style>
  .sidebar {
    display: flex;
    flex-direction: column;
    gap: var(--enz-space-2);
    width: var(--enz-sidebar-width);
    padding: var(--enz-space-8) var(--enz-space-4);
    background: var(--enz-surface-alt);
    overflow-y: auto;
    scrollbar-width: thin;
  }
  .title { display: flex; flex-direction: column; gap: var(--enz-space-4); padding: var(--enz-space-4) var(--enz-space-6) var(--enz-space-6); }
  .server { color: var(--enz-text-muted); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .group { padding: var(--enz-space-4) var(--enz-space-6) var(--enz-space-2); font-size: var(--enz-text-label); font-weight: var(--enz-weight-semibold); color: var(--enz-text-muted); }
  hr { width: calc(100% - 2 * var(--enz-space-6)); margin: var(--enz-space-4) auto; border: 0; border-top: var(--enz-stroke-hairline) solid var(--enz-border); }
  ul { list-style: none; margin: 0; padding: 0; display: flex; flex-direction: column; gap: var(--enz-space-1); }
  button {
    display: flex;
    align-items: center;
    gap: var(--enz-space-5);
    width: 100%;
    height: var(--enz-sidebar-row-height);
    padding: 0 var(--enz-space-4);
    border: 0;
    border-radius: 8px;
    background: transparent;
    color: var(--enz-text-muted);
    font: inherit;
    font-weight: var(--enz-weight-medium);
    text-align: start;
    cursor: pointer;
  }
  button:hover { background: var(--enz-overlay-hover); }
  button:active { background: var(--enz-overlay-pressed); }
  .selected, .selected:hover { background: var(--enz-sidebar-selected-bg); color: var(--enz-sidebar-selected-ink); }
  .label { flex: 1; }
  .badge {
    min-width: 18px;
    padding: 0 var(--enz-space-3);
    border-radius: var(--enz-shape-badge);
    background: var(--enz-accent);
    color: #fff;
    font-size: var(--enz-text-label);
    text-align: center;
  }
</style>
