<script lang="ts">
  import type { AssistantLink } from "../api/generated/AssistantLink";
  import { t } from "../i18n";
  import { Button } from "../ui";
  import { linkIcon, linkShown, linkTarget, linkText } from "./links";

  let { links = [], onlink, main = false }: { /** Missing from an older server. */ links?: AssistantLink[]; onlink: (page: string) => void; /** The first one is what to do next. */ main?: boolean } = $props();
  const shown = $derived(links.filter(linkShown));
</script>

{#if shown.length}
  <div role="group" aria-label={t("assistant-links")}>
    {#each shown as link, i (linkTarget(link))}
      <Button variant={main && !i ? "primary" : "default"} icon={linkIcon(link)} onclick={() => onlink(linkTarget(link))}>{linkText(link)}</Button>
    {/each}
  </div>
{/if}

<style>
  div { display: flex; flex-wrap: wrap; gap: var(--enz-space-3); }
</style>
