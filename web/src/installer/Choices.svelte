<script lang="ts" generics="T extends { value: string }">
  import type { Snippet } from "svelte";
  import { nextTabIndex } from "../lib/ui/tabs";

  // A list to choose one from: Tab reaches the chosen one, the arrow keys
  // choose. Native lists don't open on the server's own screen.
  let { options, value = $bindable(), label, tall = false, onchoose, item }: { options: T[]; value: string; label: string; tall?: boolean; onchoose?: () => void; item: Snippet<[T]> } = $props();
  let list: HTMLElement;

  function choose(option: T) {
    value = option.value;
    onchoose?.();
  }
  function move(event: KeyboardEvent, i: number) {
    const next = nextTabIndex(event.key, i, options.length);
    if (next === null) return;
    event.preventDefault();
    choose(options[next]);
    (list.children[next] as HTMLElement).focus();
  }
  $effect(() => {
    if (tall) list.querySelector("[aria-checked=true]")?.scrollIntoView({ block: "nearest" });
  });
</script>

<div class="choices" class:tall role="radiogroup" aria-label={label} bind:this={list}>
  {#each options as option, i (option.value)}
    {@const chosen = value === option.value}
    <button
      type="button"
      role="radio"
      aria-checked={chosen}
      tabindex={chosen || (i === 0 && !options.some((o) => o.value === value)) ? 0 : -1}
      onclick={() => choose(option)}
      onkeydown={(event) => move(event, i)}
    >
      <span class="dot"></span>
      <span class="body">{@render item(option)}</span>
    </button>
  {/each}
</div>

<style>
  .choices { display: flex; flex-direction: column; gap: var(--enz-space-3); }
  .tall { gap: 0; height: 174px; scrollbar-width: thin; padding: var(--enz-space-2); overflow-y: auto; border: var(--enz-stroke-hairline) solid var(--enz-field-border); border-radius: var(--enz-shape-card); }
  button {
    display: flex;
    align-items: center;
    gap: var(--enz-space-6);
    padding: var(--enz-space-6) var(--enz-space-7);
    border: 1px solid var(--enz-border);
    border-radius: var(--enz-shape-card);
    background: none;
    color: inherit;
    font: inherit;
    text-align: start;
    cursor: pointer;
  }
  button:hover { background: var(--enz-overlay-hover); }
  button[aria-checked="true"] { border-color: var(--enz-accent); background: var(--enz-accent-soft); }
  .tall button { flex: none; min-height: 34px; padding: var(--enz-space-2) var(--enz-space-5); border-color: transparent; border-radius: var(--enz-shape-row); }
  .dot { flex: none; width: 16px; height: 16px; border: 1.5px solid var(--enz-control-border); border-radius: 50%; }
  button[aria-checked="true"] .dot { border: 5px solid var(--enz-accent); }
  .tall .dot { display: none; }
  .body { flex: 1; min-width: 0; }
  button:focus-visible { outline-offset: 1px; }
  .tall button:focus-visible { outline-offset: -2px; }
</style>
