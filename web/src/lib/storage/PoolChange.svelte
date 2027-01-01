<script lang="ts">
  // Changing how a pool is built: a read cache, more space, one more disk,
  // a larger disk, a special vdev, removing a cache disk, deleting the pool.
  // Every change is planned by the server and reviewed before it runs.
  import {distinctId,eligible,stable} from "./smart";
  import type { Pool } from "../api/generated/Pool";
  import type { StorageOverview } from "../api/generated/StorageOverview";
  import { untrack } from "svelte";
  import { bytes } from "../format";
  import { t } from "../i18n";
  import { Button, Icon } from "../ui";
  import ChangeDialog from "./ChangeDialog.svelte";
  import { transportName } from "./roles";
  import { driveName } from "./drives";
  import { isPoolClosed, isPoolLocked } from "./pools";

  export type Mode = "cache" | "space" | "attach" | "upgrade" | "special" | "remove-cache" | "delete" | "release" | "files-open" | "files-undo";
  let {
    open = $bindable(false),
    mode,
    pool,
    storage,
    target = "",
    onchanged,
    onreplace,
    onundo,
  }: {
    open?: boolean;
    mode: Mode;
    pool: Pool;
    storage: StorageOverview;
    target?: string;
    onchanged: () => void;
    onreplace?: (disk: string) => void;
    onundo?: () => void;
  } = $props();

  // The data disks whose files only the parity can still bring back.
  const lost = $derived(
    mode === "release" && pool.parity?.mode === "snapraid"
      ? pool.disks.filter((id) => id !== pool.parity?.disk && (!storage.disks.some((d) => d.disk.id === id) || (pool.replaceInterrupted && pool.replaceable.includes(id))))
      : [],
  );
  const lostNames = $derived(lost.map((id) => id.replace(/^(serial|wwn)-/, "")).join(", "));
  let giveUp = $state(false);
  const hint = $derived(
    mode !== "release" || pool.adopted ? `pool-change-${mode}-hint` : `pool-change-release-${isPoolClosed(pool) || isPoolLocked(pool) ? "closed" : "own"}-hint`,
  );

  // A cache and a special vdev only help on SSDs.
  const fastOnly = $derived(mode === "cache" || mode === "special");
  const members = $derived(storage.disks.filter((d) => pool.disks.includes(d.disk.id)));
  const dataVdevs = $derived(pool.vdevs.filter((v) => v.role === "data"));
  let chosen = $state<string[]>([]);
  let old = $state("");
  $effect(() => {
    if (open) {
      chosen = [];
      old = "";
      giveUp = false;
    }
  });
  // Data of apps is never opened along with other folders.
  const APP_FOLDERS = ["appdata", "system"];
  const shares = $derived(storage.shares.filter((s) => s.path.startsWith(`${pool.path}/`)));
  const holdsAppData = (path: string) => APP_FOLDERS.includes(path.slice(pool.path.length + 1).split("/")[0].toLowerCase());
  const appShares = $derived(shares.filter((s) => holdsAppData(s.path)));
  let opened = $state<string[]>([]);
  const opensAppData = $derived(appShares.some((s) => opened.includes(s.name)));
  $effect(() => {
    if (open && mode === "files-open") opened = untrack(() => shares.filter((s) => !holdsAppData(s.path)).map((s) => s.name));
  });
  function toggle(name: string) {
    const app = appShares.some((s) => s.name === name);
    if (opened.includes(name)) opened = opened.filter((n) => n !== name);
    else opened = app ? [name] : [...opened.filter((n) => !appShares.some((s) => s.name === n)), name];
  }
  const pick = (id: string) => (chosen = chosen.includes(id) ? chosen.filter((c) => c !== id) : [...chosen, id]);
  const pickOne = (id: string) => (chosen = [id]);
  const need = $derived.by(() => {
    if (mode === "special") return { min: 2, max: 3 };
    if (mode === "attach" || mode === "upgrade") return { min: 1, max: 1 };
    if (mode === "space") {
      const per = { single: 1, mirror: 2, raidz1: 3, raidz2: 4 }[pool.layout as string] ?? 1;
      return { min: per, max: pool.layout === "mirror" ? 2 : pool.layout === "single" ? 1 : 12 };
    }
    return { min: 1, max: 12 };
  });
  const enough = $derived(chosen.every(id=>empty.some(d=>d.disk.id===id)) && chosen.length >= need.min && chosen.length <= need.max);
  const usable = $derived(storage.disks.filter((d) => eligible(d) && (!fastOnly || !d.disk.rotational)));
  const raidz = $derived(dataVdevs.find((v) => v.kind.startsWith("raidz")));
  const attachTo = $derived(target || (raidz ? raidz.name : (dataVdevs[0]?.name ?? "")));

  // A new disk must be at least as large as the one it replaces or joins.
  const needed = $derived.by(() => {
    const joined = pool.vdevs.find((v) => v.name === attachTo)?.disks ?? [];
    const beside =
      mode === "upgrade" ? members.filter((d) => !old || d.disk.id === old)
      : mode === "attach" ? storage.disks.filter((d) => d.byId && joined.includes(d.byId))
      : [];
    return beside.length ? Math.min(...beside.map((d) => d.disk.sizeBytes)) : 0;
  });
  const empty = $derived(usable.filter((d) => d.disk.sizeBytes >= needed));

  function request() {
    switch (mode) {
      case "cache":
      case "space":
      case "special":
        return enough ? { operation: "pool-add", params: { pool: pool.name, role: mode === "space" ? "data" : mode, disks: chosen } } : null;
      case "attach":
        return enough && attachTo ? { operation: "pool-attach", params: { pool: pool.name, vdev: attachTo, disk: chosen[0] } } : null;
      case "upgrade":
        return enough && old ? { operation: "disk-replace", params: { pool: pool.name, old, new: chosen[0], upgrade: true } } : null;
      case "remove-cache":
        return { operation: "pool-remove-device", params: { pool: pool.name, disk: target } };
      case "delete":
        return { operation: "pool-destroy", params: { name: pool.name, confirm: pool.name } };
      case "release":
        return !lost.length || giveUp ? { operation: "array-release", params: { pool: pool.name, giveUp: lost } } : null;
      case "files-open":
        return opened.length ? { operation: "share-files-open", params: { pool: pool.name, shares: opened } } : null;
      case "files-undo":
        return { operation: "share-files-undo", params: { pool: pool.name } };
    }
  }
  const title = $derived(t(`pool-change-${mode}-title`, { name: pool.name }));
  const usesDisks = $derived(!["remove-cache", "delete", "release", "files-open", "files-undo"].includes(mode));
  const destructive = $derived(usesDisks || mode === "delete" || lost.length > 0);
</script>

<ChangeDialog guard={JSON.stringify(storage.disks.map(stable))}
  bind:open
  {title}
  confirm={t(`pool-change-${mode}-confirm`)}
  {destructive}
  done={t(`pool-change-${mode}-done`, { name: pool.name })}
  backgroundOnSteps={mode === "upgrade" ? ["resilvering", "balancing"] : undefined}
  backgroundNotice={t("pool-replace-background")}
  {request}
  ondone={onchanged}
>
  {#snippet form()}
    <div class="form">
      <p class="hint">{t(hint, { name: pool.name, count: need.min })}</p>
      {#if mode === "special"}
        <p class="warning"><Icon name="triangle-alert" size={16} /><span>{t("pool-change-special-warning", { name: pool.name })}</span></p>
      {:else if mode === "space" && pool.layout === "single"}
        <p class="warning"><Icon name="triangle-alert" size={16} /><span>{t("pool-change-space-single-warning")}</span></p>
      {:else if mode === "delete"}
        <p class="warning"><Icon name="triangle-alert" size={16} /><span>{t("pool-change-delete-warning", { name: pool.name })}</span></p>
      {:else if mode === "release"}
        {#if lost.length}
          <p class="warning"><Icon name="triangle-alert" size={16} /><span>{t("pool-change-release-lost", { count: lost.length, disks: lostNames })}</span></p>
          {#if onreplace}<div><Button variant="primary" icon="arrow-right-left" onclick={() => { open = false; onreplace(lost[0]); }}>{t("pool-replace")}</Button></div>{/if}
          <label class="give-up"><input type="checkbox" bind:checked={giveUp} /><span>{t("pool-change-release-give-up", { disks: lostNames })}</span></label>
        {/if}
        {#if pool.adopted}
          <p class="hint">{t(pool.kind === "array" ? "pool-change-release-permissions" : "pool-change-release-permissions-cache")}</p>
        {:else if pool.foreign && shares.length}
          <p class="hint">{t("pool-change-release-groups")}</p>
        {/if}
        {#if pool.encrypted && !pool.adopted}<p class="warning"><Icon name="info" size={16} /><span>{t("pool-change-release-key")}</span></p>{/if}
        {#if pool.filesOpened}
          <p class="warning"><Icon name="info" size={16} /><span>{t(pool.adopted ? "pool-change-release-opened" : "pool-change-release-opened-own")}</span></p>
          {#if onundo && !isPoolClosed(pool) && !isPoolLocked(pool)}<div><Button icon="history" onclick={onundo}>{t("pool-change-files-undo")}</Button></div>{/if}
        {/if}
        {#if pool.parity?.mode === "snapraid"}<p class="hint">{t("pool-change-release-parity")}</p>{/if}
      {/if}
      {#if mode === "upgrade"}
        <fieldset>
          <legend>{t("pool-change-upgrade-old")}</legend>
          {#each members as d (d.disk.id)}
            <label class="disk">
              <input type="radio" name="old" checked={old === d.disk.id} onchange={() => (old = d.disk.id)} />
              <span class="model">{driveName(d.disk, t)}</span>
              <span class="detail">{[bytes(d.disk.sizeBytes), transportName(d.disk.transport), d.disk.serial, distinctId(d.disk)].filter(Boolean).join(" · ")}</span>
            </label>
          {/each}
        </fieldset>
      {/if}
      {#if mode === "files-open"}
        <fieldset>
          <legend>{t("pool-change-files-open-shares")}</legend>
          {#each shares as share (share.name)}
            <label class="disk">
              <input type="checkbox" checked={opened.includes(share.name)} onchange={() => toggle(share.name)} />
              <span class="model">{share.name}</span>
              {#if holdsAppData(share.path)}<span class="detail">{t("pool-change-files-open-app")}</span>{/if}
            </label>
          {/each}
        </fieldset>
        {#if opensAppData}
          <p class="warning"><Icon name="triangle-alert" size={16} /><span>{t("pool-change-files-open-app-warning")}</span></p>
        {/if}
      {/if}
      {#if usesDisks}
        <fieldset>
          <legend>{mode === "upgrade" ? t("pool-change-upgrade-new") : mode === "special" ? t("pool-change-special-disks") : mode === "cache" ? t("pool-change-cache-disks") : t("pool-change-disks", { count: need.min })}</legend>
          {#if empty.length === 0}
            <p class="hint">{usable.length ? t("pool-change-disks-too-small", { size: bytes(needed) }) : fastOnly ? t("pool-change-no-ssds") : t("pool-change-no-disks")}</p>
          {/if}
          {#each empty as d (d.disk.id)}
            <label class="disk">
              {#if need.max === 1}
                <input type="radio" name="new" checked={chosen.includes(d.disk.id)} onchange={() => pickOne(d.disk.id)} />
              {:else}
                <input type="checkbox" checked={chosen.includes(d.disk.id)} onchange={() => pick(d.disk.id)} />
              {/if}
              <span class="model">{driveName(d.disk, t)}{d.disk.rotational ? "" : ` · ${t("disk-kind-ssd")}`}</span>
              <span class="detail">{[bytes(d.disk.sizeBytes), transportName(d.disk.transport), d.disk.serial, distinctId(d.disk)].filter(Boolean).join(" · ")}</span>
            </label>
          {/each}
        </fieldset>
      {/if}
    </div>
  {/snippet}
</ChangeDialog>

<style>
  .form { display: flex; flex-direction: column; gap: var(--enz-space-6); color: var(--enz-text); }
  .hint { margin: 0; color: var(--enz-text-muted); }
  .warning { margin: 0; display: flex; gap: var(--enz-space-3); align-items: flex-start; padding: var(--enz-space-4) var(--enz-space-5); border-radius: var(--enz-shape-row); background: var(--enz-warning-soft); color: var(--enz-tone-warning-fg); }
  .warning :global(.icon) { flex: none; margin-top: 2px; }
  .give-up { display: flex; gap: var(--enz-space-3); align-items: center; cursor: pointer; }
  fieldset { margin: 0; padding: 0; border: 0; display: flex; flex-direction: column; gap: var(--enz-space-2); }
  legend { margin-bottom: var(--enz-space-3); font-size: var(--enz-text-footnote); font-weight: var(--enz-weight-medium); color: var(--enz-text-muted); }
  .disk { display: grid; grid-template-columns: auto 1fr; column-gap: var(--enz-space-4); align-items: center; padding: var(--enz-space-3) var(--enz-space-4); border-radius: var(--enz-shape-row); cursor: pointer; }
  .disk:hover { background: var(--enz-overlay-hover); }
  .disk .detail { grid-column: 2; font-size: var(--enz-text-label); color: var(--enz-text-muted); }
</style>
