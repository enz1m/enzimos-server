<script lang="ts">
  // Colored OS squircle for a VM, inferred from VmOs + name/description.
  import type { VmOs } from "../api/generated/VmOs";
  import { Icon } from "../ui";
  import { osVisual } from "./vmHelpers";

  let {
    os,
    name,
    description = "",
    size = 34,
  }: {
    os: VmOs;
    name: string;
    description?: string;
    size?: number;
  } = $props();

  const visual = $derived(osVisual(os, name, description));
  const iconSize = $derived(Math.round(size * 0.56));
</script>

<span
  class="os-tile"
  style="width:{size}px;height:{size}px;background:{visual.bg};color:{visual.fg};"
  aria-hidden="true"
>
  {#if visual.glyph === "windows"}
    <svg width={iconSize} height={iconSize} viewBox="0 0 16 16" fill="currentColor">
      <rect x="1.5" y="1.5" width="5.8" height="5.8" rx="0.7" />
      <rect x="8.7" y="1.5" width="5.8" height="5.8" rx="0.7" />
      <rect x="1.5" y="8.7" width="5.8" height="5.8" rx="0.7" />
      <rect x="8.7" y="8.7" width="5.8" height="5.8" rx="0.7" />
    </svg>
  {:else if visual.glyph === "home-assistant"}
    <svg width={iconSize} height={iconSize} viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">
      <path d="M3 10.5 12 3l9 7.5" />
      <path d="M5 9.5V20h14V9.5" />
      <path d="M12 20v-7" />
      <circle cx="12" cy="11" r="1.4" fill="currentColor" stroke="none" />
      <path d="M9 15l3 2.5 3-2.5" />
    </svg>
  {:else if visual.glyph === "ubuntu"}
    <svg width={iconSize} height={iconSize} viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2">
      <circle cx="12" cy="12" r="6" />
      <circle cx="12" cy="4" r="1.8" fill="currentColor" stroke="none" />
      <circle cx="5.2" cy="16" r="1.8" fill="currentColor" stroke="none" />
      <circle cx="18.8" cy="16" r="1.8" fill="currentColor" stroke="none" />
    </svg>
  {:else if visual.glyph === "debian"}
    <svg width={iconSize} height={iconSize} viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round">
      <path d="M12 4a8 8 0 1 1-6.5 12.6" />
      <path d="M12 7.5a4.5 4.5 0 1 1-3.2 7.6" />
      <circle cx="12" cy="12" r="1.5" fill="currentColor" stroke="none" />
    </svg>
  {:else}
    <Icon name="monitor" size={iconSize} />
  {/if}
</span>

<style>
  .os-tile {
    display: inline-grid;
    place-items: center;
    border-radius: 10px;
    flex: none;
    box-shadow: inset 0 1px 0 rgb(255 255 255 / 0.18);
  }
</style>
