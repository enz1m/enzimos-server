<script lang="ts">
  import { onMount } from "svelte";
  import { api } from "../api/client";
  import { activityLabel } from "../overview/telemetry";
  import { describe, describeOperationError } from "../errors";
  import { dateLocale, t } from "../i18n";
  import { activityIcon, activityTitle, activitySubtitle, changeOf, destination, loadActivity, type ActivityEntry } from "../overview/activity";
  import { Button, Row, Section } from "../ui";

  let { load = () => loadActivity(100), onnavigate }: { onnavigate?: (page: string) => void; load?: () => Promise<ActivityEntry[]> } = $props();
  let entries = $state.raw<ActivityEntry[]>();
  let error = $state("");

  let expanded = $state.raw<ActivityEntry>();
  let explanation = $state("");
  async function toggle(entry: ActivityEntry) {
    if (expanded === entry) {
      expanded = undefined;
      return;
    }
    expanded = entry;
    const { operation, reason } = changeOf(entry);
    explanation = reason ? describeOperationError(reason) : t("activity-unrecorded");
    if (!operation) return;
    explanation = t("loading");
    try {
      const result = await api.operation(operation);
      if (expanded !== entry) return;
      explanation = result.error ? describeOperationError(result.error, result.result)
        : result.state === "completed" ? t("done")
        : ["running", "queued"].includes(result.state) ? t("ui-pools-change-in-progress") : t("disk-badge-unknown");
    } catch {
      if (expanded === entry) explanation = t("activity-unrecorded");
    }
  }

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
        {@const page = destination(entry.action)}
        {@const more = !activityLabel(entry).ok || !!changeOf(entry).operation}
        <Row onclick={more ? () => toggle(entry) : undefined} icon={activityIcon(entry)} title={activityTitle(entry)} subtitle={activitySubtitle(entry)}>
          {#snippet trailing()}<time datetime={new Date(entry.at * 1000).toISOString()}>{time(entry.at)}</time>{/snippet}
        </Row>
        {#if expanded === entry}
          <div class="more">
            <p role="status">{explanation}</p>
            {#if page && onnavigate}<Button onclick={() => onnavigate?.(page)}>{t("nav-" + page)}</Button>{/if}
          </div>
        {/if}
      {/each}
    </Section>
  {/each}
{/if}

<style>
  p { margin: 0; color: var(--enz-text-muted); }
  .more { display: flex; align-items: center; justify-content: space-between; gap: 12px; padding: 8px 18px 16px 48px; overflow-wrap: anywhere; }
  .error { color: var(--enz-error); }
  time { color: var(--enz-text-muted); white-space: nowrap; }
</style>
