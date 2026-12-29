<script lang="ts">
  import { onMount, tick } from "svelte";
  import FileActions from "./FileActions.svelte";
  import type { Action } from "./items";

  let { x, y, label, actions, onclose }: { x: number; y: number; label: string; actions: Action[]; onclose: () => void } = $props();

  let element = $state<HTMLDivElement>();
  let left = $state(0);
  let top = $state(0);

  onMount(() => {
    const before = document.activeElement as HTMLElement | null;
    const box = element!.getBoundingClientRect();
    left = Math.max(8, Math.min(x, innerWidth - box.width - 8));
    top = Math.max(8, Math.min(y, innerHeight - box.height - 8));
    void tick().then(() => element?.focus());
    return () => {
      if (!document.querySelector("dialog[open]") && (document.activeElement === document.body || element?.contains(document.activeElement))) before?.focus({ preventScroll: true });
    };
  });

  function onkeydown(e: KeyboardEvent) {
    const all = [...element!.querySelectorAll<HTMLElement>("[role=menuitem]")];
    const at = all.indexOf(document.activeElement as HTMLElement);
    const next = { ArrowDown: (at + 1) % all.length, ArrowUp: (at <= 0 ? all.length : at) - 1, Home: 0, End: all.length - 1 }[e.key];
    if (next !== undefined) all[next]?.focus();
    else if (e.key === "Escape" || e.key === "Tab") onclose();
    else return;
    e.preventDefault();
    e.stopPropagation();
  }
  const outside = (e: Event) => { if (!element?.contains(e.target as Node)) onclose(); };
</script>

<svelte:window onpointerdowncapture={outside} onscrollcapture={outside} onresize={onclose} onblur={onclose} />

<!-- svelte-ignore a11y_interactive_supports_focus -->
<div class="menu" role="menu" aria-label={label} tabindex="-1" bind:this={element} style:left="{left}px" style:top="{top}px" {onkeydown} oncontextmenu={(e) => e.preventDefault()}>
  <FileActions menu actions={actions.map((action) => ({ ...action, run: () => { onclose(); action.run(); } }))} />
</div>

<style>
  .menu { position: fixed; z-index: 30; display: flex; flex-direction: column; box-sizing: border-box; min-width: 220px; max-width: calc(100vw - 16px); max-height: calc(100dvh - 16px); padding: var(--enz-space-3); overflow-y: auto; border: var(--enz-stroke-hairline) solid var(--enz-border); border-radius: var(--enz-shape-popover); background: var(--enz-surface-elevated); box-shadow: var(--enz-elevation-4); }
  .menu:focus { outline: 0; }
</style>
