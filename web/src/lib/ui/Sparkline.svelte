<script lang="ts">
  // A small area chart of recent values, 0 to `max`, newest on the right,
  // filled with a fade as enzUI's area sparkline is.
  let { values, max = 100, label }: { values: number[]; max?: number; label: string } = $props();
  const WIDTH = 120;
  const HEIGHT = 36;
  const id = $props.id();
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
  <defs>
    <linearGradient id="fade-{id}" x1="0" y1="0" x2="0" y2="1">
      <stop offset="0" stop-color="var(--enz-accent)" stop-opacity="0.25" />
      <stop offset="1" stop-color="var(--enz-accent)" stop-opacity="0" />
    </linearGradient>
  </defs>
  {#if values.length > 1}
    <polygon points="0,{HEIGHT} {points} {WIDTH},{HEIGHT}" fill="url(#fade-{id})" />
    <polyline {points} class="line" />
  {/if}
</svg>

<style>
  svg { display: block; width: 100%; height: 36px; }
  .line { fill: none; stroke: var(--enz-accent); stroke-width: 1.5; vector-effect: non-scaling-stroke; }
</style>
