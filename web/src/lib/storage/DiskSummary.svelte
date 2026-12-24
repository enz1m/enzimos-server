<script lang="ts">
  // Disks in short: what needs a look comes first, the rest stays small.
  import { bytes } from "../format";
  import { t } from "../i18n";
  import { Button, Icon } from "../ui";
  import DisksFine from "./DisksFine.svelte";
  import DriveIcon from "./DriveIcon.svelte";
  import { lost, troubled, worstFirst, type DiskEntry } from "./standing";
  import { diskReason } from "./standing-text";

  let { disks, onshow }: { disks: DiskEntry[]; onshow: (disk: DiskEntry) => void } = $props();

  // Beside a bad disk, more good ones than this are only counted.
  const MINIS = 12;
  // With nothing bad there is room for up to two short rows of pictures.
  const PICTURES = 14;
  const bad = $derived(worstFirst(disks.filter(troubled)));
  const unknown = $derived(disks.filter((d) => d.standing === "unknown"));
  const good = $derived(disks.filter((d) => d.standing === "good"));
  const pictured = $derived(bad.length ? [] : good.length > PICTURES ? good.slice(0, PICTURES - 1) : good);
  const title = (d: DiskEntry) => (d.standing === "missing" ? t("disk-look-missing", { pool: d.pool ?? "" }) : t(`disk-look-${d.standing}`, { name: d.name }));
</script>

<div class="summary">
  {#if bad.length}
    <div class="bad">
      {#each bad as d (d.key)}
        <div class="alert" class:lost={lost(d)}>
          <DriveIcon disk={d.look} size={bad.length === 1 ? 44 : 32} named />
          <span class="who">
            <strong>{title(d)}</strong>
            <small>{[d.standing === "missing" ? d.name : "", d.sizeBytes ? bytes(d.sizeBytes, 0) : "", d.tag, d.temperatureCelsius != null ? `${d.temperatureCelsius} °C` : ""].filter(Boolean).join(" · ")}</small>
            <small class="why">{diskReason(d)}</small>
          </span>
          <Button size="md" onclick={() => onshow(d)}>{t(d.standing === "missing" ? "disk-show-pool" : "disk-show")}</Button>
        </div>
      {/each}
    </div>
  {/if}
  {#if good.length || unknown.length}
    <div class="rest" class:beside={bad.length > 0}>
      {#if good.length}<DisksFine count={good.length} others={bad.length + unknown.length > 0} />{/if}
      {#if bad.length && good.length && good.length <= MINIS}
        <div class="minis">
          {#each good as d (d.key)}
            <span title={d.name}>
              <DriveIcon disk={d.look} size={28} named />
              <small>{d.sizeBytes ? bytes(d.sizeBytes, 0) : ""}</small>
              <small>{d.asleep ? t("overview-bay-sleep") : d.temperatureCelsius != null ? `${d.temperatureCelsius}°` : ""}</small>
            </span>
          {/each}
        </div>
      {/if}
      {#if pictured.length}
        <div class="pictures">
          {#each pictured as d (d.key)}
            <span title={[d.name, d.tag].filter(Boolean).join(" ")}>
              <DriveIcon disk={d.look} size={28} named />
              {#if d.asleep}
                <small><Icon name="moon" size={12} /><span class="sr-only">{t("overview-bay-sleep")}</span></small>
              {:else}
                <small>{d.temperatureCelsius != null ? `${d.temperatureCelsius}°` : "–"}</small>
              {/if}
            </span>
          {/each}
          {#if good.length > pictured.length}<span class="more">+{good.length - pictured.length}</span>{/if}
        </div>
      {/if}
      {#if unknown.length}
        <p>{t("disks-unread", { count: unknown.length })} <small>{unknown.map((d) => [d.name, d.tag].filter(Boolean).join(" ")).join(", ")}</small></p>
      {/if}
    </div>
  {/if}
</div>

<style>
  .summary { display: grid; grid-template-columns: repeat(auto-fit, minmax(min(100%, 300px), 1fr)); gap: var(--enz-space-4); align-items: start; }
  .bad { display: flex; flex-direction: column; gap: var(--enz-space-3); min-width: 0; }
  .alert { display: flex; flex-wrap: wrap; align-items: center; gap: var(--enz-space-4); padding: var(--enz-space-5); border-radius: 12px; background: var(--enz-warning-soft); }
  .alert.lost { background: var(--enz-danger-soft); }
  .who { display: flex; flex: 1 1 150px; flex-direction: column; gap: 2px; min-width: 0; overflow-wrap: anywhere; }
  .who strong { font-size: var(--enz-text-body); font-weight: var(--enz-weight-semibold); line-height: 1.25; }
  small { font-size: var(--enz-text-label); color: var(--enz-text-muted); }
  .why { color: var(--enz-tone-warning-fg); }
  .lost .why { color: var(--enz-tone-error-fg); }
  .rest { display: flex; flex-direction: column; gap: var(--enz-space-4); min-width: 0; }
  .rest.beside { padding: var(--enz-space-4) var(--enz-space-5); border-radius: 12px; background: var(--enz-background); }
  .rest p { margin: 0; font-size: var(--enz-text-footnote); overflow-wrap: anywhere; }
  .minis { display: grid; grid-template-columns: repeat(6, minmax(0, 1fr)); gap: var(--enz-space-3) var(--enz-space-2); }
  .minis span { display: flex; flex-direction: column; align-items: center; min-width: 0; }
  .minis small { font-variant-numeric: tabular-nums; white-space: nowrap; }
  .pictures { display: grid; grid-template-columns: repeat(auto-fill, minmax(34px, 1fr)); gap: var(--enz-space-3) 4px; }
  .pictures > span { display: flex; flex-direction: column; align-items: center; gap: 2px; }
  .pictures small { display: flex; align-items: center; min-height: 1.4em; font-variant-numeric: tabular-nums; white-space: nowrap; }
  .sr-only { position: absolute; width: 1px; height: 1px; overflow: hidden; clip-path: inset(50%); }
  .pictures .more { justify-content: center; font-size: var(--enz-text-footnote); font-weight: var(--enz-weight-semibold); color: var(--enz-text-muted); }
</style>
