<script lang="ts">
  import { Icon, SearchField } from "../ui";

  import { onMount } from "svelte";
  import { t, dateLocale } from "../i18n";
  import { browserTimeZones } from "../timezones";

  let { value = $bindable(), available }: { value: string; available: string[] } = $props();
  let field = $state<HTMLButtonElement>();
  let pop = $state<HTMLDivElement>();
  let now = $state(new Date());
  onMount(() => {
    const timer = setInterval(() => now = new Date(), 15000);
    return () => clearInterval(timer);
  });
  const known = new Set(browserTimeZones());
  const zones = $derived(available.filter(z => z && (known.has(z) || z === value)).sort((a,b) => city(a).localeCompare(city(b))));
  function close() {
    pop?.hidePopover();
    field?.focus();
  }
  let query = $state("");

  const city = (z: string) => z.split("/").pop()!.replaceAll("_", " ");
  const place = (z: string) => z.split("/")[0];
  function clock(z: string) {
    try { return now.toLocaleTimeString(dateLocale(), { timeZone: z, hour: "2-digit", minute: "2-digit" }); }
    catch { return "—"; }
  }
  const shown = $derived(zones.filter((z) => z.replaceAll("_", " ").toLowerCase().includes(query.trim().toLowerCase())));
</script>

<span class="wrap">
  <button type="button" class="field" aria-haspopup="listbox" bind:this={field} aria-label={t("settings-time-zone") + " " + (value ? city(value) : t("zone-choose"))} onclick={() => pop?.togglePopover()}>{#if value}{city(value)}{:else}<span class="none">{t("zone-choose")}</span>{/if}<small>{value ? clock(value) : ""}</small><Icon name="chevron-down" size={14} /></button>
    <div class="pop" popover="auto" role="dialog" tabindex="-1" aria-label={t("settings-time-zone")} bind:this={pop} ontoggle={() => {
      if (!pop?.matches(":popover-open") || !field) return;
      query = "";
      const r = field.getBoundingClientRect();
      pop.style.left = Math.max(8, r.right - pop.offsetWidth) + "px";
      // Held at the edge beside the field, so a short list stays next to it.
      const room = innerHeight - r.bottom - 14;
      const below = room > 200 || r.top < 300;
      pop.style.top = below ? r.bottom + 6 + "px" : "auto";
      pop.style.maxHeight = below && room > 200 ? room + "px" : "";
      pop.style.bottom = below ? "auto" : innerHeight - r.top + 6 + "px";
      pop.querySelector("input")?.focus();
    }} onkeydown={(e) => {
      // The picker can stand in a form, which Enter would send.
      if (e.key !== "Enter" || !(e.target instanceof HTMLInputElement) || e.isComposing) return;
      e.preventDefault();
      if (query.trim() && shown[0]) { value = shown[0]; close(); }
    }}>
      <SearchField placeholder={t("zone-search")} bind:value={query} />
      <div class="list" role="listbox" aria-label={t("settings-time-zone")}>
        {#each shown as z (z)}
          <button type="button" role="option" onclick={() => { value = z; close(); }} aria-selected={z === value}><span>{city(z)}<small>{place(z)}</small></span><time>{clock(z)}</time></button>
        {:else}<p>{t("zone-empty")}</p>{/each}
      </div>
    </div>

</span>

<style>
  .wrap { position: relative; display: block; width: 100%; }
  .field { display: flex; align-items: center; gap: var(--enz-space-4); width: 100%; height: 32px; padding: 0 10px; border: 1px solid var(--enz-field-border); border-radius: var(--enz-shape-field); background: var(--enz-field); color: var(--enz-text); font: inherit; cursor: pointer; }
  .field small { margin-inline-start: auto; }
  .none { color: var(--enz-text-muted); }
  small { color: var(--enz-text-muted); font-size: var(--enz-text-label); }
  .pop { position: fixed; inset: auto; margin: 0; max-height: 85dvh; flex-direction: column; gap: var(--enz-space-4); width: 290px; max-width: 86vw; padding: var(--enz-space-5); border: 1px solid var(--enz-border); border-radius: var(--enz-shape-popover); background: var(--enz-surface-elevated); box-shadow: var(--enz-elevation-4); }
  .pop:popover-open { display: flex; }
  .pop > :global(:not(.list)) { flex: none; }
  .list { display: flex; flex-direction: column; max-height: 230px; overflow-y: auto; }
  .list button { display: flex; align-items: center; min-height: 34px; padding: 0 var(--enz-space-5); border: 0; border-radius: var(--enz-shape-row); background: none; color: var(--enz-text); font: inherit; text-align: start; cursor: pointer; }
  .list button:hover { background: var(--enz-overlay-hover); }
  .list button[aria-selected="true"] { background: var(--enz-sidebar-selected-bg); }
  .list span { flex: 1; }
  .list small { margin-inline-start: 8px; }
  time { color: var(--enz-text-muted); font-size: var(--enz-text-footnote); }
  p { margin: 8px; color: var(--enz-text-muted); }
</style>
