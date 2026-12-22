<script lang="ts">
  import { request } from "../api/client";
  import { Button, Row, Section, SelectField } from "../ui";
  import { bytes } from "../format";
  import { describe } from "../errors";
  import { pollVisible } from "../poll";

  type Sample = { at: number } & Record<string, number>;
  const ranges = [{ value: "24h", label: "24 hours" }, { value: "7d", label: "7 days" }, { value: "30d", label: "30 days" }];
  let range = $state("24h"), metric = $state("CPU %");
  let samples = $state<Sample[]>([]), open = $state(false), busy = $state(false), error = $state("");
  let refresh = $state(0);
  $effect(() => {
    if (!open) return;
    let active = true;
    const windowName = range;
    void refresh;
    busy = true;
    error = "";
    request<{ samples: Sample[] }>("GET", "/history?window=" + windowName)
      .then(reply => {
        if (!active) return;
        samples = reply.samples;
        if (!samples.some(s => metric in s)) metric = keys[0] ?? "CPU %";
      })
      .catch(e => { if (active) error = describe(e); })
      .finally(() => { if (active) busy = false; });
    const stop = pollVisible(() => refresh++, 300000);
    return () => { active = false; stop(); };
  });
  const keys = $derived([...new Set(samples.flatMap(s => Object.keys(s)))].filter(k => k !== "at").sort());
  const points = $derived(samples.filter(s => metric in s));
  const high = $derived(Math.max(...points.map(s => s[metric]), 0));
  const scale = $derived(metric.endsWith("%") ? 100 : Math.max(1, high));
  const width = $derived((range === "24h" ? 1 : parseInt(range)) * 86400 / 120);
  const end = $derived(samples.at(-1)?.at ?? 0);
  const when = (at: number) => new Date(at * 1000).toLocaleString(undefined, { month: "short", day: "numeric", hour: "2-digit", minute: "2-digit" });
  const format = (v: number) => metric.endsWith("B/s") ? bytes(v) + "/s" : metric.endsWith(" B") ? bytes(v) : v.toFixed(1) + (metric.endsWith("%") ? "%" : " °C");
</script>

<Section title="System history" description="Five-minute and hourly averages, kept for up to 30 days.">
  {#snippet actions()}<Button variant="ghost" onclick={() => open = !open}>{open ? "Hide" : "Show history"}</Button>{/snippet}
  {#if open}
    <div class="history">
      <div class="fields">
        <SelectField label="Period" bind:value={range} options={ranges} />
        {#if keys.length}<SelectField label="Metric" bind:value={metric} options={keys.map(value => ({ value, label: value }))} />{/if}
      </div>
      {#if error}
        <Row title={error}>{#snippet trailing()}<Button onclick={() => refresh++}>Retry</Button>{/snippet}</Row>
      {:else if busy}
        <span>Loading history…</span>
      {:else if points.length}
        <div class="ends"><strong>{format(points[points.length - 1][metric])} · {when(points[points.length - 1].at)}</strong><span>Peak {format(high)}</span></div>
        <svg viewBox="0 0 600 100" preserveAspectRatio="none" role="img" aria-label={metric + " over " + range}>
          {#each points as sample}
            {@const h = Math.max(1, sample[metric] / scale * 98)}
            <rect x={595 - 5 * (end - sample.at) / width} y={100 - h} width="4" height={h}><title>{when(sample.at)} · {format(sample[metric])}</title></rect>
          {/each}
        </svg>
        <div class="ends"><span>{when(end - width * 119)}</span><span>{when(end)}</span></div>
      {:else}
        <span>Waiting for the first minute of readings.</span>
      {/if}
    </div>
  {/if}
</Section>
<style>
  .history { display: grid; padding: var(--enz-space-6); gap: var(--enz-space-5); }
  .fields { display: grid; grid-template-columns: repeat(auto-fit, minmax(140px, 1fr)); gap: var(--enz-space-4); }
  .ends { display: flex; justify-content: space-between; flex-wrap: wrap; gap: var(--enz-space-2); color: var(--enz-text-muted); font-size: var(--enz-text-footnote); }
  svg { width: 100%; height: 140px; fill: var(--enz-accent); border-bottom: 1px solid var(--enz-field-border); }
  rect:hover { opacity: 0.65; }
</style>
