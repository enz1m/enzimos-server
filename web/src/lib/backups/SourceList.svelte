<script lang="ts">
  import { t } from "../i18n";
  import type { Source } from "../settings/cloudRestore";

  let {
    selected = $bindable(),
    sources,
    customApps = [],
    unshared = [],
    failed = false,
  }: { selected: string[]; sources: Source[]; customApps?: string[]; unshared?: string[]; failed?: boolean } = $props();

  const label = (source: Source) =>
    source.id.startsWith("smart:")
      ? `Smart · ${source.path}`
      : source.id
          .replace("share:", t("ui-cloud-share-prefix") + " · ")
          .replace(/^app:.*/, () => `${t("ui-cloud-app-prefix")} · ${source.name ?? source.id.slice(4)}`);
  // Kept in the list, so that saving the plan doesn't drop them unseen.
  const missing = $derived(selected.filter((id) => id !== "config" && !sources.some((s) => s.id === id)));
  // Off-site backups can't save custom apps.
  const leftOut = $derived([
    ...sources.filter((s) => s.id.startsWith("app:") && !selected.includes(s.id)).map((s) => s.name ?? s.id.slice(4)),
    ...customApps,
  ]);
</script>

<fieldset>
  <legend>{t("backups-what-to-save")}</legend>
  <div class="checks">
    <label><input type="checkbox" value="config" bind:group={selected} />{t("ui-cloud-encrypted-settings")}</label>
    {#each sources as source (source.id)}
      <label><input type="checkbox" value={source.id} bind:group={selected} />{label(source)}</label>
    {/each}
    {#each missing as id (id)}
      <label><input type="checkbox" value={id} bind:group={selected} />{id.startsWith("app:") ? t("backups-app-removed") : id} · {t("ui-cloud-unavailable")}</label>
    {/each}
  </div>
  {#if failed}
    <p role="alert">{t("ui-cloud-sources-failed")}</p>
  {:else if !selected.some((id) => id !== "config")}
    <p role="status">{t("backups-only-settings")}</p>
  {/if}
  {#if selected.some((id) => id.startsWith("app:"))}<p>{t("backups-apps-live")}</p>{/if}
  {#if leftOut.length}<p>{t("backups-apps-left-out", { names: leftOut.join(", ") })}</p>{/if}
  {#if unshared.length}<p>{t("backups-folders-unshared", { names: unshared.join(", ") })}</p>{/if}
</fieldset>

<style>
  fieldset { display: grid; gap: var(--enz-space-4); min-width: 0; margin: 0; padding: 0; border: 0; }
  legend { padding: 0; margin-bottom: var(--enz-space-4); font-size: var(--enz-text-footnote); font-weight: var(--enz-weight-medium); color: var(--enz-text-muted); }
  .checks { display: grid; grid-template-columns: repeat(auto-fit, minmax(min(100%, 180px), 1fr)); gap: 8px 12px; }
  label { display: flex; align-items: center; gap: 8px; min-width: 0; overflow-wrap: anywhere; font-size: var(--enz-text-body); color: var(--enz-text); cursor: pointer; }
  p { margin: 0; font-size: var(--enz-text-footnote); color: var(--enz-text-muted); }
</style>
