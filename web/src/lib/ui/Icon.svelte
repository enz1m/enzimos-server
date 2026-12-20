<script lang="ts">
  import { icons } from "../icons/generated";

  let { name, size = 16, label }: { name: string; size?: number; label?: string } = $props();
</script>

<svg
  class="icon"
  width={size}
  height={size}
  viewBox="0 0 24 24"
  fill="none"
  stroke="currentColor"
  stroke-width="2"
  stroke-linecap="round"
  stroke-linejoin="round"
  role={label ? "img" : undefined}
  aria-label={label}
  aria-hidden={label ? undefined : "true"}
>
  {#if name === "wifi"}
    <path d="M2 8a16 16 0 0 1 20 0M5 12a11 11 0 0 1 14 0M8.5 16a5.5 5.5 0 0 1 7 0" />
    <circle cx="12" cy="20" r="1" />
  {:else}
    {@html icons[name] ?? ""}
  {/if}
</svg>

<style>
  .icon { flex: none; display: block; }
</style>
