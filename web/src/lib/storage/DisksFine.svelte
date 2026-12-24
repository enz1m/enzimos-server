<script lang="ts">
  // The one line for disks that need nothing.
  import type { Snippet } from "svelte";
  import { t } from "../i18n";
  import { Icon } from "../ui";

  let { count, others = false, children }: { count: number; others?: boolean; children?: Snippet } = $props();
</script>

<div class="fine">
  <Icon name="circle-check" size={16} />
  <strong>{t(others ? "disks-fine-others" : "disks-fine", { count })}</strong>
  {@render children?.()}
</div>

<style>
  .fine { display: flex; align-items: center; gap: var(--enz-space-3); min-height: 28px; }
  .fine strong { flex: 1; font-size: var(--enz-text-body); font-weight: var(--enz-weight-semibold); }
  .fine > :global(svg) { flex: none; color: var(--enz-tone-success-fg); }
</style>
