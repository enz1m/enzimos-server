<script lang="ts">
  import { t } from "../i18n";
  import { Button, Dialog, Icon } from "../ui";
  import type { Tried } from "./model";

  let { open = $bindable(false), tried, omitted }: { open?: boolean; tried: Tried; omitted: string[] } = $props();

  const result = $derived(tried.badCount ? "damaged" : omitted.length ? "saved" : "works");
  const rows = $derived([
    ...(["folders", "apps", "vms"] as const).flatMap((id) => {
      const n = tried[id];
      if (!n) return [];
      const all = n.good === n.of;
      return [{ id, all, text: id === "folders" && all ? t("backups-tried-files", { count: n.of }) : t("backups-tried-of", { good: n.good, total: n.of }) }];
    }),
    ...(tried.settings == null ? [] : [{ id: "server" as const, all: tried.settings, text: t(tried.settings ? "backups-tried-readable" : "backups-tried-unreadable") }]),
  ]);
</script>

<Dialog bind:open icon={result === "works" ? "check-check" : "triangle-alert"} title={t(`backups-tried-${result}`)}>
  <p>{t(`backups-tried-${result}-help`)}</p>
  <ul>
    {#each rows as r (r.id)}
      <li class:bad={!r.all}>
        <Icon name={r.all ? "circle-check" : "triangle-alert"} size={18} />
        <b>{r.id === "server" ? t("backup-setup-settings") : t(`backups-group-${r.id}`)}</b>
        <span>{r.text}</span>
      </li>
    {/each}
  </ul>
  {#if omitted.length}
    <p class="names">
      {#each omitted as name}<span>{t("backups-tried-omitted", { name })}</span>{/each}
    </p>
  {/if}
  {#if tried.bad?.length}
    <p class="names">
      {#each tried.bad as name}<span>{name}</span>{/each}
      {#if tried.badCount! > tried.bad.length}<span>{t("backups-tried-more", { count: tried.badCount! - tried.bad.length })}</span>{/if}
    </p>
  {/if}
  {#snippet actions()}<Button variant="primary" onclick={() => (open = false)}>{t("done")}</Button>{/snippet}
</Dialog>

<style>
  p { margin: 0; color: var(--enz-text-muted); }
  ul { margin: var(--enz-space-5) 0 0; padding: 0; list-style: none; }
  li { display: flex; align-items: center; gap: 12px; padding: 11px 0; border-top: 1px solid var(--enz-border); text-align: start; }
  li b { flex: 1; min-width: 0; font-weight: inherit; }
  li span { font-size: var(--enz-text-footnote); color: var(--enz-text-muted); }
  li > :global(.icon) { color: var(--enz-tone-success-fg); }
  .bad > :global(.icon) { color: var(--enz-tone-error-fg); }
  .names { display: grid; gap: 4px; max-height: 160px; margin-top: 8px; overflow: auto; font-size: var(--enz-text-footnote); text-align: start; overflow-wrap: anywhere; }
</style>
