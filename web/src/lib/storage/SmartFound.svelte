<script module lang="ts">
  import type { Revision } from "./smart";

  type Disk = { model: string; serial: string; sizeBytes: number; state?: string };
  export type FoundPool = {
    pool: string | null;
    name?: string;
    revision?: Revision;
    encrypted?: boolean;
    locked?: boolean;
    problem: string | null;
    disks: Disk[];
    left?: Disk[];
    states?: { newest: number | null; disks: Disk[] }[];
    folders?: string[];
    restore?: {
      digest: string;
      name: string;
      folders: { identity: { name: string }; share: string; previousVersions: boolean; people: { name: string; edit: boolean }[] }[];
      skipped: string[];
      omitted: string[];
    };
    needed?: string[];
    beyondRepair?: string[];
    recovery?: { missing: string[]; open: string[]; closed: string[]; older: string[]; changing: boolean } | null;
  };
</script>

<script lang="ts">
  import { validate } from "../ui/validation";
  // Smart pools of another server on the connected disks. Looking for them and
  // entering a recovery key change nothing on the disks.
  import { onMount } from "svelte";
  import { api } from "../api/client";
  import { describe } from "../errors";
  import { bytes } from "../format";
  import { dateLocale, t } from "../i18n";
  import { Button, TextField } from "../ui";

  let { only, chosen = $bindable() }: { /** Finish this import. */ only?: string; chosen?: FoundPool } = $props();

  let pools = $state<FoundPool[]>();
  let selected = $state("");
  let key = $state("");
  let error = $state("");
  let busy = $state(false);
  const current = $derived(pools?.find((p) => p.pool === selected && !p.problem));
  $effect(() => {
    chosen = current && !current.locked ? current : undefined;
  });

  const diskText = (d: Disk) => [d.model, bytes(d.sizeBytes), d.serial].filter(Boolean).join(" · ");
  const date = (seconds: number) => new Date(seconds * 1000).toLocaleString(dateLocale(), { dateStyle: "medium", timeStyle: "short" });

  async function look() {
    busy = true;
    error = "";
    try {
      const found = ((await api.smartForecast("found", {})) as { pools: FoundPool[] }).pools;
      pools = only ? found.filter((p) => p.pool === only) : found;
      const usable = pools.filter((p) => !p.problem);
      if (!usable.some((p) => p.pool === selected)) selected = usable.length === 1 ? (usable[0].pool ?? "") : "";
    } catch (e) {
      error = describe(e);
    } finally {
      busy = false;
    }
  }
  async function unlock(event?: Event) {
    event?.preventDefault();
    if (!current?.pool || !key.trim() || busy) return;
    busy = true;
    error = "";
    try {
      await api.unlockSmartPool(current.pool, key.trim());
      key = "";
    } catch (e) {
      error = describe(e);
      busy = false;
      return;
    }
    await look();
  }
  onMount(look);
</script>

{#if !pools}
  {#if busy}<p role="status">{t("smart-found-looking")}</p>{/if}
{:else}
  <p>{t(pools.length ? "smart-found-intro" : "smart-found-none")}</p>
  {#each pools as p}
    <div class="pool" class:chosen={p === current}>
      <label class:off={!!p.problem}>
        <input type="radio" name="found" value={p.pool} bind:group={selected} disabled={!!p.problem || busy} onchange={() => (key = error = "")} />
        <span>
          <strong>{p.name ?? t("smart-found-unknown")}</strong>
          <small>{[t("smart-found-disks", { count: p.disks.length }), p.encrypted ? t("pool-encrypted-badge") : ""].filter(Boolean).join(" · ")}</small>
        </span>
      </label>
      {#if p.problem === "missing"}
        <div class="problem">
          {t(p.disks.filter((d) => d.state === "missing").length === 1 ? "smart-found-no-folder" : "smart-found-no-folders")}
          {#if p.needed?.length}
            <p>{t("smart-found-needed", { names: p.needed.join(", ") })}</p>
          {/if}
          <p>{t("smart-found-keep-older")}</p>
        </div>
      {:else if p.problem}
        <p class="problem">{t(p.problem === "conflict" && !p.states?.length ? "smart-found-single-conflict" : "smart-found-problem-" + p.problem)}</p>
      {/if}
      {#if p.problem === "behind"}
        {#each p.disks.filter((d) => d.state === "behind") as disk}
          <p class="problem"><strong>{diskText(disk)}</strong> {t("smart-found-disconnect")}</p>
        {/each}
      {:else if !p.problem && p.recovery?.missing.length}
        <strong>{t(p.recovery.missing.length === 1 ? "smart-found-without" : "smart-found-without-many")}</strong>
      {/if}
      {#if !p.states?.length}
        <ul>
          {#each p.disks as d}
            <li>{diskText(d)}{#if d.state && d.state !== "ready"}<strong>{" · " + t("smart-found-state-" + d.state)}</strong>{/if}</li>
          {/each}
        </ul>
      {/if}
      {#each p.states ?? [] as group}
        <p>{group.newest === null ? t("smart-found-group-none") : t("smart-found-group", { date: date(group.newest) })}</p>
        <ul>{#each group.disks as d}<li>{diskText(d)}</li>{/each}</ul>
      {/each}
      {#if p.left?.length && !p.states?.length}
        <p>{t("smart-found-left")}</p>
        <ul>{#each p.left as d}<li>{diskText(d)}</li>{/each}</ul>
      {/if}
      {#if p.folders?.length}<p>{t("smart-found-folders", { names: p.folders.join(", ") })}</p>{/if}
      {#if p === current && p.locked}
        <form use:validate={() => !key.trim()} onsubmit={unlock}>
          <TextField label={t("smart-found-key")} hint={t("smart-found-key-hint")} type="password" autocomplete="off" bind:value={key} />
          <Button type="submit" disabled={busy} invalid={!key.trim()}>{t("pool-unlock-confirm")}</Button>
        </form>
      {/if}
    </div>
  {/each}
{/if}
{#if error}<p class="problem" role="alert">{error}</p>{/if}
{#if pools || error}<div><Button icon="refresh-cw" disabled={busy} onclick={look}>{t("smart-found-again")}</Button></div>{/if}

<style>
  p, ul { margin: 0; }
  ul { padding-inline-start: 18px; color: var(--enz-text-muted); }
  li strong { color: var(--enz-text); font-weight: 600; }
  .pool { display: flex; flex-direction: column; gap: 8px; padding: 12px; border: 1px solid var(--enz-border); border-radius: 10px; }
  .chosen { border-color: var(--enz-accent); background: var(--enz-accent-soft); }
  label { display: flex; align-items: flex-start; gap: 9px; cursor: pointer; }
  label.off { cursor: default; }
  label span { display: flex; flex-direction: column; min-width: 0; }
  label strong { color: var(--enz-text); font-weight: 600; }
  small { color: var(--enz-text-muted); font-size: var(--enz-text-footnote); }
  input { accent-color: var(--enz-accent); margin: 3px 0; flex-shrink: 0; }
  .problem { padding: 10px 12px; border-radius: 10px; color: var(--enz-text); background: var(--enz-warning-soft); }
  form { display: flex; flex-direction: column; align-items: flex-start; gap: 8px; }
  form > :global(.field) { align-self: stretch; }
</style>
