<script lang="ts">
  import { onMount } from "svelte";
  import { nextTabIndex } from "../ui/tabs";
  import type { TimelineDay } from "./model";

  let {
    days,
    selectedKey = $bindable(""),
    onselect,
  }: {
    days: TimelineDay[];
    selectedKey?: string;
    onselect?: (key: string) => void;
  } = $props();

  let stripEl: HTMLDivElement | undefined = $state();

  const hasAnyFailure = $derived(days.some((d) => d.hasFailure));

  const hasSelected = $derived(days.some((d) => d.key === selectedKey));
  function tabIndexFor(active: boolean, i: number): number {
    return active || (!hasSelected && i === 0) ? 0 : -1;
  }
  function onTabKey(event: KeyboardEvent, i: number) {
    const next = nextTabIndex(event.key, i, days.length);
    if (next === null) return;
    event.preventDefault();
    choose(days[next].key);
    const list = (event.currentTarget as HTMLElement).closest("[role=tablist]");
    const tabs = list?.querySelectorAll<HTMLElement>("[role=tab]");
    tabs?.[next]?.focus();
  }
  function choose(key: string) {
    selectedKey = key;
    onselect?.(key);
  }

  function scrollSelectedIntoView() {
    if (!stripEl || !selectedKey) return;
    const btn = stripEl.querySelector<HTMLButtonElement>(`[data-day="${CSS.escape(selectedKey)}"]`);
    if (!btn) return;
    const maxScroll = Math.max(0, stripEl.scrollWidth - stripEl.clientWidth);
    const targetLeft = btn.offsetLeft - (stripEl.clientWidth - btn.offsetWidth) / 2;
    stripEl.scrollLeft = Math.min(maxScroll, Math.max(0, targetLeft));
  }

  onMount(() => {
    scrollSelectedIntoView();
    requestAnimationFrame(scrollSelectedIntoView);
  });

  $effect(() => {
    void selectedKey;
    void days.length;
    queueMicrotask(scrollSelectedIntoView);
    requestAnimationFrame(scrollSelectedIntoView);
  });

  function nodeTone(day: TimelineDay): "failed" | "ok" | "empty" {
    if (day.hasFailure) return "failed";
    if (day.totalPoints > 0) return "ok";
    return "empty";
  }
</script>

<section class="timeline-card" aria-label="Recovery timeline">
  <div class="timeline-head">
    <span class="timeline-title">Recovery timeline</span>
    <div class="legend" aria-label="Backup layers">
      <span class="legend-item"><i class="pip snapshots"></i>Snapshots</span>
      <span class="legend-item"><i class="pip apps"></i>App Vault</span>
      <span class="legend-item"><i class="pip replication"></i>Replica</span>
      <span class="legend-item"><i class="pip cloud"></i>Cloud</span>
      {#if hasAnyFailure}
        <span class="legend-item failed-legend"><i class="pip failed"></i>Issue</span>
      {/if}
    </div>
  </div>

  <!-- Desktop horizontal track -->
  <div class="desktop-track" role="tablist" aria-label="Days">
    <div class="rail-line" aria-hidden="true"></div>
    {#each days as day, i (day.key)}
      {@const active = day.key === selectedKey}
      {@const tone = nodeTone(day)}
      <button
        type="button"
        role="tab"
        aria-selected={active}
        tabindex={tabIndexFor(active, i)}
        class="day-node"
        class:active
        class:failed={tone === "failed"}
        onclick={() => choose(day.key)}
        onkeydown={(e) => onTabKey(e, i)}
      >
        <span class="dot-wrap">
          <span class="dot" class:ok={tone === "ok"} class:failed={tone === "failed"} class:active></span>
        </span>
        <span class="day-label">{day.shortLabel}</span>
        <span class="pips" aria-hidden="true">
          <i class="pip snapshots" class:off={day.layers.snapshots === "none"} class:failed={day.layers.snapshots === "failed"}></i>
          <i class="pip apps" class:off={day.layers.apps === "none"} class:failed={day.layers.apps === "failed"}></i>
          <i class="pip replication" class:off={day.layers.replication === "none"} class:failed={day.layers.replication === "failed"}></i>
          <i class="pip cloud" class:off={day.layers.cloud === "none"} class:failed={day.layers.cloud === "failed"}></i>
        </span>
      </button>
    {/each}
  </div>

  <!-- Mobile thumb-friendly horizontally scrollable strip -->
  <div class="mobile-strip" bind:this={stripEl} role="tablist" aria-label="Days">
    {#each days as day, i (day.key)}
      {@const active = day.key === selectedKey}
      {@const tone = nodeTone(day)}
      <button
        type="button"
        role="tab"
        data-day={day.key}
        aria-selected={active}
        tabindex={tabIndexFor(active, i)}
        class="mobile-day"
        class:active
        class:failed={tone === "failed"}
        onclick={() => choose(day.key)}
        onkeydown={(e) => onTabKey(e, i)}
      >
        <span class="mobile-status">
          <span class="dot-sm" class:ok={tone === "ok"} class:failed={tone === "failed"} class:active></span>
        </span>
        <span class="mobile-label">{day.shortLabel}</span>
        <span class="pips" aria-hidden="true">
          <i class="pip snapshots" class:off={day.layers.snapshots === "none"} class:failed={day.layers.snapshots === "failed"}></i>
          <i class="pip apps" class:off={day.layers.apps === "none"} class:failed={day.layers.apps === "failed"}></i>
          <i class="pip replication" class:off={day.layers.replication === "none"} class:failed={day.layers.replication === "failed"}></i>
          <i class="pip cloud" class:off={day.layers.cloud === "none"} class:failed={day.layers.cloud === "failed"}></i>
        </span>
      </button>
    {/each}
  </div>
</section>

<style>
  .timeline-card {
    background: var(--enz-surface);
    border: 1px solid var(--enz-border);
    border-radius: var(--enz-shape-card);
    padding: 14px 18px 16px;
    display: flex;
    flex-direction: column;
    gap: 14px;
    min-width: 0;
    max-width: 100%;
  }

  .timeline-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 12px;
    flex-wrap: wrap;
  }

  .timeline-title {
    font-size: var(--enz-text-section);
    font-weight: var(--enz-weight-semibold);
    color: var(--enz-text);
  }

  .legend {
    display: flex;
    align-items: center;
    gap: 12px;
    flex-wrap: wrap;
    font-size: var(--enz-text-footnote);
    color: var(--enz-text-muted);
  }

  .legend-item {
    display: inline-flex;
    align-items: center;
    gap: 5px;
    white-space: nowrap;
  }

  .legend-item.failed-legend {
    color: var(--enz-tone-error-fg);
    font-weight: var(--enz-weight-medium);
  }

  /* Destination pip colors */
  .pip {
    display: inline-block;
    width: 6px;
    height: 6px;
    border-radius: 9999px;
    flex: none;
  }
  .pip.snapshots { background: var(--enz-accent); }
  .pip.apps { background: #7c3aed; }
  .pip.replication { background: #0f766e; }
  .pip.cloud { background: var(--enz-success); }
  .pip.failed { background: var(--enz-danger); }
  .pip.off { opacity: 0.16; }

  /* Desktop horizontal rail */
  .desktop-track {
    position: relative;
    display: grid;
    grid-auto-flow: column;
    grid-auto-columns: minmax(0, 1fr);
    align-items: start;
    gap: 4px;
  }

  .rail-line {
    position: absolute;
    left: 4%;
    right: 4%;
    top: 13px;
    height: 2px;
    background: var(--enz-border);
    pointer-events: none;
  }

  .day-node {
    position: relative;
    z-index: 1;
    appearance: none;
    border: 1px solid transparent;
    background: transparent;
    border-radius: var(--enz-radius-lg);
    padding: 4px 4px 8px;
    display: flex;
    flex-direction: column;
    align-items: center;
    gap: 6px;
    cursor: pointer;
    font: inherit;
    color: var(--enz-text-muted);
    transition: background var(--enz-motion-fast) ease, border-color var(--enz-motion-fast) ease;
  }

  .day-node:hover {
    background: var(--enz-overlay-hover);
    color: var(--enz-text);
  }

  .day-node:focus-visible {
    outline: var(--enz-stroke-focus-ring) solid var(--enz-focus-ring);
    outline-offset: 1px;
  }

  .day-node.active {
    background: var(--enz-accent-soft);
    border-color: color-mix(in srgb, var(--enz-accent) 30%, transparent);
    color: var(--enz-accent-ink-on-soft);
  }

  .day-node.failed:not(.active) {
    color: var(--enz-tone-error-fg);
  }

  .day-node.failed.active {
    background: var(--enz-danger-soft);
    border-color: color-mix(in srgb, var(--enz-danger) 35%, transparent);
    color: var(--enz-tone-error-fg);
  }

  .dot-wrap {
    height: 18px;
    display: flex;
    align-items: center;
    justify-content: center;
  }

  .dot {
    width: 10px;
    height: 10px;
    border-radius: 9999px;
    background: var(--enz-border-strong);
    box-shadow: 0 0 0 3px var(--enz-surface);
    transition: transform var(--enz-motion-fast) ease, box-shadow var(--enz-motion-fast) ease;
  }

  .dot.ok {
    background: var(--enz-success);
  }

  .dot.failed {
    background: var(--enz-danger);
    box-shadow: 0 0 0 4px var(--enz-danger-soft);
  }

  .dot.active {
    width: 12px;
    height: 12px;
    background: var(--enz-accent);
    box-shadow: 0 0 0 4px var(--enz-accent-soft);
  }

  .dot.failed.active {
    background: var(--enz-danger);
    box-shadow: 0 0 0 4px var(--enz-danger-soft);
  }

  .day-label {
    font-size: var(--enz-text-footnote);
    font-weight: var(--enz-weight-medium);
    white-space: nowrap;
  }

  .day-node.active .day-label,
  .day-node.failed .day-label {
    font-weight: var(--enz-weight-bold);
  }

  .pips {
    display: flex;
    align-items: center;
    justify-content: center;
    gap: 3px;
  }

  /* Mobile horizontal scroll strip */
  .mobile-strip {
    display: none;
  }

  @media (max-width: 720px) {
    .timeline-card {
      padding: 12px 14px 14px;
      gap: 10px;
    }

    .legend {
      gap: 8px 10px;
      font-size: var(--enz-text-label);
    }

    .desktop-track {
      display: none;
    }

    .mobile-strip {
      position: relative;
      display: flex;
      flex-wrap: nowrap;
      gap: 8px;
      overflow-x: auto;
      scroll-snap-type: x proximity;
      -webkit-overflow-scrolling: touch;
      padding: 2px 2px 6px;
      margin-inline: -2px;
      scrollbar-width: thin;
    }

    .mobile-day {
      flex: 0 0 auto;
      min-width: 68px;
      min-height: 68px;
      scroll-snap-align: center;
      appearance: none;
      border: 1px solid var(--enz-border);
      background: var(--enz-background);
      border-radius: var(--enz-radius-lg);
      padding: 8px 8px;
      display: flex;
      flex-direction: column;
      align-items: center;
      justify-content: center;
      gap: 6px;
      cursor: pointer;
      font: inherit;
      color: var(--enz-text-muted);
      transition: background var(--enz-motion-fast) ease, border-color var(--enz-motion-fast) ease;
    }

    .mobile-day:first-child {
      scroll-snap-align: start;
    }

    .mobile-day:last-child {
      scroll-snap-align: end;
    }

    .mobile-day.active {
      background: var(--enz-accent-soft);
      border-color: var(--enz-accent);
      color: var(--enz-accent-ink-on-soft);
    }

    .mobile-day.failed {
      border-color: color-mix(in srgb, var(--enz-danger) 45%, var(--enz-border));
      color: var(--enz-tone-error-fg);
    }

    .mobile-day.failed.active {
      background: var(--enz-danger-soft);
      border-color: var(--enz-danger);
      color: var(--enz-tone-error-fg);
    }

    .mobile-status {
      display: flex;
      align-items: center;
      justify-content: center;
      height: 10px;
    }

    .dot-sm {
      width: 8px;
      height: 8px;
      border-radius: 9999px;
      background: var(--enz-border-strong);
    }
    .dot-sm.ok { background: var(--enz-success); }
    .dot-sm.failed { background: var(--enz-danger); }
    .dot-sm.active { background: var(--enz-accent); }
    .dot-sm.failed.active { background: var(--enz-danger); }

    .mobile-label {
      font-size: var(--enz-text-footnote);
      font-weight: var(--enz-weight-semibold);
      white-space: nowrap;
    }
  }
</style>
