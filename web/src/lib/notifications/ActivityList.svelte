<script lang="ts">
  // What people and agents did here lately, by day and newest first.
  import { onMount } from "svelte";
  import { describe } from "../errors";
  import { dateLocale, t } from "../i18n";
  import { activityIcon, activityTitle, loadActivity, type ActivityEntry } from "../overview/activity";
  import { Button, Row, Section } from "../ui";

  let { load = () => loadActivity(100) }: { load?: () => Promise<ActivityEntry[]> } = $props();
  let entries = $state.raw<ActivityEntry[]>();
  let error = $state("");

  async function refresh() {
    error = "";
    try {
      entries = await load();
    } catch (e) {
      error = describe(e);
    }
  }
  onMount(refresh);

  const format = (options: Intl.DateTimeFormatOptions) => {
    const shape = new Intl.DateTimeFormat(dateLocale(), options);
    return (at: number) => shape.format(at * 1000);
  };
  const day = $derived(format({ dateStyle: "full" }));
  const time = $derived(format({ timeStyle: "short" }));
  const days = $derived.by(() => {
    const groups = new Map<string, ActivityEntry[]>();
    for (const entry of entries ?? []) {
      const title = day(entry.at);
      groups.set(title, [...(groups.get(title) ?? []), entry]);
    }
    return [...groups];
  });
</script>

{#if error}
  <p class="error" role="alert">{error}</p>
  <div><Button onclick={refresh}>{t("startup-retry")}</Button></div>
{:else if !entries}
  <p role="status">{t("loading")}</p>
{:else}
  {#each days as [title, list] (title)}
    <Section {title}>
      {#each list as entry, i (i)}
        <Row icon={activityIcon(entry)} title={activityTitle(entry)} subtitle={[entry.actor, entry.agent].filter(Boolean).join(" · ")}>
          {#snippet trailing()}<time datetime={new Date(entry.at * 1000).toISOString()}>{time(entry.at)}</time>{/snippet}
        </Row>
      {/each}
    </Section>
  {/each}
{/if}

<style>
  p { margin: 0; color: var(--enz-text-muted); }
  .error { color: var(--enz-error); }
  time { color: var(--enz-text-muted); white-space: nowrap; }
</style>
