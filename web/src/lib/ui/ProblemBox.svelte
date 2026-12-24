<script lang="ts">
  // One problem in one box: what is wrong, one clear next step, and the
  // other choices behind "Other options". Put every warning in the text;
  // "Details" is closed and only for what nobody has to read.
  import type { Snippet } from "svelte";
  import { t } from "../i18n";
  import Icon from "./Icon.svelte";

  let {
    tone = "warning",
    icon = "triangle-alert",
    textId,
    children,
    details,
    action,
    others,
  }: {
    tone?: "warning" | "danger";
    icon?: string;
    textId?: string;
    children: Snippet;
    details?: Snippet;
    action?: Snippet;
    others?: Snippet;
  } = $props();
  let open = $state(false);
  let detailsOpen = $state(false);
  const id = $props.id();
</script>

<div class="problem {tone}">
  <Icon name={icon} size={16} />
  <div class="body">
    <div class="text" id={textId}>{@render children()}</div>
    {#if details}
      <button type="button" class="toggle" aria-expanded={detailsOpen} aria-controls="{id}-details" onclick={() => (detailsOpen = !detailsOpen)}>
        {t("problem-details")}<span class:up={detailsOpen}><Icon name="chevron-down" size={14} /></span>
      </button>
      {#if detailsOpen}<div class="text" id="{id}-details">{@render details()}</div>{/if}
    {/if}
    {#if action || others}
      <div class="actions">
        {@render action?.()}
        {#if others}
          <button type="button" class="toggle" aria-expanded={open} aria-controls={id} onclick={() => (open = !open)}>
            {t("other-options")}<span class:up={open}><Icon name="chevron-down" size={14} /></span>
          </button>
        {/if}
      </div>
    {/if}
    {#if others && open}<div class="actions" {id}>{@render others()}</div>{/if}
  </div>
</div>

<style>
  .problem { display: flex; align-items: flex-start; gap: var(--enz-space-4); padding: var(--enz-space-5) var(--enz-space-6); border-radius: var(--enz-radius-lg); font-size: var(--enz-text-footnote); line-height: 1.45; }
  .problem > :global(svg) { flex: none; margin-top: 2px; }
  .warning { background: var(--enz-warning-soft); color: var(--enz-tone-warning-fg); }
  .danger { background: var(--enz-danger-soft); color: var(--enz-tone-error-fg); }
  .body { display: flex; flex: 1; flex-direction: column; gap: var(--enz-space-4); min-width: 0; }
  .text { display: flex; flex-direction: column; gap: 2px; overflow-wrap: anywhere; }
  .text + .toggle { align-self: flex-start; margin: calc(-1 * var(--enz-space-3)) 0 calc(-1 * var(--enz-space-2)) -6px; }
  .actions { display: flex; flex-wrap: wrap; align-items: center; gap: var(--enz-space-3); }
  .toggle { display: inline-flex; align-items: center; gap: 4px; min-height: 28px; padding: 0 6px; border: 0; border-radius: var(--enz-radius-md); background: none; color: inherit; font: inherit; font-weight: var(--enz-weight-semibold); cursor: pointer; }
  .toggle span { display: inline-flex; }
  .toggle .up { rotate: 180deg; }
  .toggle:hover { text-decoration: underline; }
</style>
