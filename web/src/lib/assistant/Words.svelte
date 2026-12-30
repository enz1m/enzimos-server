<script lang="ts">
  import type { Block, Piece } from "./chat";

  let { blocks }: { blocks: Block[] } = $props();
</script>

{#snippet pieces(line: Piece[])}
  {#each line as piece, i (i)}{#if piece.bold}<b>{piece.text}</b>{:else if piece.code}<code>{piece.text}</code>{:else}{piece.text}{/if}{/each}
{/snippet}

{#each blocks as block, i (i)}
  {#if block.list}
    <svelte:element this={block.start ? "ol" : "ul"} start={block.start}>{#each block.lines as line, n (n)}<li>{@render pieces(line)}</li>{/each}</svelte:element>
  {:else}
    <p>{#each block.lines as line, n (n)}{#if n}<br />{/if}{@render pieces(line)}{/each}</p>
  {/if}
{/each}

<style>
  p, ol, ul { margin: 0; }
  ol, ul { padding-inline-start: var(--enz-space-9); }
  ol { display: flex; flex-direction: column; gap: var(--enz-space-3); }
  ol li::marker { color: var(--enz-text-muted); font-variant-numeric: tabular-nums; }
  b { font-weight: var(--enz-weight-semibold); }
  code { font-family: var(--enz-font-mono); font-size: var(--enz-text-monospace); }
</style>
