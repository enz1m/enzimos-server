<script lang="ts">
  // A figure in the top bar: an icon with a tiny bar beside it. The label says
  // the same in words, for the tooltip and for screen readers.
  import Icon from "./Icon.svelte";

  let { icon, label, percent, tone = "accent", onclick }: {
    icon: string;
    label: string;
    /** 0 to 100. null while the figure is on its way; leave out when there is none. */
    percent?: number | null;
    tone?: "accent" | "warning" | "error";
    onclick?: () => void;
  } = $props();
</script>

<button type="button" class="indicator {tone}" aria-label={label} title={label} {onclick}>
  <Icon name={icon} size={14} />
  {#if percent !== undefined}<span class="track"><span style:transform="translateY({100 - (percent ?? 0)}%)"></span></span>{/if}
</button>

<style>
  .indicator {
    display: inline-flex;
    flex: none;
    align-items: center;
    gap: 5px;
    height: 26px;
    padding: 0 6px;
    border: 0;
    border-radius: 7px;
    background: transparent;
    color: var(--enz-text-muted);
    cursor: pointer;
  }
  .indicator:hover { background: var(--enz-overlay-hover); }
  .indicator:active { background: var(--enz-overlay-pressed); }
  .indicator:focus-visible { outline: 2px solid var(--enz-accent); outline-offset: -1px; }
  .track { width: 4px; height: 16px; overflow: hidden; border-radius: 2px; background: var(--enz-meter-track); }
  .track span { display: block; height: 100%; border-radius: 2px; background: var(--enz-accent); }
  .warning { color: var(--enz-tone-warning-fg); }
  .warning .track span { background: var(--enz-rating); }
  .error { color: var(--enz-tone-error-fg); }
  .error .track span { background: var(--enz-danger); }
  @media (max-width: 720px) { .indicator { height: 36px; padding: 0 4px; } }
</style>
