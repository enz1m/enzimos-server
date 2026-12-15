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
  {@html icons[name] ?? ""}
</svg>

<style>
  .icon { flex: none; display: block; }
</style>
