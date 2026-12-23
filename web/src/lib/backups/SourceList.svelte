<script lang="ts">
  import { t } from "../i18n";
  import type { Source } from "../settings/cloudRestore";

  let {
    selected = $bindable(),
    sources,
    unshared = [],
    failed = false,
    stops = false,
  }: { selected: string[]; sources: Source[]; unshared?: string[]; failed?: boolean; /** Apps stop while they are saved. */ stops?: boolean } = $props();

  const label = (source: Source) =>
    source.id.startsWith("smart:")
      ? `Smart · ${source.path}`
      : source.id
          .replace("share:", t("ui-cloud-share-prefix") + " · ")
          .replace("folder:", t("ui-cloud-folder-prefix") + " · ")
          .replace("vm:", t("ui-cloud-vm-prefix") + " · ")
          .replace(/^(app|custom):.*/, () => `${t("ui-cloud-app-prefix")} · ${name(source)}`);
  const isApp = (id: string) => /^(app|custom):/.test(id);
  const isVm = (id: string) => id.startsWith("vm:");
  const name = (source: Source) => source.name ?? source.id.slice(source.id.indexOf(":") + 1);
  // Kept in the list, so that saving the plan doesn't drop them unseen.
  const missing = $derived(selected.filter((id) => id !== "config" && !sources.some((s) => s.id === id)));
  const leftOut = $derived(sources.filter((s) => (isApp(s.id) || isVm(s.id)) && !selected.includes(s.id)).map(name));
</script>

<fieldset>
  <legend>{t("backups-what-to-save")}</legend>
  <div class="checks">
    <label><input type="checkbox" value="config" bind:group={selected} />{t("ui-cloud-encrypted-settings")}</label>
    {#each sources as source (source.id)}
      <label><input type="checkbox" value={source.id} bind:group={selected} />{label(source)}</label>
    {/each}
    {#each missing as id (id)}
      <label><input type="checkbox" value={id} bind:group={selected} />{isApp(id) ? t("backups-app-removed") : id.replace(/^(folder|vm|share):/, "")} · {t("ui-cloud-unavailable")}</label>
    {/each}
  </div>
  {#if failed}
    <p role="alert">{t("ui-cloud-sources-failed")}</p>
  {:else if !selected.some((id) => id !== "config")}
    <p role="status">{t("backups-only-settings")}</p>
  {/if}
  {#if !stops && selected.some(isApp)}<p>{t("backups-apps-live")}</p>{/if}
  {#if selected.some(isVm)}<p>{t("backups-vms-live")}</p>{/if}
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
