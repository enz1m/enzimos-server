<script lang="ts" module>
  import type { Source } from "../settings/cloudRestore";

  // Only ZFS says what a folder holds. A sum without the rest would mislead.
  export const sum = (items: Source[]) => (items.length && items.every((s) => s.bytes != null) ? items.reduce((n, s) => n + s.bytes!, 0) : null);
</script>

<script lang="ts">
  import { bytes } from "../format";
  import { t } from "../i18n";
  import { Icon } from "../ui";
  import { archivePool, backupHomes, homeLabel } from "../storage/homes";
  import { sourceName } from "./model";

  let { except = $bindable(), sources, failed = false, stops = true, config = true }: { except: string[]; sources: Source[]; failed?: boolean; /** Apps stop for a moment, which only a plan for everything does. */ stops?: boolean; /** The settings and accounts can be ticked too. */ config?: boolean } = $props();
  let unfolded = $state("");

  const has = (kinds: string[]) => sources.filter((s) => kinds.includes(s.id.split(":")[0]));
  const groups = $derived([
    { id: "folders", icon: "folder", items: has(["share", "smart", "folder"]) },
    { id: "apps", icon: "package", items: has(["app", "custom"]) },
    { id: "vms", icon: "monitor", items: has(["vm"]) },
  ].filter((g) => g.items.length));

  function rows(items: Source[]) {
    const groups = new Map<string, { pool: string; name: string; sources: Source[] }>();
    for (const s of items) {
      const folder = /^(folder|smart|share):/.test(s.id);
      const root = folder ? s.path.match(/^\/srv\/pools\/([^/]+)/)?.[1] ?? "" : "";
      const copies = archivePool($backupHomes, s.id);
      const pool = copies ?? homeLabel($backupHomes, root);
      const key = copies ? "copies:" + pool : s.id;
      if (!groups.has(key)) groups.set(key, { pool, name: copies ? t("backup-app-copies") : sourceName(s), sources: [] });
      groups.get(key)!.sources.push(s);
    }
    return [...groups.values()].sort((a, b) => a.pool.localeCompare(b.pool));
  }

  function toggle(ids: string[], on: boolean) {
    except = on ? except.filter((id) => !ids.includes(id)) : [...new Set([...except, ...ids])];
  }
</script>

{#if failed}<p class="alert" role="alert">{t("ui-cloud-sources-failed")}</p>{/if}
{#each groups as g (g.id)}
  {@const grouped = rows(g.items)}
  {@const ids = g.items.map((s) => s.id)}
  {@const on = ids.filter((id) => !except.includes(id)).length}
  {@const size = sum(g.items.filter((s) => !except.includes(s.id)))}
  <div class="what">
    <label>
      <input type="checkbox" checked={on === ids.length} indeterminate={on > 0 && on < ids.length} onchange={(e) => toggle(ids, e.currentTarget.checked)} />
      <Icon name={g.icon} size={18} />
      <span class="text"><b>{t(`backup-setup-${g.id}`, { count: grouped.length })}</b><small>{g.id === "apps" && stops ? t("backup-setup-apps-help") : grouped.map(row => row.name).join(", ")}</small></span>
    </label>
    {#if size !== null}<small>{bytes(size)}</small>{/if}
    <button type="button" class="fold" aria-expanded={unfolded === g.id} aria-label={t("backup-setup-choose", { group: t(`backup-setup-${g.id}`, { count: grouped.length }) })} onclick={() => (unfolded = unfolded === g.id ? "" : g.id)}><Icon name="chevron-down" size={14} /></button>
  </div>
  {#if unfolded === g.id}
    <div class="items">
      {#each grouped as row, index (row.sources[0].id)}
        {@const keys = row.sources.map(s => s.id)}
        {@const count = keys.filter(id => !except.includes(id)).length}
        {@const total = sum(row.sources)}
        {#if row.pool && row.pool !== grouped[index - 1]?.pool}<small>{row.pool}</small>{/if}
        <label><input type="checkbox" checked={count === keys.length} indeterminate={count > 0 && count < keys.length} onchange={e => toggle(keys, e.currentTarget.checked)} /><span class="text">{row.name}</span>{#if total != null}<small>{bytes(total)}</small>{/if}</label>
      {/each}
    </div>
  {/if}
{/each}
{#if config}<div class="what">
  <label>
    <input type="checkbox" checked={!except.includes("config")} onchange={(e) => toggle(["config"], e.currentTarget.checked)} />
    <Icon name="settings" size={18} />
    <span class="text"><b>{t("backup-setup-settings")}</b><small>{t("backup-setup-settings-help")}</small></span>
  </label>
</div>
<small>{t("backups-excluded")}</small>{/if}

<style>
  .alert { margin: 0; padding: 8px 12px; border-radius: var(--enz-radius-md); background: var(--enz-danger-soft); color: var(--enz-tone-error-fg); font-size: var(--enz-text-footnote); }
  .text { flex: 1; display: grid; gap: 2px; min-width: 0; overflow-wrap: anywhere; }
  b { color: var(--enz-text); }
  small { color: var(--enz-text-muted); font-size: var(--enz-text-footnote); }
  .what { display: flex; align-items: center; gap: 12px; padding-bottom: var(--enz-space-5); border-bottom: 1px solid var(--enz-border); }
  .what label { flex: 1; display: flex; align-items: center; gap: 12px; min-width: 0; cursor: pointer; }
  .items { display: grid; gap: 10px; padding-left: 28px; }
  .items label { display: flex; align-items: center; gap: 10px; cursor: pointer; }
  .fold { display: grid; place-items: center; width: 28px; height: 28px; padding: 0; border: 0; border-radius: 50%; background: none; color: inherit; cursor: pointer; }
  .fold:hover { background: var(--enz-surface-hover); }
  .fold[aria-expanded="true"] :global(svg) { rotate: 180deg; }
</style>
