<script lang="ts">
  // Changing how a pool is built: a read cache, more space, one more disk,
  // a larger disk, a special vdev, removing a cache disk, deleting the pool.
  // Every change is planned by the server and reviewed before it runs.
  import {eligible,stable} from "./smart";
  import type { Pool } from "../api/generated/Pool";
  import type { StorageOverview } from "../api/generated/StorageOverview";
  import { bytes } from "../format";
  import { t } from "../i18n";
  import { Icon, TextField } from "../ui";
  import ChangeDialog from "./ChangeDialog.svelte";
  import { transportName } from "./roles";

  export type Mode = "cache" | "space" | "attach" | "upgrade" | "special" | "remove-cache" | "delete";
  let {
    open = $bindable(false),
    mode,
    pool,
    storage,
    target = "",
    onchanged,
  }: {
    open?: boolean;
    mode: Mode;
    pool: Pool;
    storage: StorageOverview;
    /** The cache disk to remove, or the vdev to attach to. */
    target?: string;
    onchanged: () => void;
  } = $props();

  // A cache and a special vdev only help on SSDs.
  const fastOnly = $derived(mode === "cache" || mode === "special");
  const empty = $derived(storage.disks.filter((d) => eligible(d) && (!fastOnly || !d.disk.rotational)));
  const members = $derived(storage.disks.filter((d) => pool.disks.includes(d.disk.id)));
  const dataVdevs = $derived(pool.vdevs.filter((v) => v.role === "data"));
  let chosen = $state<string[]>([]);
  let old = $state("");
  let confirmName = $state("");
  $effect(() => {
    if (open) {
      chosen = [];
      old = "";
      confirmName = "";
    }
  });
  const pick = (id: string) => (chosen = chosen.includes(id) ? chosen.filter((c) => c !== id) : [...chosen, id]);
  const pickOne = (id: string) => (chosen = [id]);
  // How many disks each change takes.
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
  const raidz = $derived(dataVdevs.find((v) => v.kind.startsWith("raidz")));
  const attachTo = $derived(target || (raidz ? raidz.name : (dataVdevs[0]?.name ?? "")));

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
        return confirmName === pool.name ? { operation: "pool-destroy", params: { name: pool.name, confirm: confirmName } } : null;
    }
  }
  const title = $derived(t(`pool-change-${mode}-title`, { name: pool.name }));
  const destructive = $derived(mode !== "remove-cache");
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
      <p class="hint">{t(`pool-change-${mode}-hint`, { name: pool.name, count: need.min })}</p>
      {#if mode === "special"}
        <p class="warning"><Icon name="triangle-alert" size={16} /><span>{t("pool-change-special-warning", { name: pool.name })}</span></p>
      {:else if mode === "space" && pool.layout === "single"}
        <p class="warning"><Icon name="triangle-alert" size={16} /><span>{t("pool-change-space-single-warning")}</span></p>
      {:else if mode === "delete"}
        <p class="warning"><Icon name="triangle-alert" size={16} /><span>{t("pool-change-delete-warning", { name: pool.name })}</span></p>
        <TextField label={t("pool-change-delete-type", { name: pool.name })} bind:value={confirmName} autocomplete="off" />
      {/if}
      {#if mode === "upgrade"}
        <fieldset>
          <legend>{t("pool-change-upgrade-old")}</legend>
          {#each members as d (d.disk.id)}
            <label class="disk">
              <input type="radio" name="old" checked={old === d.disk.id} onchange={() => (old = d.disk.id)} />
              <span class="model">{d.disk.model || d.disk.name}</span>
              <span class="detail">{[bytes(d.disk.sizeBytes), transportName(d.disk.transport), d.disk.serial, d.disk.id].filter(Boolean).join(" · ")}</span>
            </label>
          {/each}
        </fieldset>
      {/if}
      {#if mode !== "remove-cache" && mode !== "delete"}
        <fieldset>
          <legend>{mode === "upgrade" ? t("pool-change-upgrade-new") : mode === "special" ? t("pool-change-special-disks") : mode === "cache" ? t("pool-change-cache-disks") : t("pool-change-disks", { count: need.min })}</legend>
          {#if empty.length === 0}
            <p class="hint">{fastOnly ? t("pool-change-no-ssds") : t("pool-change-no-disks")}</p>
          {/if}
          {#each empty as d (d.disk.id)}
            <label class="disk">
              {#if need.max === 1}
                <input type="radio" name="new" checked={chosen.includes(d.disk.id)} onchange={() => pickOne(d.disk.id)} />
              {:else}
                <input type="checkbox" checked={chosen.includes(d.disk.id)} onchange={() => pick(d.disk.id)} />
              {/if}
              <span class="model">{d.disk.model || d.disk.name}{d.disk.rotational ? "" : ` · ${t("disk-kind-ssd")}`}</span>
              <span class="detail">{[bytes(d.disk.sizeBytes), transportName(d.disk.transport), d.disk.serial, d.disk.id].filter(Boolean).join(" · ")}</span>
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
  fieldset { margin: 0; padding: 0; border: 0; display: flex; flex-direction: column; gap: var(--enz-space-2); }
  legend { margin-bottom: var(--enz-space-3); font-size: var(--enz-text-footnote); font-weight: var(--enz-weight-medium); color: var(--enz-text-muted); }
  .disk { display: grid; grid-template-columns: auto 1fr; column-gap: var(--enz-space-4); align-items: center; padding: var(--enz-space-3) var(--enz-space-4); border-radius: var(--enz-shape-row); cursor: pointer; }
  .disk:hover { background: var(--enz-overlay-hover); }
  .disk .detail { grid-column: 2; font-size: var(--enz-text-label); color: var(--enz-text-muted); }
</style>
