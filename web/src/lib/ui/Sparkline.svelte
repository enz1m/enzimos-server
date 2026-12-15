<script lang="ts">
  // A small line of recent values, 0 to `max`, newest on the right.
  let { values, max = 100, label }: { values: number[]; max?: number; label: string } = $props();
  const WIDTH = 120;
  const HEIGHT = 28;
  const points = $derived(
    values
      .map((v, i) => {
        const x = values.length < 2 ? WIDTH : (i / (values.length - 1)) * WIDTH;
        const y = HEIGHT - (Math.min(Math.max(v, 0), max) / max) * (HEIGHT - 2) - 1;
        return `${x.toFixed(1)},${y.toFixed(1)}`;
      })
      .join(" "),
  );
</script>

<svg viewBox="0 0 {WIDTH} {HEIGHT}" preserveAspectRatio="none" role="img" aria-label={label}>
  {#if values.length > 1}
    <polygon points="0,{HEIGHT} {points} {WIDTH},{HEIGHT}" class="area" />
    <polyline {points} class="line" />
  {/if}
</svg>

<style>
  svg { display: block; width: 100%; height: 28px; }
  .line { fill: none; stroke: var(--enz-accent); stroke-width: 1.5; vector-effect: non-scaling-stroke; }
  .area { fill: var(--enz-sidebar-selected-bg); stroke: none; }
</style>
