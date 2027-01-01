<script lang="ts">
  import type { AssistantLink } from "../api/generated/AssistantLink";
  import { currentLocale, t } from "../i18n";
  import { blocks } from "./chat";
  import Links from "./Links.svelte";
  import Words from "./Words.svelte";

  let { title, text, links, onlink }: { title: string; text: string; links: AssistantLink[]; onlink: (page: string) => void } = $props();
  const id = $props.id();
  let more = $state(false);
  const appPool = $derived(title === "Choose a pool to save app data");
  const lang = $derived(appPool ? currentLocale() : "en");
  const all = $derived(blocks(appPool ? t("assistant-app-pool-steps", {
    store: t("apps-store"), install: t("apps-install"), pool: t("apps-pool"),
  }) : text));
  /** The steps with what introduces them, or the beginning of a text without any. */
  const first = $derived.by(() => {
    const steps = all.findIndex((block) => block.list);
    return steps < 0 || steps > 2 ? 2 : steps + 1;
  });
</script>

<section class="guide" aria-labelledby={id}>
  <h3 {id} {lang}>{appPool ? t("assistant-app-pool") : title}</h3>
  <div class="text" {lang}><Words blocks={more ? all : all.slice(0, first)} /></div>
  {#if all.length > first}
    <button type="button" class="more" aria-expanded={more} onclick={() => (more = !more)}>{t(more ? "assistant-guide-less" : "assistant-guide-more")}</button>
  {/if}
  <Links {links} {onlink} main />
  <small>{t("assistant-guide")}</small>
</section>

<style>
  .guide { display: flex; flex-direction: column; gap: var(--enz-space-5); padding: var(--enz-space-6); border: var(--enz-stroke-hairline) solid var(--enz-border); border-radius: var(--enz-shape-card); background: var(--enz-surface); overflow-wrap: anywhere; }
  h3 { margin: 0; font-size: inherit; font-weight: var(--enz-weight-semibold); }
  .text { display: flex; flex-direction: column; gap: var(--enz-space-5); line-height: 1.5; }
  .more { align-self: flex-start; padding: 0; border: 0; background: none; color: var(--enz-accent); font: inherit; cursor: pointer; }
  .more:hover { text-decoration: underline; }
  small { color: var(--enz-text-muted); }
</style>
