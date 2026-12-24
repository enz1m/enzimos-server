<script lang="ts">
  // The disks of one pool: what needs a look comes first, good disks fold into one line.
  import { bytes } from "../format";
  import { t } from "../i18n";
  import { Badge, Button } from "../ui";
  import DisksFine from "./DisksFine.svelte";
  import DriveIcon from "./DriveIcon.svelte";
  import { driveKind } from "./drives";
  import { formatPowerOnHours } from "./pools";
  import { lost, troubled, worstFirst, type DiskEntry } from "./standing";
  import { diskReason } from "./standing-text";

  let { disks, onshow }: { disks: DiskEntry[]; onshow?: (disk: DiskEntry) => void } = $props();

  // More good disks than this beside a bad one are only counted.
  const ROWS = 8;
  let all = $state(false);
  const good = $derived(disks.filter((d) => d.standing === "good"));
  const rest = $derived(worstFirst(disks.filter((d) => d.standing !== "good")));
  const folds = $derived(good.length > 0 && (!rest.length || good.length > ROWS));
  const shown = $derived(folds && !all ? rest : [...rest, ...good]);
  const share = (temperature: number) => Math.min(100, Math.max(6, ((temperature - 20) / 40) * 100));
</script>

{#snippet row(d: DiskEntry)}
  <DriveIcon disk={d.look} size={36} />
  <span class="who">
    <strong>{d.name}</strong>
    <small>{[d.sizeBytes ? bytes(d.sizeBytes, 0) : "", d.standing === "missing" && !d.sizeBytes ? "" : t(`drive-kind-${driveKind(d.look)}`), d.tag].filter(Boolean).join(" · ")}</small>
    {#if d.standing !== "good"}<small class="why">{diskReason(d)}</small>{/if}
  </span>
  {#if d.role}<span class="cell"><small>{t("disk-role")}</small>{d.role}</span>{/if}
  {#if d.powerOnHours != null}<span class="cell"><small>{t("disk-running-for")}</small>{formatPowerOnHours(d.powerOnHours, t)}</span>{/if}
  {#if d.asleep}
    <span class="temperature">{t("disk-asleep")}</span>
  {:else if d.temperatureCelsius != null}
    <span class="bar"><i style:width="{share(d.temperatureCelsius)}%"></i></span>
    <span class="temperature">{d.temperatureCelsius} °C</span>
  {/if}
  <span class="state"><Badge tone={lost(d) ? "error" : troubled(d) ? "warning" : d.standing === "good" ? "success" : "neutral"}>{t(`disk-badge-${d.standing}`)}</Badge></span>
{/snippet}

<div class="disks">
{#if shown.length}
  <ul>
    {#each shown as d (d.key)}
      <li class:bad={troubled(d)} class:lost={lost(d)}>
        {#if onshow && d.standing !== "missing"}
          <button type="button" class="row" onclick={() => onshow(d)}>{@render row(d)}</button>
        {:else}
          <div class="row">{@render row(d)}</div>
        {/if}
      </li>
    {/each}
  </ul>
{/if}
{#if folds}
  <DisksFine count={good.length} others={rest.length > 0}>
    <Button variant="ghost" size="md" onclick={() => (all = !all)}>{t(all ? "disks-fold" : "disks-unfold")}</Button>
  </DisksFine>
{/if}
</div>

<style>
  .disks { container-type: inline-size; }
  ul { display: flex; flex-direction: column; margin: 0; padding: 0; list-style: none; }
  li { border-top: 1px solid var(--enz-border); }
  li:first-child, li.bad, li.bad + li { border-top-color: transparent; }
  li.bad { margin-block-end: var(--enz-space-2); border-radius: 10px; background: var(--enz-warning-soft); }
  li.lost { background: var(--enz-danger-soft); }
  .row { display: flex; align-items: center; gap: 14px; width: 100%; padding: 11px 10px; border: 0; border-radius: 10px; background: none; color: inherit; font: inherit; font-size: var(--enz-text-body); text-align: start; }
  button.row { cursor: pointer; }
  button.row:hover { background: var(--enz-surface-hover); }
  .who { display: flex; flex: 1; flex-direction: column; gap: 2px; min-width: 0; overflow-wrap: anywhere; }
  .who strong { font-weight: var(--enz-weight-semibold); line-height: 1.25; }
  small { font-size: var(--enz-text-label); color: var(--enz-text-muted); }
  .why { color: var(--enz-tone-warning-fg); }
  .lost .why { color: var(--enz-tone-error-fg); }
  .cell { display: flex; flex: none; flex-direction: column; gap: 1px; width: 88px; }
  .bar { flex: none; width: 84px; height: 5px; border-radius: 3px; background: var(--enz-meter-track); overflow: hidden; }
  .bar i { display: block; height: 100%; background: var(--enz-tone-success-fg); }
  .bad .bar i { background: var(--enz-tone-warning-fg); }
  .temperature { flex: none; min-width: 46px; font-weight: var(--enz-weight-semibold); font-variant-numeric: tabular-nums; text-align: end; white-space: nowrap; }
  .bad .temperature { color: var(--enz-tone-warning-fg); }
  .state { flex: none; min-width: 66px; text-align: end; }
  @container (max-width: 700px) {
    .bar { display: none; }
    .cell { width: 76px; }
  }
  @container (max-width: 460px) {
    .cell { display: none; }
    .state { min-width: 0; }
    .row { gap: 10px; padding-inline: 8px; }
  }
</style>
